//! Ranged reads of remote blobs through a local cache of aligned plaintext chunks.
//!
//! Remote originals above the full-fetch threshold, and every remote video playback copy, are streamed by range.
//! Every remote read covers one whole [`STREAM_CHUNK_BYTES`]-aligned chunk of the plaintext (the last one truncated
//! at the blob end), so repeated and overlapping ranges (a browser re-reading an MP4's `moov` box, seeking,
//! reopening) are served from the chunk cache. Concurrent requests for one chunk share a single remote fetch; a
//! failed or cancelled fetch leaves nothing behind, so the next request simply tries again.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::sync::OnceCell;

use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::storage::BlobRef;
use bento_ports::blob_store::RemoteBlobStorePort;

use crate::content::{TrackedTransfer, TransferTracker};

/// Size of one cached plaintext chunk; chunk `n` covers `[n * STREAM_CHUNK_BYTES, (n + 1) * STREAM_CHUNK_BYTES)`.
pub const STREAM_CHUNK_BYTES: i64 = IO_CHUNK_BYTES as i64;

/// Local cache of aligned plaintext chunks of remote blobs (see the module docs).
///
/// Implementations bound their size themselves. Callers treat every error as a cache miss, so a broken cache never
/// breaks streaming.
#[async_trait]
pub trait StreamChunkCachePort: Send + Sync {
    /// Chunk `index` of `blob_id`, or `None` when it is not cached.
    async fn get(&self, blob_id: &str, index: u64) -> Result<Option<Vec<u8>>, DomainError>;

    /// Stores chunk `index` of `blob_id` (replacing any previous copy).
    async fn put(&self, blob_id: &str, index: u64, bytes: &[u8]) -> Result<(), DomainError>;

    /// Drops every cached chunk of `blob_id` (e.g. once the whole blob is in the blob cache).
    async fn remove_blob(&self, blob_id: &str) -> Result<(), DomainError>;
}

type ChunkKey = (String, u64);
type ChunkCell = OnceCell<Arc<Vec<u8>>>;
type Inflight = Mutex<HashMap<ChunkKey, Arc<ChunkCell>>>;

/// Plaintext length of chunk `index` of a blob of `size_bytes` (0 past the end).
pub(crate) fn chunk_len(size_bytes: i64, index: u64) -> i64 {
    let start = i64::try_from(index)
        .unwrap_or(i64::MAX)
        .saturating_mul(STREAM_CHUNK_BYTES);
    size_bytes.saturating_sub(start).clamp(0, STREAM_CHUNK_BYTES)
}

/// One caller's interest in a chunk fetch; the last one out removes the shared entry (also on cancellation).
struct InflightGuard<'a> {
    map: &'a Inflight,
    key: ChunkKey,
    cell: Arc<ChunkCell>,
}

impl<'a> InflightGuard<'a> {
    fn acquire(map: &'a Inflight, key: ChunkKey) -> Self {
        let cell = map.lock().entry(key.clone()).or_default().clone();
        Self { map, key, cell }
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        let mut map = self.map.lock();
        // The map and this guard hold the only references: nobody else waits on this chunk.
        if Arc::strong_count(&self.cell) <= 2 && map.get(&self.key).is_some_and(|cell| Arc::ptr_eq(cell, &self.cell)) {
            map.remove(&self.key);
        }
    }
}

/// Serves ranges of remote blobs chunk by chunk through a [`StreamChunkCachePort`], single-flighting misses.
pub(crate) struct ChunkedRemoteReader {
    cache: Arc<dyn StreamChunkCachePort>,
    inflight: Inflight,
}

impl ChunkedRemoteReader {
    pub(crate) fn new(cache: Arc<dyn StreamChunkCachePort>) -> Self {
        Self {
            cache,
            inflight: Mutex::new(HashMap::new()),
        }
    }

    /// Plaintext `[start, start + length)` of `blob_ref`; the caller has already clamped the range to `size_bytes`.
    pub(crate) async fn read(
        &self,
        store: &dyn RemoteBlobStorePort,
        tracker: &TransferTracker,
        blob_ref: &BlobRef,
        size_bytes: i64,
        start: i64,
        length: i64,
    ) -> Result<Vec<u8>, DomainError> {
        let end = start + length;
        if length <= 0 {
            return Ok(Vec::new());
        }
        let first = start / STREAM_CHUNK_BYTES;
        let last = (end - 1) / STREAM_CHUNK_BYTES;
        let mut data = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
        for chunk_number in first..=last {
            let index = u64::try_from(chunk_number).unwrap_or(0);
            let chunk = self.chunk(store, tracker, blob_ref, size_bytes, index).await?;
            let chunk_start = chunk_number * STREAM_CHUNK_BYTES;
            let chunk_size = chunk.len() as i64;
            let from = start.max(chunk_start) - chunk_start;
            let to = end.min(chunk_start + chunk_size) - chunk_start;
            if from >= to {
                break;
            }
            data.extend_from_slice(&chunk[from as usize..to as usize]);
            if chunk_size < chunk_len(size_bytes, index) {
                // The remote store returned less than the blob size promises: stop at what exists.
                break;
            }
        }
        Ok(data)
    }

    /// Chunk fetches currently shared by at least one caller.
    #[cfg(test)]
    pub(crate) fn inflight_len(&self) -> usize {
        self.inflight.lock().len()
    }

    /// Drops the cached chunks of a blob; failures are logged, never returned.
    pub(crate) async fn forget(&self, blob_id: &str) {
        if let Err(error) = self.cache.remove_blob(blob_id).await {
            tracing::warn!(code = %error.code, "Stream chunks could not be removed");
        }
    }

    async fn chunk(
        &self,
        store: &dyn RemoteBlobStorePort,
        tracker: &TransferTracker,
        blob_ref: &BlobRef,
        size_bytes: i64,
        index: u64,
    ) -> Result<Arc<Vec<u8>>, DomainError> {
        let expected = chunk_len(size_bytes, index);
        let guard = InflightGuard::acquire(&self.inflight, (blob_ref.id.clone(), index));
        let chunk = guard
            .cell
            .get_or_try_init(|| self.load(store, tracker, blob_ref, index, expected))
            .await?
            .clone();
        drop(guard);
        Ok(chunk)
    }

    async fn load(
        &self,
        store: &dyn RemoteBlobStorePort,
        tracker: &TransferTracker,
        blob_ref: &BlobRef,
        index: u64,
        expected: i64,
    ) -> Result<Arc<Vec<u8>>, DomainError> {
        match self.cache.get(&blob_ref.id, index).await {
            Ok(Some(bytes)) if bytes.len() as i64 == expected => return Ok(Arc::new(bytes)),
            // Missing, or a truncated/stale copy: fetch it again.
            Ok(_) => {}
            Err(error) => tracing::warn!(code = %error.code, "Stream chunk cache read failed"),
        }
        let start = i64::try_from(index)
            .unwrap_or(i64::MAX)
            .saturating_mul(STREAM_CHUNK_BYTES);
        let token = tracker.start(expected);
        let transfer = TrackedTransfer {
            tracker,
            token: Some(token),
        };
        let data = store.read_range(blob_ref, start, expected).await?;
        tracker.advance(token, data.len() as i64);
        drop(transfer);
        if data.len() as i64 == expected {
            if let Err(error) = self.cache.put(&blob_ref.id, index, &data).await {
                tracing::warn!(code = %error.code, "Stream chunk could not be cached");
            }
        }
        Ok(Arc::new(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_lengths_follow_the_blob_size() {
        let size = 2 * STREAM_CHUNK_BYTES + 5;
        assert_eq!(chunk_len(size, 0), STREAM_CHUNK_BYTES);
        assert_eq!(chunk_len(size, 1), STREAM_CHUNK_BYTES);
        assert_eq!(chunk_len(size, 2), 5);
        assert_eq!(chunk_len(size, 3), 0);
        assert_eq!(chunk_len(size, u64::MAX), 0);
        assert_eq!(chunk_len(0, 0), 0);
    }
}
