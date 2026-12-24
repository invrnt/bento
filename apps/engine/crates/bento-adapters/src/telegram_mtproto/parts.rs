//! `RemotePartStorePort` over MTProto: ciphertext parts as documents in the vault Files channel.
//!
//! Uploads honor the parallel transfer slots and the bandwidth budget (token bucket fed by the upload progress
//! callback). Downloads stream with `upload.getFile` and resume at the same offset after a file reference refresh.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use grammers_tl_types as tl;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::time::Instant;

use bento_domain::errors::DomainError;
use bento_domain::telegram::{ALBUM_MAX_DOCUMENTS, RemotePart};
use bento_domain::vault::VaultLayout;
use bento_ports::telegram::RemotePartStorePort;

use super::errors::{MtprotoError, storage_unavailable};
use super::messages::{
    DELETE_BATCH, FoundMessage, RawMessage, delete_allowed_messages, document_location, get_messages, history_page,
    message_document, message_file, send_album, send_document,
};
use super::session::{MtprotoSession, TransferLimiter};
use super::transport::download_location;
use super::upload::{BoxFuture, Progress, upload_input_file, upload_input_file_range_pooled};
use crate::storage::telegram_vault_blob_store::{
    FastLanePartDownloader, PartBatchUploader, PartLocator, PartSliceUploader,
};
use crate::upload_meter;

pub const REQUEST_SIZE: i64 = 512 * 1024;
pub const ALBUM_SIZE: usize = ALBUM_MAX_DOCUMENTS;
pub const FILE_REFERENCE_RETRIES: u32 = 3;
/// Most recent channel messages read when looking for a part sent before a crash (it is necessarily recent).
pub const FIND_RECENT_LIMIT: i32 = 100;
/// One history read serves every lookup of a resumed batch (an album asks once per item).
pub const FIND_CACHE_SECONDS: f64 = 60.0;
/// Cached Telegram `document` (with file_reference) avoids repeating `get_messages` on range reads or retries.
pub const DOC_CACHE_TTL_SECONDS: f64 = 1800.0;
pub const DOC_CACHE_MAX_ENTRIES: usize = 2000;
pub const FETCH_BATCH_LIMIT: usize = 100;
pub const FETCH_COALESCE_SECONDS: f64 = 0.025;

type Document = tl::types::Document;
type Waiter = oneshot::Sender<Result<Option<Document>, DomainError>>;

/// A recent Files channel document as `find_part` needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecentDocument {
    message_id: i64,
    name: Option<String>,
    size: Option<i64>,
    edited: bool,
}

#[derive(Default)]
struct DocCache {
    entries: HashMap<(i64, i64), (Instant, u64, Document)>,
    order: u64,
}

impl DocCache {
    fn get(&mut self, key: (i64, i64), now: Instant) -> Option<Document> {
        let fresh = self
            .entries
            .get(&key)
            .is_some_and(|(stored, _, _)| now.duration_since(*stored).as_secs_f64() < DOC_CACHE_TTL_SECONDS);
        if !fresh {
            self.entries.remove(&key);
            return None;
        }
        self.order += 1;
        let order = self.order;
        let entry = self.entries.get_mut(&key)?;
        entry.1 = order;
        Some(entry.2.clone())
    }

    fn put(&mut self, key: (i64, i64), document: Document, now: Instant) {
        self.order += 1;
        self.entries.insert(key, (now, self.order, document));
        while self.entries.len() > DOC_CACHE_MAX_ENTRIES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, order, _))| *order)
                .map(|(key, _)| *key)
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn remove(&mut self, key: (i64, i64)) {
        self.entries.remove(&key);
    }
}

#[derive(Default)]
struct PendingFetches {
    /// Waiters per message id, in first-request order.
    waiters: Vec<(i64, Vec<Waiter>)>,
    generation: u64,
    flush_scheduled: bool,
}

struct Inner {
    session: Arc<MtprotoSession>,
    coalesce: Duration,
    recent: parking_lot::Mutex<HashMap<i64, (Instant, Vec<RecentDocument>)>>,
    recent_lock: AsyncMutex<()>,
    doc_cache: parking_lot::Mutex<DocCache>,
    pending: parking_lot::Mutex<HashMap<i64, PendingFetches>>,
    generations: AtomicU64,
}

#[derive(Clone)]
pub struct MtprotoRemotePartStore(Arc<Inner>);

impl MtprotoRemotePartStore {
    pub fn new(session: Arc<MtprotoSession>) -> Self {
        Self::with_coalesce(session, FETCH_COALESCE_SECONDS)
    }

    pub fn with_coalesce(session: Arc<MtprotoSession>, coalesce_seconds: f64) -> Self {
        Self(Arc::new(Inner {
            session,
            coalesce: Duration::from_secs_f64(coalesce_seconds.max(0.0)),
            recent: parking_lot::Mutex::new(HashMap::new()),
            recent_lock: AsyncMutex::new(()),
            doc_cache: parking_lot::Mutex::new(DocCache::default()),
            pending: parking_lot::Mutex::new(HashMap::new()),
            generations: AtomicU64::new(0),
        }))
    }

    /// One album request per 10 documents; each document is named after its `filename`.
    pub async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let staging = std::env::temp_dir().join(format!("album-{}", uuid::Uuid::new_v4().simple()));
        let result = self.upload_parts_in(&staging, layout, items).await;
        let cleanup = staging.clone();
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(cleanup)).await;
        result
    }

    async fn upload_parts_in(
        &self,
        staging: &Path,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        let io = |error: std::io::Error| DomainError::from(MtprotoErrorDomain(MtprotoError::Io(error)));
        {
            let staging = staging.to_path_buf();
            tokio::task::spawn_blocking(move || std::fs::create_dir_all(staging))
                .await
                .map_err(|error| io(std::io::Error::other(error)))?
                .map_err(io)?;
        }
        let mut paths = Vec::with_capacity(items.len());
        for (index, (path, name)) in items.iter().enumerate() {
            let (staging, source, name) = (staging.to_path_buf(), path.clone(), name.clone());
            let named = tokio::task::spawn_blocking(move || named(&staging, index, &source, &name))
                .await
                .map_err(|error| io(std::io::Error::other(error)))?
                .map_err(io)?;
            paths.push(named);
        }
        let channel_id = layout.files_channel_id;
        let mut parts = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(ALBUM_SIZE) {
            let _slot = self.0.session.transfers.upload_slot().await;
            let session = &self.0.session;
            let transfers = Arc::clone(&self.0.session.transfers);
            // Upload, then send in a call of its own: a flood wait on the send retries only the send, never the
            // upload (the uploaded parts stay valid on Telegram).
            let handles = self
                .0
                .session
                .call(|client| {
                    let transfers = Arc::clone(&transfers);
                    async move {
                        // Resolve the destination before transferring bytes. The send reuses the cached peer.
                        session.input_peer(&client, channel_id).await?;
                        // Small blobs side by side (each has its own byte counter for the bandwidth budget).
                        let token = upload_meter::start();
                        let uploads = futures::future::try_join_all(chunk.iter().map(|file| {
                            upload_input_file(&client, file, None, 2, Some(progress(Some(token), &transfers)))
                        }))
                        .await;
                        upload_meter::finish(token);
                        uploads
                    }
                })
                .await?;
            let files: Vec<_> = handles
                .into_iter()
                .zip(chunk)
                .map(|(handle, path)| (handle, file_name(path)))
                .collect();
            let files = &files;
            let result = self
                .0
                .session
                .call(|client| async move {
                    let channel = session.input_peer(&client, channel_id).await?;
                    send_album(&client, &channel, files.clone(), true).await
                })
                .await;
            self.0.recent.lock().clear();
            let messages = result?;
            if messages.len() != chunk.len() {
                return Err(storage_unavailable());
            }
            for message in &messages {
                parts.push(part(channel_id, message)?);
            }
        }
        Ok(parts)
    }

    /// An already sent, unedited part document named `filename` of exactly `size_bytes`, or `None`.
    ///
    /// A send whose answer was lost (crash, dropped connection) still leaves the message in the channel; the blob
    /// store asks this before sending that part again, so a retry adopts it instead of posting a duplicate.
    ///
    /// Reads the recent history once (plain `getHistory`; `messages.search` is rate limited hard and an album of
    /// resumed items would fire one per item) and reuses it for `FIND_CACHE_SECONDS`.
    pub async fn find_part(
        &self,
        layout: &VaultLayout,
        filename: &str,
        size_bytes: i64,
    ) -> Result<Option<RemotePart>, DomainError> {
        let channel_id = layout.files_channel_id;
        for document in self.recent_messages(channel_id).await? {
            if is_part(&document, filename, size_bytes) {
                return Ok(Some(RemotePart {
                    channel_id,
                    message_id: document.message_id,
                    size_bytes,
                }));
            }
        }
        Ok(None)
    }

    async fn recent_messages(&self, channel_id: i64) -> Result<Vec<RecentDocument>, DomainError> {
        let _guard = self.0.recent_lock.lock().await;
        let cached = self
            .0
            .recent
            .lock()
            .get(&channel_id)
            .filter(|(stored, _)| stored.elapsed().as_secs_f64() < FIND_CACHE_SECONDS)
            .map(|(_, documents)| documents.clone());
        if let Some(documents) = cached {
            return Ok(documents);
        }
        let session = &self.0.session;
        let messages = self
            .0
            .session
            .call(|client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                history_page(&client, &channel, 0, 0, FIND_RECENT_LIMIT, 0).await
            })
            .await?;
        let documents: Vec<RecentDocument> = messages.iter().filter_map(recent_document).collect();
        self.0
            .recent
            .lock()
            .insert(channel_id, (Instant::now(), documents.clone()));
        Ok(documents)
    }

    /// Download one part; `fast_lane` (grid thumbnails) prefetches the document through the coalesced lookup and
    /// streams on the thumbnail slots.
    pub async fn download_part_lane(
        &self,
        part: &RemotePart,
        destination: &Path,
        fast_lane: bool,
    ) -> Result<PathBuf, DomainError> {
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        // Resolve documents before acquiring a transfer slot so a burst of grid thumbnails coalesces into one
        // `get_messages(ids=[...])` RPC instead of being throttled to the 3-slot stream concurrency.
        let prefetched = if fast_lane {
            self.resolve_document(part.channel_id, part.message_id, false, true)
                .await?
        } else {
            None
        };
        let transfers = &self.0.session.transfers;
        let _slot = if fast_lane {
            transfers.thumbnail_slot().await
        } else {
            transfers.download_slot().await
        };
        let mut file = std::fs::File::create(destination).map_err(io_error)?;
        let streamed = {
            use std::io::Write;
            let mut write = |chunk: &[u8]| -> Result<bool, MtprotoError> {
                file.write_all(chunk)?;
                Ok(true)
            };
            self.stream(part, 0, &mut write, fast_lane, prefetched).await
        };
        drop(file);
        let written = match streamed {
            Ok(written) => written,
            Err(error) => {
                let _ = std::fs::remove_file(destination);
                return Err(error);
            }
        };
        if written != part.size_bytes {
            let _ = std::fs::remove_file(destination);
            return Err(DomainError::integrity("blob_part"));
        }
        Ok(destination.to_path_buf())
    }

    /// Feed chunks from `offset` to `sink` until it returns false; returns the bytes delivered.
    ///
    /// The position survives retries (flood waits) and file reference refreshes, so no byte is delivered twice.
    async fn stream(
        &self,
        part: &RemotePart,
        offset: i64,
        sink: &mut (dyn FnMut(&[u8]) -> Result<bool, MtprotoError> + Send),
        coalesce: bool,
        initial_document: Option<Document>,
    ) -> Result<i64, DomainError> {
        let position = AtomicI64::new(offset);
        let sink = AsyncMutex::new(sink);
        let mut force_refresh = false;
        let mut document = initial_document;
        for _ in 0..=FILE_REFERENCE_RETRIES {
            if document.is_none() || force_refresh {
                document = self
                    .resolve_document(
                        part.channel_id,
                        part.message_id,
                        force_refresh,
                        coalesce && !force_refresh,
                    )
                    .await?;
            }
            let Some(source) = document.clone() else {
                return Err(storage_unavailable());
            };
            let location = document_location(&source);
            let dc_id = source.dc_id;
            let size = part.size_bytes;
            let (position, sink, location) = (&position, &sink, &location);
            let completed = self
                .0
                .session
                .call(|client| async move {
                    let mut guard = sink.lock().await;
                    let mut deliver = |chunk: &[u8]| -> Result<bool, MtprotoError> {
                        position.fetch_add(chunk.len() as i64, Ordering::SeqCst);
                        (**guard)(chunk)
                    };
                    let start = position.load(Ordering::SeqCst);
                    match download_location(&client, location.clone(), dc_id, start, Some(size), &mut deliver).await {
                        Ok(_) => Ok(true),
                        Err(error) if error.is_file_reference() => Ok(false),
                        Err(error) => Err(error),
                    }
                })
                .await?;
            if completed {
                return Ok(position.load(Ordering::SeqCst) - offset);
            }
            self.0.doc_cache.lock().remove((part.channel_id, part.message_id));
            force_refresh = true;
        }
        Err(storage_unavailable())
    }

    async fn resolve_document(
        &self,
        channel_id: i64,
        message_id: i64,
        force_refresh: bool,
        coalesce: bool,
    ) -> Result<Option<Document>, DomainError> {
        let key = (channel_id, message_id);
        let cached = if force_refresh {
            None
        } else {
            self.0.doc_cache.lock().get(key, Instant::now())
        };
        if let Some(document) = cached {
            return Ok(Some(document));
        }
        if !coalesce || self.0.coalesce.is_zero() {
            let resolved = self.0.fetch_messages(channel_id, &[message_id]).await?;
            let document = resolved.into_iter().next().flatten();
            if let Some(document) = &document {
                self.0.doc_cache.lock().put(key, document.clone(), Instant::now());
            }
            return Ok(document);
        }
        let (sender, receiver) = oneshot::channel();
        let flush_now = {
            let mut pending = self.0.pending.lock();
            let entry = pending.entry(channel_id).or_default();
            if entry.waiters.is_empty() {
                entry.generation = self.0.generations.fetch_add(1, Ordering::SeqCst) + 1;
                entry.flush_scheduled = false;
            }
            match entry.waiters.iter_mut().find(|(id, _)| *id == message_id) {
                Some((_, waiters)) => waiters.push(sender),
                None => entry.waiters.push((message_id, vec![sender])),
            }
            if entry.waiters.len() >= FETCH_BATCH_LIMIT {
                pending.remove(&channel_id)
            } else {
                if !entry.flush_scheduled {
                    entry.flush_scheduled = true;
                    let inner = Arc::clone(&self.0);
                    let generation = entry.generation;
                    tokio::spawn(async move {
                        tokio::time::sleep(inner.coalesce).await;
                        let batch = {
                            let mut pending = inner.pending.lock();
                            match pending.get(&channel_id) {
                                Some(entry) if entry.generation == generation => pending.remove(&channel_id),
                                _ => None,
                            }
                        };
                        if let Some(batch) = batch {
                            inner.flush_channel_fetches(channel_id, batch).await;
                        }
                    });
                }
                None
            }
        };
        if let Some(batch) = flush_now {
            let inner = Arc::clone(&self.0);
            tokio::spawn(async move { inner.flush_channel_fetches(channel_id, batch).await });
        }
        receiver.await.unwrap_or_else(|_| Err(storage_unavailable()))
    }
}

impl Inner {
    async fn flush_channel_fetches(&self, channel_id: i64, batch: PendingFetches) {
        if batch.waiters.is_empty() {
            return;
        }
        let ids: Vec<i64> = batch.waiters.iter().map(|(id, _)| *id).collect();
        match self.fetch_messages(channel_id, &ids).await {
            Err(error) => {
                for (_, waiters) in batch.waiters {
                    for waiter in waiters {
                        let _ = waiter.send(Err(error.clone()));
                    }
                }
            }
            Ok(resolved) => {
                for ((message_id, waiters), document) in batch.waiters.into_iter().zip(resolved) {
                    if let Some(document) = &document {
                        self.doc_cache
                            .lock()
                            .put((channel_id, message_id), document.clone(), Instant::now());
                    }
                    for waiter in waiters {
                        let _ = waiter.send(Ok(document.clone()));
                    }
                }
            }
        }
    }

    /// The document of each message id, in order (`None` for a missing message or one without a document).
    async fn fetch_messages(&self, channel_id: i64, message_ids: &[i64]) -> Result<Vec<Option<Document>>, DomainError> {
        let ids: Vec<i32> = message_ids.iter().map(|id| *id as i32).collect();
        let session = &self.session;
        let ids = &ids;
        let messages = self
            .session
            .call(|client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                get_messages(&client, &channel, ids).await
            })
            .await?;
        Ok(messages
            .iter()
            .map(|message| {
                message
                    .here()
                    .and_then(RawMessage::regular)
                    .and_then(message_document)
                    .cloned()
            })
            .collect())
    }
}

impl MtprotoRemotePartStore {
    async fn upload_part_with_range(
        &self,
        layout: &VaultLayout,
        source: &Path,
        range: Option<(i64, i64)>,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        let _slot = self.0.session.transfers.upload_slot().await;
        let session = &self.0.session;
        let transfers = Arc::clone(&self.0.session.transfers);
        let channel_id = layout.files_channel_id;
        // Upload, then send in a call of its own: a flood wait on the send (several lanes finishing together)
        // retries only the send, never the upload (the uploaded parts stay valid on Telegram).
        let handle = self
            .0
            .session
            .call(|client| {
                let transfers = Arc::clone(&transfers);
                async move {
                    // Resolve the destination before transferring bytes. The send reuses the cached peer.
                    session.input_peer(&client, channel_id).await?;
                    // Parts spread over dedicated zero-gzip connections; the document is sent on the main one.
                    let connections = session.upload_senders(&client).await;
                    let token = upload_meter::start();
                    let handle = upload_input_file_range_pooled(
                        connections.senders(),
                        source,
                        range,
                        Some(filename),
                        Some(progress(Some(token), &transfers)),
                    )
                    .await;
                    upload_meter::finish(token);
                    drop(connections);
                    handle
                }
            })
            .await?;
        let handle = &handle;
        let result = self
            .0
            .session
            .call(|client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                send_document(
                    &client,
                    &channel,
                    handle.clone(),
                    filename,
                    "application/octet-stream",
                    "",
                    true,
                )
                .await
            })
            .await;
        // A send (even one whose answer was lost) makes the cached history stale.
        self.0.recent.lock().clear();
        part(channel_id, &result?)
    }
}

#[async_trait]
impl RemotePartStorePort for MtprotoRemotePartStore {
    async fn upload_part(
        &self,
        layout: &VaultLayout,
        source: &Path,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        self.upload_part_with_range(layout, source, None, filename).await
    }

    async fn download_part(&self, part: &RemotePart, destination: &Path) -> Result<PathBuf, DomainError> {
        self.download_part_lane(part, destination, false).await
    }

    async fn read_part_range(&self, part: &RemotePart, offset: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        if offset < 0 || length < 0 {
            return Err(DomainError::validation_failed(
                "Range offset and length cannot be negative",
                None,
            ));
        }
        if length == 0 || offset >= part.size_bytes {
            return Ok(Vec::new());
        }
        let aligned = offset - offset % REQUEST_SIZE;
        let needed = offset - aligned + length;
        let mut buffer: Vec<u8> = Vec::new();
        {
            let mut collect = |chunk: &[u8]| -> Result<bool, MtprotoError> {
                buffer.extend_from_slice(chunk);
                Ok((buffer.len() as i64) < needed)
            };
            let _slot = self.0.session.transfers.download_slot().await;
            self.stream(part, aligned, &mut collect, false, None).await?;
        }
        let start = ((offset - aligned) as usize).min(buffer.len());
        let end = ((offset - aligned + length) as usize).min(buffer.len());
        Ok(buffer[start..end].to_vec())
    }

    async fn part_names(&self, parts: &[RemotePart]) -> Result<Vec<Option<String>>, DomainError> {
        let mut wanted: Vec<(i64, Vec<i32>)> = Vec::new();
        for part in parts {
            let Some(message_id) = wire_message_id(part) else {
                continue;
            };
            match wanted
                .iter_mut()
                .find(|(channel_id, ids)| *channel_id == part.channel_id && ids.len() < DELETE_BATCH)
            {
                Some((_, ids)) => ids.push(message_id),
                None => wanted.push((part.channel_id, vec![message_id])),
            }
        }
        let session = &self.0.session;
        let mut names: HashMap<(i64, i64), String> = HashMap::new();
        for (channel_id, message_ids) in &wanted {
            let channel_id = *channel_id;
            let found = self
                .0
                .session
                .call(|client| async move {
                    let channel = session.input_peer(&client, channel_id).await?;
                    get_messages(&client, &channel, message_ids).await
                })
                .await?;
            for (message_id, message) in message_ids.iter().zip(&found) {
                if matches!(message, FoundMessage::Unanswered) {
                    return Err(storage_unavailable());
                }
                let name = message
                    .here()
                    .and_then(RawMessage::regular)
                    .and_then(message_file)
                    .and_then(|file| file.name);
                if let Some(name) = name {
                    names.insert((channel_id, i64::from(*message_id)), name);
                }
            }
        }
        Ok(parts
            .iter()
            .map(|part| names.get(&(part.channel_id, part.message_id)).cloned())
            .collect())
    }

    async fn delete_parts(&self, parts: &[RemotePart]) -> Result<(), DomainError> {
        let mut by_channel: Vec<(i64, Vec<i32>)> = Vec::new();
        for part in parts {
            // No message has such an id: there is nothing to delete.
            let Some(message_id) = wire_message_id(part) else {
                continue;
            };
            match by_channel
                .iter_mut()
                .find(|(channel_id, _)| *channel_id == part.channel_id)
            {
                Some((_, ids)) => ids.push(message_id),
                None => by_channel.push((part.channel_id, vec![message_id])),
            }
            self.0.doc_cache.lock().remove((part.channel_id, part.message_id));
        }
        let session = &self.0.session;
        for (channel_id, message_ids) in &by_channel {
            let channel_id = *channel_id;
            self.0
                .session
                .call(|client| async move {
                    let channel = session.input_peer(&client, channel_id).await?;
                    delete_allowed_messages(&client, &channel, message_ids).await
                })
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl PartBatchUploader for MtprotoRemotePartStore {
    async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        MtprotoRemotePartStore::upload_parts(self, layout, items).await
    }
}

#[async_trait]
impl PartLocator for MtprotoRemotePartStore {
    async fn find_part(
        &self,
        layout: &VaultLayout,
        filename: &str,
        size_bytes: i64,
    ) -> Result<Option<RemotePart>, DomainError> {
        MtprotoRemotePartStore::find_part(self, layout, filename, size_bytes).await
    }
}

#[async_trait]
impl FastLanePartDownloader for MtprotoRemotePartStore {
    async fn download_part(
        &self,
        part: &RemotePart,
        destination: &Path,
        fast_lane: bool,
    ) -> Result<PathBuf, DomainError> {
        self.download_part_lane(part, destination, fast_lane).await
    }
}

#[async_trait]
impl PartSliceUploader for MtprotoRemotePartStore {
    async fn upload_part_slice(
        &self,
        layout: &VaultLayout,
        source: &Path,
        offset: i64,
        length: i64,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        self.upload_part_with_range(layout, source, Some((offset, length)), filename)
            .await
    }
}

fn wire_message_id(part: &RemotePart) -> Option<i32> {
    i32::try_from(part.message_id).ok().filter(|id| *id > 0)
}

/// Upload progress → the shared upload meter and the bandwidth budget (only the bytes not yet counted).
pub(super) fn progress(token: Option<i64>, transfers: &Arc<dyn TransferLimiter>) -> Progress {
    let sent = Arc::new(AtomicI64::new(0));
    let transfers = Arc::clone(transfers);
    Arc::new(move |current: i64, _total: i64| -> BoxFuture<'static, ()> {
        let sent = Arc::clone(&sent);
        let transfers = Arc::clone(&transfers);
        Box::pin(async move {
            let previous = sent.fetch_max(current, Ordering::SeqCst);
            let delta = current - previous;
            if delta > 0 {
                if let Some(token) = token {
                    upload_meter::add(token, delta);
                }
                transfers.consume_upload(delta).await;
            }
        })
    })
}

fn part(channel_id: i64, message: &RawMessage) -> Result<RemotePart, DomainError> {
    let regular = message.regular().ok_or_else(storage_unavailable)?;
    let size = message_file(regular)
        .and_then(|file| file.size)
        .ok_or_else(storage_unavailable)?;
    Ok(RemotePart {
        channel_id,
        message_id: i64::from(regular.id),
        size_bytes: size,
    })
}

fn recent_document(message: &RawMessage) -> Option<RecentDocument> {
    let regular = message.regular()?;
    message_document(regular)?;
    let file = message_file(regular)?;
    Some(RecentDocument {
        message_id: i64::from(regular.id),
        name: file.name,
        size: file.size,
        edited: regular.edit_date.is_some(),
    })
}

fn is_part(document: &RecentDocument, filename: &str, size_bytes: i64) -> bool {
    !document.edited && document.name.as_deref() == Some(filename) && document.size == Some(size_bytes)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `source` reachable under `filename` (albums take document names from paths).
fn named(staging: &Path, index: usize, source: &Path, filename: &str) -> std::io::Result<PathBuf> {
    if source
        .file_name()
        .is_some_and(|name| name.to_string_lossy() == filename)
    {
        return Ok(source.to_path_buf());
    }
    let directory = staging.join(index.to_string());
    std::fs::create_dir(&directory)?;
    let leaf = Path::new(filename)
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(filename));
    let target = directory.join(leaf);
    if std::fs::hard_link(source, &target).is_err() {
        std::fs::copy(source, &target)?;
    }
    Ok(target)
}

fn io_error(error: std::io::Error) -> DomainError {
    DomainError::from(MtprotoErrorDomain(MtprotoError::Io(error)))
}

/// Maps an [`MtprotoError`] through the session's error translation (I/O → `storage_unavailable`).
struct MtprotoErrorDomain(MtprotoError);

impl From<MtprotoErrorDomain> for DomainError {
    fn from(value: MtprotoErrorDomain) -> Self {
        super::errors::to_domain_error(&value.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(id: i64) -> Document {
        tl::types::Document {
            id,
            access_hash: 1,
            file_reference: vec![1, 2, 3],
            date: 0,
            mime_type: "application/octet-stream".to_string(),
            size: 10,
            thumbs: None,
            video_thumbs: None,
            dc_id: 2,
            attributes: Vec::new(),
        }
    }

    #[test]
    fn doc_cache_evicts_the_least_recently_used_entry() {
        let mut cache = DocCache::default();
        let now = Instant::now();
        for id in 0..DOC_CACHE_MAX_ENTRIES as i64 {
            cache.put((1, id), document(id), now);
        }
        assert!(cache.get((1, 0), now).is_some());
        cache.put((1, -1), document(-1), now);
        assert_eq!(cache.entries.len(), DOC_CACHE_MAX_ENTRIES);
        assert!(cache.get((1, 0), now).is_some(), "recently read entries stay");
        assert!(cache.get((1, 1), now).is_none(), "the oldest untouched entry goes");
    }

    #[test]
    fn doc_cache_entries_expire() {
        let mut cache = DocCache::default();
        let then = Instant::now();
        cache.put((1, 1), document(1), then);
        let later = then + Duration::from_secs_f64(DOC_CACHE_TTL_SECONDS + 1.0);
        assert!(cache.get((1, 1), later).is_none());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn parts_match_by_name_and_size_unless_edited() {
        let sent = RecentDocument {
            message_id: 7,
            name: Some("p-1".into()),
            size: Some(42),
            edited: false,
        };
        assert!(is_part(&sent, "p-1", 42));
        assert!(!is_part(&sent, "p-1", 41));
        assert!(!is_part(&sent, "p-2", 42));
        let edited = RecentDocument { edited: true, ..sent };
        assert!(!is_part(&edited, "p-1", 42));
    }

    #[test]
    fn named_links_sources_under_their_part_name() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("blob.bin");
        std::fs::write(&source, b"cipher").unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir(&staging).unwrap();

        assert_eq!(named(&staging, 0, &source, "blob.bin").unwrap(), source);
        let target = named(&staging, 1, &source, "part-0001").unwrap();
        assert_eq!(target, staging.join("1").join("part-0001"));
        assert_eq!(std::fs::read(target).unwrap(), b"cipher");
    }

    #[tokio::test]
    async fn progress_counts_only_new_bytes() {
        #[derive(Default)]
        struct Recorder(parking_lot::Mutex<Vec<i64>>);

        #[async_trait]
        impl TransferLimiter for Recorder {
            async fn upload_slot(&self) -> super::super::session::TransferSlot {
                super::super::session::TransferSlot::unlimited()
            }
            async fn download_slot(&self) -> super::super::session::TransferSlot {
                super::super::session::TransferSlot::unlimited()
            }
            async fn thumbnail_slot(&self) -> super::super::session::TransferSlot {
                super::super::session::TransferSlot::unlimited()
            }
            async fn consume_upload(&self, size_bytes: i64) {
                self.0.lock().push(size_bytes);
            }
        }

        let recorder = Arc::new(Recorder::default());
        let transfers: Arc<dyn TransferLimiter> = recorder.clone();
        let callback = progress(None, &transfers);
        callback(100, 300).await;
        callback(100, 300).await;
        callback(300, 300).await;
        assert_eq!(*recorder.0.lock(), vec![100, 200]);
    }
}
