//! Parallel file upload: several `upload.saveFilePart`/`saveBigFilePart` requests in flight at once.
//!
//! Sending one 512 KiB part, waiting for the answer, then sending the next runs a transfer at
//! `part / (transmit time + round trip)`; on a phone ~70-200 ms from its data center that is a third of the link
//! or less. Pipelining parts keeps the link busy, and one connection still tops out far below a fast link (a
//! single MTProto session is served at a few MB/s), so big blobs spread their parts over dedicated zero-gzip
//! connections on the same authorization ([`super::session::MtprotoSession::upload_senders`]), as Telegram's own
//! apps and Pyrogram do. The result is a regular `InputFile`/`InputFileBig` handle that `messages.sendMedia`
//! (single documents) and `messages.uploadMedia` (albums) accept as is: parts belong to the account, not the
//! connection.

use std::future::Future;
#[cfg(not(any(unix, windows)))]
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use grammers_tl_types as tl;
use tokio::sync::Mutex as AsyncMutex;

use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;

use super::client::MtprotoClient;
use super::errors::{MtprotoError, flood_wait_seconds};
use super::messages::random_long;

/// The largest part Telegram accepts (`524288 % part_size == 0`, divisible by 1024).
pub const PART_SIZE: i64 = 512 * 1024;
/// Above this, Telegram wants `saveBigFilePart` + `InputFileBig` (Telethon's threshold too).
pub const BIG_FILE_BYTES: i64 = 10 * 1024 * 1024;
/// Parts in flight on one connection (8 when a file has a single connection).
pub const PARALLEL_PARTS: usize = 8;
/// Parts in flight per connection when a file spreads over dedicated connections ([`upload_input_file_over`]).
pub const PARTS_PER_CONNECTION: usize = 4;
pub const PART_RETRIES: u32 = 4;
/// A part answered with a flood wait up to this long waits and goes again instead of failing the whole file.
pub const PART_FLOOD_WAIT_MAX_SECONDS: i64 = 60;
/// Total flood wait one file may sit through before it gives up with `telegram_flood_wait` (the storage pipeline
/// then reschedules the upload after the wait instead of re-sending it at once).
pub const PART_FLOOD_BUDGET_SECONDS: i64 = 900;
/// Successful parts after which a flood-halved in-flight limit grows by one again.
const FLOOD_RECOVERY_PARTS: usize = 16;
/// After a connection-level failure, prefer healthier connections for this long before trying it again.
const SENDER_COOLDOWN: Duration = Duration::from_secs(2);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `progress(sent_bytes, total_bytes)`, awaited after every part (in order).
pub type Progress = Arc<dyn Fn(i64, i64) -> BoxFuture<'static, ()> + Send + Sync>;

/// One `upload.saveFilePart` (small file) or `upload.saveBigFilePart` request.
#[derive(Debug, Clone, PartialEq)]
pub enum PartRequest {
    Small {
        file_id: i64,
        file_part: i32,
        bytes: Vec<u8>,
    },
    Big {
        file_id: i64,
        file_part: i32,
        file_total_parts: i32,
        bytes: Vec<u8>,
    },
}

impl PartRequest {
    pub fn file_part(&self) -> i32 {
        match self {
            Self::Small { file_part, .. } | Self::Big { file_part, .. } => *file_part,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Small { bytes, .. } | Self::Big { bytes, .. } => bytes,
        }
    }
}

/// Whatever answers part requests (the MTProto client; a recorder in tests).
#[async_trait]
pub trait PartSender: Send + Sync {
    async fn send_part(&self, request: PartRequest) -> Result<bool, MtprotoError>;
}

#[async_trait]
impl PartSender for MtprotoClient {
    async fn send_part(&self, request: PartRequest) -> Result<bool, MtprotoError> {
        match request {
            PartRequest::Small {
                file_id,
                file_part,
                bytes,
            } => {
                self.invoke(&tl::functions::upload::SaveFilePart {
                    file_id,
                    file_part,
                    bytes,
                })
                .await
            }
            PartRequest::Big {
                file_id,
                file_part,
                file_total_parts,
                bytes,
            } => {
                self.invoke(&tl::functions::upload::SaveBigFilePart {
                    file_id,
                    file_part,
                    file_total_parts,
                    bytes,
                })
                .await
            }
        }
    }
}

/// Upload `path` and return the handle to send (`name` becomes the document name).
pub async fn upload_input_file(
    client: &MtprotoClient,
    path: &Path,
    name: Option<&str>,
    parallel: usize,
    progress: Option<Progress>,
) -> Result<tl::enums::InputFile, MtprotoError> {
    upload_input_file_with(client, path, name, parallel, progress, BIG_FILE_BYTES).await
}

/// Upload `path` with its parts spread over `senders` (`PARTS_PER_CONNECTION` in flight on each), or
/// `PARALLEL_PARTS` on one when there is a single sender.
pub async fn upload_input_file_pooled(
    senders: &[Arc<dyn PartSender>],
    path: &Path,
    name: Option<&str>,
    progress: Option<Progress>,
) -> Result<tl::enums::InputFile, MtprotoError> {
    upload_input_file_range_pooled(senders, path, None, name, progress).await
}

/// Upload an optional byte slice `(offset, length)` of `path` (or the whole file when `range` is `None`) with its
/// parts spread over `senders`. Avoids copying multi-part ciphertext segments to temporary files.
pub async fn upload_input_file_range_pooled(
    senders: &[Arc<dyn PartSender>],
    path: &Path,
    range: Option<(i64, i64)>,
    name: Option<&str>,
    progress: Option<Progress>,
) -> Result<tl::enums::InputFile, MtprotoError> {
    let refs: Vec<&dyn PartSender> = senders.iter().map(Arc::as_ref).collect();
    let parallel = if refs.len() > 1 {
        PARTS_PER_CONNECTION
    } else {
        PARALLEL_PARTS
    };
    upload_input_file_range_over(&refs, path, range, name, parallel, progress, BIG_FILE_BYTES).await
}

/// [`upload_input_file`] over any [`PartSender`], with the big-file threshold as a parameter (tests keep files
/// small).
pub async fn upload_input_file_with(
    sender: &dyn PartSender,
    path: &Path,
    name: Option<&str>,
    parallel: usize,
    progress: Option<Progress>,
    big_file_bytes: i64,
) -> Result<tl::enums::InputFile, MtprotoError> {
    upload_input_file_over(&[sender], path, name, parallel, progress, big_file_bytes).await
}

/// Upload over several senders: `parallel` parts in flight on each, dynamically routed to the least-loaded healthy
/// sender. A part that fails on one sender fails over to another healthy sender immediately.
pub async fn upload_input_file_over(
    senders: &[&dyn PartSender],
    path: &Path,
    name: Option<&str>,
    parallel: usize,
    progress: Option<Progress>,
    big_file_bytes: i64,
) -> Result<tl::enums::InputFile, MtprotoError> {
    upload_input_file_range_over(senders, path, None, name, parallel, progress, big_file_bytes).await
}

/// Upload an optional byte slice `(offset, length)` of `path` over `senders`.
pub async fn upload_input_file_range_over(
    senders: &[&dyn PartSender],
    path: &Path,
    range: Option<(i64, i64)>,
    name: Option<&str>,
    parallel: usize,
    progress: Option<Progress>,
    big_file_bytes: i64,
) -> Result<tl::enums::InputFile, MtprotoError> {
    if senders.is_empty() {
        return Err(MtprotoError::Io(std::io::Error::other("no connection to upload over")));
    }
    let source = path.to_path_buf();
    let file_size = tokio::fs::metadata(&source).await?.len() as i64;
    let (base_offset, size) = match range {
        Some((offset, length)) => {
            if offset < 0 || length < 0 || offset.saturating_add(length) > file_size {
                return Err(MtprotoError::Io(std::io::Error::other("upload slice out of bounds")));
            }
            (offset, length)
        }
        None => (0, file_size),
    };
    let file_name = name.map(str::to_string).unwrap_or_else(|| {
        source
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let file_id = random_long();
    let total_parts = ((size + PART_SIZE - 1) / PART_SIZE).max(1);
    let total_parts_i32 = i32::try_from(total_parts).map_err(|_| std::io::Error::other("file is too large"))?;
    let big = size > big_file_bytes;
    let file = Arc::new(open(&source).await?);
    let md5 = if big {
        String::new()
    } else {
        let md5_file_handle = Arc::clone(&file);
        tokio::task::spawn_blocking(move || md5_slice(&md5_file_handle, base_offset, size))
            .await
            .map_err(std::io::Error::other)??
    };

    let next = AtomicI64::new(0);
    let sent = AsyncMutex::new(0i64);
    let report = |count: i64| {
        let sent = &sent;
        let progress = progress.clone();
        async move {
            let mut total = sent.lock().await;
            *total += count;
            if let Some(progress) = progress {
                progress(*total, size).await;
            }
        }
    };
    let balancer = SenderBalancer::new(senders.len());

    let send_parts = |_worker: usize| {
        let next = &next;
        let report = &report;
        let balancer = &balancer;
        let file = Arc::clone(&file);
        async move {
            loop {
                let index = next.fetch_add(1, Ordering::SeqCst);
                if index >= total_parts {
                    return Ok::<(), MtprotoError>(());
                }
                let part_offset = base_offset + index * PART_SIZE;
                let part_len = PART_SIZE.min((size - index * PART_SIZE).max(0)) as usize;
                let reader = Arc::clone(&file);
                let data = tokio::task::spawn_blocking(move || read_part_at(&reader, part_offset as u64, part_len))
                    .await
                    .map_err(std::io::Error::other)??;
                let length = data.len() as i64;
                let request = if big {
                    PartRequest::Big {
                        file_id,
                        file_part: index as i32,
                        file_total_parts: total_parts_i32,
                        bytes: data,
                    }
                } else {
                    PartRequest::Small {
                        file_id,
                        file_part: index as i32,
                        bytes: data,
                    }
                };
                send_part_balanced(senders, balancer, request).await?;
                report(length).await;
            }
        }
    };

    let workers = (parallel.max(1) * senders.len()).min(total_parts as usize);
    balancer.limit_in_flight(workers);
    futures::future::try_join_all((0..workers).map(send_parts)).await?;
    if big {
        return Ok(tl::types::InputFileBig {
            id: file_id,
            parts: total_parts_i32,
            name: file_name,
        }
        .into());
    }
    Ok(tl::types::InputFile {
        id: file_id,
        parts: total_parts_i32,
        name: file_name,
        md5_checksum: md5,
    }
    .into())
}

/// Upload an in-memory payload (Telethon `send_file(io.BytesIO(payload))`, used for Sync documents): parts go
/// out one after another, as Telethon's own `upload_file` sent them.
pub async fn upload_bytes(
    sender: &dyn PartSender,
    payload: &[u8],
    name: &str,
) -> Result<tl::enums::InputFile, MtprotoError> {
    let size = payload.len() as i64;
    let file_id = random_long();
    let total_parts = ((size + PART_SIZE - 1) / PART_SIZE).max(1);
    let total_parts_i32 = i32::try_from(total_parts).map_err(|_| std::io::Error::other("payload is too large"))?;
    let big = size > BIG_FILE_BYTES;
    for index in 0..total_parts {
        let start = (index * PART_SIZE) as usize;
        let end = ((index + 1) * PART_SIZE).min(size) as usize;
        let bytes = payload.get(start..end).unwrap_or_default().to_vec();
        let request = if big {
            PartRequest::Big {
                file_id,
                file_part: index as i32,
                file_total_parts: total_parts_i32,
                bytes,
            }
        } else {
            PartRequest::Small {
                file_id,
                file_part: index as i32,
                bytes,
            }
        };
        send_part(&[sender], 0, request).await?;
    }
    if big {
        return Ok(tl::types::InputFileBig {
            id: file_id,
            parts: total_parts_i32,
            name: name.to_string(),
        }
        .into());
    }
    let mut digest = Md5::new();
    digest.update(payload);
    Ok(tl::types::InputFile {
        id: file_id,
        parts: total_parts_i32,
        name: name.to_string(),
        md5_checksum: hex::encode(digest.finalize()),
    }
    .into())
}

/// Least-loaded healthy sender picker across a pool of connections. Tracks in-flight counts and puts
/// connections that just errored on a brief cooldown so fast healthy connections absorb the work.
///
/// It is also the file's flood gate. Telegram answers parts sent too fast with `FLOOD_WAIT_X` or (accounts without
/// Premium) `FLOOD_PREMIUM_WAIT_X`. One such answer pauses every part of the file until the wait is over and halves
/// how many parts may be in flight; the limit grows back by one every `FLOOD_RECOVERY_PARTS` accepted parts. Waits
/// are not failed attempts: a file only gives up once it has waited `PART_FLOOD_BUDGET_SECONDS` in total.
struct SenderBalancer {
    started: Instant,
    in_flight: Vec<AtomicUsize>,
    cooldown_until_ms: Vec<AtomicU64>,
    cursor: AtomicUsize,
    resume_at_ms: AtomicU64,
    limit: AtomicUsize,
    max_limit: AtomicUsize,
    active: AtomicUsize,
    accepted: AtomicUsize,
    flood_waited_seconds: AtomicI64,
    changed: tokio::sync::Notify,
}

impl SenderBalancer {
    fn new(count: usize) -> Self {
        Self {
            started: Instant::now(),
            in_flight: (0..count).map(|_| AtomicUsize::new(0)).collect(),
            cooldown_until_ms: (0..count).map(|_| AtomicU64::new(0)).collect(),
            cursor: AtomicUsize::new(0),
            resume_at_ms: AtomicU64::new(0),
            limit: AtomicUsize::new(usize::MAX),
            max_limit: AtomicUsize::new(usize::MAX),
            active: AtomicUsize::new(0),
            accepted: AtomicUsize::new(0),
            flood_waited_seconds: AtomicI64::new(0),
            changed: tokio::sync::Notify::new(),
        }
    }

    /// At most `limit` parts in flight at once (the number of workers).
    fn limit_in_flight(&self, limit: usize) {
        let limit = limit.max(1);
        self.limit.store(limit, Ordering::SeqCst);
        self.max_limit.store(limit, Ordering::SeqCst);
    }

    /// Wait until no flood wait is pending and the in-flight limit has room, then take a slot.
    async fn admit(&self) {
        loop {
            let notified = self.changed.notified();
            let resume_at = self.resume_at_ms.load(Ordering::SeqCst);
            let now = self.now_ms();
            if resume_at > now {
                tokio::time::sleep(Duration::from_millis(resume_at - now)).await;
                continue;
            }
            let active = self.active.load(Ordering::SeqCst);
            if active < self.limit.load(Ordering::SeqCst)
                && self
                    .active
                    .compare_exchange(active, active + 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                return;
            }
            // Woken when a slot frees or the limit grows; the timeout is only a safety net.
            let _ = tokio::time::timeout(Duration::from_millis(250), notified).await;
        }
    }

    /// Give back the slot [`Self::admit`] took; an accepted part may grow a flood-halved limit back by one.
    fn finish(&self, accepted: bool) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        if accepted {
            let count = self.accepted.fetch_add(1, Ordering::SeqCst) + 1;
            let max = self.max_limit.load(Ordering::SeqCst);
            if count % FLOOD_RECOVERY_PARTS == 0 {
                let _ = self.limit.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |limit| {
                    (limit < max).then_some(limit + 1)
                });
            }
        }
        self.changed.notify_waiters();
    }

    /// Telegram asked this file to wait `seconds`: pause every part and halve the in-flight limit. `false` once
    /// the file has used up its flood budget (or the single wait is too long to sit through).
    fn flooded(&self, seconds: i64) -> bool {
        let seconds = seconds.max(1);
        if seconds > PART_FLOOD_WAIT_MAX_SECONDS {
            return false;
        }
        let resume_at = self.now_ms().saturating_add(seconds as u64 * 1000);
        let previous = self.resume_at_ms.fetch_max(resume_at, Ordering::SeqCst);
        // Several parts flooded together share one wait: only a new wait counts against the budget.
        if previous < resume_at.saturating_sub(1000) {
            let total = self.flood_waited_seconds.fetch_add(seconds, Ordering::SeqCst) + seconds;
            let _ = self
                .limit
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |limit| Some((limit / 2).max(1)));
            if total > PART_FLOOD_BUDGET_SECONDS {
                return false;
            }
        }
        true
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn pick(&self, exclude: Option<usize>) -> usize {
        let len = self.in_flight.len();
        if len <= 1 {
            self.in_flight[0].fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        let now = self.now_ms();
        let start = self.cursor.fetch_add(1, Ordering::Relaxed) % len;
        let mut best_healthy: Option<(usize, usize)> = None;
        let mut best_any: Option<(usize, usize)> = None;
        for offset in 0..len {
            let idx = (start + offset) % len;
            if exclude == Some(idx) {
                continue;
            }
            let load = self.in_flight[idx].load(Ordering::Relaxed);
            if best_any.is_none_or(|(_, best_load)| load < best_load) {
                best_any = Some((idx, load));
            }
            if self.cooldown_until_ms[idx].load(Ordering::Relaxed) <= now
                && best_healthy.is_none_or(|(_, best_load)| load < best_load)
            {
                best_healthy = Some((idx, load));
            }
        }
        let chosen = best_healthy.or(best_any).map_or(0, |(idx, _)| idx);
        self.in_flight[chosen].fetch_add(1, Ordering::Relaxed);
        chosen
    }

    fn release(&self, idx: usize) {
        self.in_flight[idx].fetch_sub(1, Ordering::Relaxed);
    }

    fn penalize(&self, idx: usize) {
        let until = self.now_ms().saturating_add(SENDER_COOLDOWN.as_millis() as u64);
        self.cooldown_until_ms[idx].store(until, Ordering::Relaxed);
    }
}

/// One part, routed to the least-loaded healthy sender and failed over immediately onto another healthy sender on
/// a connection error. A flood wait goes through the file's flood gate ([`SenderBalancer`]) and is not a failed
/// attempt; once the file's flood budget is used up it fails with the domain `telegram_flood_wait`, which the call
/// policy does not retry, so the storage pipeline reschedules the upload after the wait instead of re-sending it.
async fn send_part_balanced(
    senders: &[&dyn PartSender],
    balancer: &SenderBalancer,
    request: PartRequest,
) -> Result<(), MtprotoError> {
    let mut last_failed: Option<usize> = None;
    let mut attempt = 0u32;
    loop {
        balancer.admit().await;
        let idx = balancer.pick(last_failed);
        let outcome = senders[idx].send_part(request.clone()).await;
        balancer.release(idx);
        balancer.finish(matches!(outcome, Ok(true)));
        let failure = match outcome {
            Ok(true) => return Ok(()),
            Ok(false) => MtprotoError::Io(std::io::Error::other("Telegram did not accept the file part")),
            Err(error) if error.is_connection() || matches!(error, MtprotoError::Io(_)) => {
                balancer.penalize(idx);
                last_failed = Some(idx);
                error
            }
            Err(error) => match flood_wait_seconds(&error) {
                Some(seconds) if balancer.flooded(seconds) => continue,
                Some(seconds) => return Err(MtprotoError::Domain(DomainError::telegram_flood_wait(seconds))),
                None => return Err(error),
            },
        };
        if attempt == PART_RETRIES {
            return Err(failure);
        }
        // Fail over immediately when another connection is available; only back off on single-connection retries.
        if senders.len() == 1 || attempt > 0 {
            tokio::time::sleep(Duration::from_secs_f64(0.25 * f64::from(attempt + 1))).await;
        }
        attempt += 1;
    }
}

/// One part over a fixed slice (used by `upload_bytes`).
async fn send_part(senders: &[&dyn PartSender], worker: usize, request: PartRequest) -> Result<(), MtprotoError> {
    let balancer = SenderBalancer::new(senders.len());
    let _ = worker;
    send_part_balanced(senders, &balancer, request).await
}

async fn open(path: &Path) -> Result<std::fs::File, MtprotoError> {
    let path = path.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || std::fs::File::open(path))
        .await
        .map_err(std::io::Error::other)??)
}

#[cfg(unix)]
fn read_part_at(handle: &std::fs::File, offset: u64, length: usize) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let mut data = vec![0u8; length];
    let mut filled = 0;
    while filled < length {
        let read = handle.read_at(&mut data[filled..], offset + filled as u64)?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    data.truncate(filled);
    Ok(data)
}

#[cfg(windows)]
fn read_part_at(handle: &std::fs::File, offset: u64, length: usize) -> std::io::Result<Vec<u8>> {
    use std::os::windows::fs::FileExt;
    let mut data = vec![0u8; length];
    let mut filled = 0;
    while filled < length {
        let read = handle.seek_read(&mut data[filled..], offset + filled as u64)?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    data.truncate(filled);
    Ok(data)
}

#[cfg(not(any(unix, windows)))]
fn read_part_at(handle: &std::fs::File, offset: u64, length: usize) -> std::io::Result<Vec<u8>> {
    let mut cloned = handle.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::with_capacity(length);
    cloned.take(length as u64).read_to_end(&mut data)?;
    Ok(data)
}

fn md5_slice(handle: &std::fs::File, offset: i64, length: i64) -> std::io::Result<String> {
    let mut digest = Md5::new();
    let mut pos = offset as u64;
    let mut remaining = length.max(0) as usize;
    while remaining > 0 {
        let step = remaining.min(IO_CHUNK_BYTES as usize);
        let chunk = read_part_at(handle, pos, step)?;
        if chunk.is_empty() {
            break;
        }
        digest.update(&chunk);
        pos += chunk.len() as u64;
        remaining -= chunk.len();
    }
    Ok(hex::encode(digest.finalize()))
}

/// MD5 (RFC 1321) for `InputFile.md5_checksum`; not used for security. Kept local because the workspace has no
/// md5 crate (grammers uses `md5` 0.8 internally; it could replace this).
pub struct Md5 {
    state: [u32; 4],
    buffer: Vec<u8>,
    length: u64,
}

impl Default for Md5 {
    fn default() -> Self {
        Self::new()
    }
}

impl Md5 {
    pub fn new() -> Self {
        Self {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            buffer: Vec::with_capacity(64),
            length: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if !self.buffer.is_empty() {
            let take = (64 - self.buffer.len()).min(data.len());
            self.buffer.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buffer.len() == 64 {
                let block: [u8; 64] = self.buffer[..].try_into().unwrap_or([0u8; 64]);
                self.process(&block);
                self.buffer.clear();
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap_or([0u8; 64]);
            self.process(&block);
            data = &data[64..];
        }
        self.buffer.extend_from_slice(data);
    }

    pub fn finalize(mut self) -> [u8; 16] {
        let bit_length = self.length.wrapping_mul(8);
        let mut padding = vec![0x80u8];
        let used = (self.buffer.len() + 1) % 64;
        let zeros = if used <= 56 { 56 - used } else { 120 - used };
        padding.extend(std::iter::repeat_n(0u8, zeros));
        padding.extend_from_slice(&bit_length.to_le_bytes());
        let length = self.length;
        self.update(&padding);
        self.length = length;
        let mut out = [0u8; 16];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    fn process(&mut self, block: &[u8; 64]) {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
            14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10,
            15, 21, 6, 10, 15, 21,
        ];
        let k: [u32; 64] = std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32);
        let m: [u32; 16] = std::array::from_fn(|i| {
            u32::from_le_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]])
        });
        let [mut a, mut b, mut c, mut d] = self.state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(k[i])
                .wrapping_add(m[g])
                .rotate_left(S[i]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(rotated);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::AtomicUsize;

    fn md5_hex(data: &[u8]) -> String {
        let mut digest = Md5::new();
        digest.update(data);
        hex::encode(digest.finalize())
    }

    #[test]
    fn md5_matches_rfc_1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
        let mut split = Md5::new();
        split.update(b"message ");
        split.update(b"digest");
        assert_eq!(hex::encode(split.finalize()), "f96b697d7cb7938d525a2f31aaf161d0");
    }

    /// Answers part requests and tracks how many were in flight at once. With `release_at`, every request waits
    /// until that many are in flight together, so the parallelism check does not depend on timer resolution.
    struct Recorder {
        parts: parking_lot::Mutex<HashMap<i32, Vec<u8>>>,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        kinds: parking_lot::Mutex<HashSet<&'static str>>,
        fail: AtomicUsize,
        release_at: usize,
        released: tokio::sync::Notify,
        released_flag: std::sync::atomic::AtomicBool,
    }

    impl Recorder {
        fn new(fail_first: usize, release_at: usize) -> Self {
            Self {
                parts: parking_lot::Mutex::new(HashMap::new()),
                in_flight: AtomicUsize::new(0),
                max_in_flight: AtomicUsize::new(0),
                kinds: parking_lot::Mutex::new(HashSet::new()),
                fail: AtomicUsize::new(fail_first),
                release_at,
                released: tokio::sync::Notify::new(),
                released_flag: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    #[async_trait]
    impl PartSender for Recorder {
        async fn send_part(&self, request: PartRequest) -> Result<bool, MtprotoError> {
            self.kinds.lock().insert(match request {
                PartRequest::Small { .. } => "small",
                PartRequest::Big { .. } => "big",
            });
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            if self.release_at > 0 {
                if now >= self.release_at {
                    self.released_flag.store(true, Ordering::SeqCst);
                    self.released.notify_waiters();
                }
                while !self.released_flag.load(Ordering::SeqCst) {
                    let _ = tokio::time::timeout(Duration::from_millis(20), self.released.notified()).await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) > 0 {
                self.fail.fetch_sub(1, Ordering::SeqCst);
                return Err(MtprotoError::Io(std::io::Error::other("lost")));
            }
            self.parts.lock().insert(request.file_part(), request.bytes().to_vec());
            Ok(true)
        }
    }

    #[test]
    fn a_big_file_uploads_its_parts_in_parallel_and_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("blob");
        let mut data: Vec<u8> = (0..=255u8).cycle().take((PART_SIZE * 5) as usize / 256 * 256).collect();
        data.extend_from_slice(b"tail");
        std::fs::write(&source, &data).unwrap();
        let recorder = Recorder::new(0, 4);
        let progress_log = Arc::new(parking_lot::Mutex::new(Vec::<i64>::new()));
        let log = Arc::clone(&progress_log);
        let progress: Progress = Arc::new(move |sent, _total| {
            let log = Arc::clone(&log);
            Box::pin(async move { log.lock().push(sent) })
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime
            .block_on(upload_input_file_with(
                &recorder,
                &source,
                Some("x.bpart"),
                4,
                Some(progress),
                PART_SIZE * 2,
            ))
            .unwrap();
        match handle {
            tl::enums::InputFile::Big(big) => {
                assert_eq!(big.parts, 6);
                assert_eq!(big.name, "x.bpart");
            }
            other => panic!("unexpected handle {other:?}"),
        }
        assert_eq!(*recorder.kinds.lock(), HashSet::from(["big"]));
        let parts = recorder.parts.lock();
        let joined: Vec<u8> = (0..6).flat_map(|index| parts[&index].clone()).collect();
        assert_eq!(joined, data);
        assert_eq!(recorder.max_in_flight.load(Ordering::SeqCst), 4);
        let log = progress_log.lock();
        assert_eq!(*log.last().unwrap(), data.len() as i64);
        let mut sorted = log.clone();
        sorted.sort();
        assert_eq!(*log, sorted);
    }

    #[test]
    fn parts_spread_over_every_connection_and_move_off_a_broken_one() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("blob");
        let data: Vec<u8> = (0..=255u8).cycle().take((PART_SIZE * 8) as usize).collect();
        std::fs::write(&source, &data).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let upload = |senders: &[&dyn PartSender]| {
            runtime
                .block_on(upload_input_file_over(senders, &source, None, 2, None, PART_SIZE * 2))
                .unwrap()
        };
        let joined = |recorders: &[&Recorder]| -> Vec<u8> {
            (0..8)
                .flat_map(|index| {
                    recorders
                        .iter()
                        .find_map(|recorder| recorder.parts.lock().get(&index).cloned())
                        .unwrap()
                })
                .collect()
        };

        let (first, second) = (Recorder::new(0, 0), Recorder::new(0, 0));
        let handle = upload(&[&first, &second]);
        assert!(matches!(handle, tl::enums::InputFile::Big(ref big) if big.parts == 8));
        assert_eq!(joined(&[&first, &second]), data);
        for recorder in [&first, &second] {
            assert!(!recorder.parts.lock().is_empty());
            assert!(recorder.max_in_flight.load(Ordering::SeqCst) <= 2);
        }

        let (broken, healthy) = (Recorder::new(usize::MAX / 2, 0), Recorder::new(0, 0));
        upload(&[&broken, &healthy]);
        assert!(broken.parts.lock().is_empty());
        assert_eq!(joined(&[&healthy]), data);
    }

    #[test]
    fn a_range_upload_sends_only_the_requested_slice_without_copying() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("blob");
        let prefix = vec![b'a'; 123];
        let slice: Vec<u8> = (0..=255u8).cycle().take((PART_SIZE * 2 + 77) as usize).collect();
        let suffix = vec![b'z'; 456];
        let mut all = Vec::new();
        all.extend_from_slice(&prefix);
        all.extend_from_slice(&slice);
        all.extend_from_slice(&suffix);
        std::fs::write(&source, &all).unwrap();

        let recorder = Recorder::new(0, 0);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime
            .block_on(upload_input_file_range_over(
                &[&recorder],
                &source,
                Some((prefix.len() as i64, slice.len() as i64)),
                Some("part-1.bpart"),
                2,
                None,
                PART_SIZE,
            ))
            .unwrap();
        match handle {
            tl::enums::InputFile::Big(big) => {
                assert_eq!(big.parts, 3);
                assert_eq!(big.name, "part-1.bpart");
            }
            other => panic!("unexpected handle {other:?}"),
        }
        let parts = recorder.parts.lock();
        let joined: Vec<u8> = (0..3).flat_map(|index| parts[&index].clone()).collect();
        assert_eq!(joined, slice);
    }

    #[test]
    fn a_short_flood_wait_on_a_part_waits_and_goes_again() {
        struct FloodOnce(AtomicUsize);

        #[async_trait]
        impl PartSender for FloodOnce {
            async fn send_part(&self, _request: PartRequest) -> Result<bool, MtprotoError> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(super::super::errors::rpc_error(420, "FLOOD_WAIT_1", None));
                }
                Ok(true)
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("small");
        std::fs::write(&source, b"tiny").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let sender = FloodOnce(AtomicUsize::new(0));
        runtime
            .block_on(upload_input_file_with(&sender, &source, None, 1, None, BIG_FILE_BYTES))
            .unwrap();
        assert_eq!(sender.0.load(Ordering::SeqCst), 2);

        let long = rpc_long_flood();
        assert!(flood_wait_seconds(&long).unwrap() > PART_FLOOD_WAIT_MAX_SECONDS);
    }

    /// Answers `FLOOD_PREMIUM_WAIT_1` to the first `floods` parts, then accepts everything.
    struct PremiumFlood {
        floods: AtomicUsize,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl PartSender for PremiumFlood {
        async fn send_part(&self, _request: PartRequest) -> Result<bool, MtprotoError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let left = self.floods.load(Ordering::SeqCst);
            if left > 0
                && self
                    .floods
                    .compare_exchange(left, left - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                return Err(super::super::errors::rpc_error(420, "FLOOD_PREMIUM_WAIT_1", None));
            }
            Ok(true)
        }
    }

    #[test]
    fn repeated_flood_waits_are_not_failed_attempts() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("blob");
        std::fs::write(&source, vec![7u8; (PART_SIZE * 3) as usize]).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let floods = PART_RETRIES as usize + 2;
        let sender = PremiumFlood {
            floods: AtomicUsize::new(floods),
            calls: AtomicUsize::new(0),
        };
        runtime
            .block_on(upload_input_file_with(&sender, &source, None, 1, None, PART_SIZE))
            .unwrap();
        assert_eq!(sender.calls.load(Ordering::SeqCst), 3 + floods);
    }

    #[test]
    fn a_flood_wait_too_long_to_sit_through_is_a_domain_flood_wait() {
        struct LongFlood;

        #[async_trait]
        impl PartSender for LongFlood {
            async fn send_part(&self, _request: PartRequest) -> Result<bool, MtprotoError> {
                Err(rpc_long_flood())
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("blob");
        std::fs::write(&source, b"tiny").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime
            .block_on(upload_input_file_with(
                &LongFlood,
                &source,
                None,
                1,
                None,
                BIG_FILE_BYTES,
            ))
            .unwrap_err();
        match error {
            MtprotoError::Domain(domain) => {
                assert_eq!(domain.code, bento_domain::errors::TELEGRAM_FLOOD_WAIT);
                assert_eq!(domain.retry_after_seconds(), Some(600));
            }
            other => panic!("unexpected error {other:?}"),
        }
        // Not an RPC flood: the call policy hands it to the storage pipeline instead of re-running the upload.
        assert!(flood_wait_seconds(&MtprotoError::Domain(DomainError::telegram_flood_wait(600))).is_none());
    }

    #[test]
    fn a_flood_halves_the_parts_in_flight_and_accepted_parts_grow_it_back() {
        let balancer = SenderBalancer::new(4);
        balancer.limit_in_flight(16);
        assert!(balancer.flooded(5));
        assert_eq!(balancer.limit.load(Ordering::SeqCst), 8);
        // Parts flooded together share one wait: the limit and the budget move once.
        assert!(balancer.flooded(5));
        assert_eq!(balancer.limit.load(Ordering::SeqCst), 8);
        assert_eq!(balancer.flood_waited_seconds.load(Ordering::SeqCst), 5);
        for _ in 0..FLOOD_RECOVERY_PARTS * 2 {
            balancer.active.fetch_add(1, Ordering::SeqCst);
            balancer.finish(true);
        }
        assert_eq!(balancer.limit.load(Ordering::SeqCst), 10);
        assert!(!balancer.flooded(PART_FLOOD_WAIT_MAX_SECONDS + 1));
    }

    fn rpc_long_flood() -> MtprotoError {
        super::super::errors::rpc_error(420, "FLOOD_WAIT_600", None)
    }

    #[test]
    fn a_small_file_carries_its_md5_and_survives_a_lost_part() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("small");
        std::fs::write(&source, vec![b's'; 1000]).unwrap();
        let recorder = Recorder::new(1, 0);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime
            .block_on(upload_input_file_with(
                &recorder,
                &source,
                None,
                PARALLEL_PARTS,
                None,
                BIG_FILE_BYTES,
            ))
            .unwrap();
        match handle {
            tl::enums::InputFile::File(file) => {
                assert_eq!(file.parts, 1);
                assert_eq!(file.name, "small");
                assert_eq!(file.md5_checksum, md5_hex(&vec![b's'; 1000]));
            }
            other => panic!("unexpected handle {other:?}"),
        }
        assert_eq!(*recorder.kinds.lock(), HashSet::from(["small"]));
        assert_eq!(recorder.parts.lock()[&0], vec![b's'; 1000]);
    }
}
