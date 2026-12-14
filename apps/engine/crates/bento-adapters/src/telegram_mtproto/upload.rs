//! Parallel file upload: several `upload.saveFilePart`/`saveBigFilePart` requests in flight at once.
//!
//! Sending one 512 KiB part, waiting for the answer, then sending the next runs a transfer at
//! `part / (transmit time + round trip)`; on a phone ~70-200 ms from its data center that is a third of the link
//! or less. Pipelining parts keeps the link busy, and one connection still tops out far below a fast link (a
//! single MTProto session is served at a few MB/s), so big blobs spread their parts over several connections on
//! the same authorization ([`super::session::MtprotoSession::upload_clients`]), as Telegram's own apps and
//! Pyrogram do. The result is a regular `InputFile`/`InputFileBig` handle that `messages.sendMedia` (single
//! documents) and `messages.uploadMedia` (albums) accept as is: parts belong to the account, not the connection.

use std::future::Future;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use grammers_tl_types as tl;
use tokio::sync::Mutex as AsyncMutex;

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
/// Parts in flight on each connection when a file spreads over several ([`upload_input_file_over`]).
pub const PARTS_PER_CONNECTION: usize = 4;
pub const PART_RETRIES: u32 = 2;
/// A part answered with a flood wait up to this long waits and goes again instead of failing the whole file.
pub const PART_FLOOD_WAIT_MAX_SECONDS: i64 = 30;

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

/// Upload `path` with its parts spread over `clients` (`PARTS_PER_CONNECTION` in flight on each), or
/// `PARALLEL_PARTS` on one when there is a single client.
pub async fn upload_input_file_pooled(
    clients: &[MtprotoClient],
    path: &Path,
    name: Option<&str>,
    progress: Option<Progress>,
) -> Result<tl::enums::InputFile, MtprotoError> {
    let senders: Vec<&dyn PartSender> = clients.iter().map(|client| client as &dyn PartSender).collect();
    let parallel = if senders.len() > 1 {
        PARTS_PER_CONNECTION
    } else {
        PARALLEL_PARTS
    };
    upload_input_file_over(&senders, path, name, parallel, progress, BIG_FILE_BYTES).await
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

/// Upload over several senders: `parallel` parts in flight on each. A part that fails on one sender is retried
/// on the next, so one dropped connection does not fail the file.
pub async fn upload_input_file_over(
    senders: &[&dyn PartSender],
    path: &Path,
    name: Option<&str>,
    parallel: usize,
    progress: Option<Progress>,
    big_file_bytes: i64,
) -> Result<tl::enums::InputFile, MtprotoError> {
    if senders.is_empty() {
        return Err(MtprotoError::Io(std::io::Error::other("no connection to upload over")));
    }
    let source = path.to_path_buf();
    let size = tokio::fs::metadata(&source).await?.len() as i64;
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
    let md5 = if big {
        String::new()
    } else {
        let path = source.clone();
        tokio::task::spawn_blocking(move || md5_file(&path))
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

    let send_parts = |worker: usize| {
        let next = &next;
        let report = &report;
        let source = source.clone();
        async move {
            let mut handle = Some(open(&source).await?);
            loop {
                let index = next.fetch_add(1, Ordering::SeqCst);
                if index >= total_parts {
                    return Ok::<(), MtprotoError>(());
                }
                let file = handle.take().ok_or_else(|| std::io::Error::other("part reader lost"))?;
                let (file, data) = tokio::task::spawn_blocking(move || {
                    let mut file = file;
                    let data = read_part(&mut file, index);
                    (file, data)
                })
                .await
                .map_err(std::io::Error::other)?;
                handle = Some(file);
                let data = data?;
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
                send_part(senders, worker, request).await?;
                report(length).await;
            }
        }
    };

    let workers = (parallel.max(1) * senders.len()).min(total_parts as usize);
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

/// One part, retried a couple of times on a transient failure (a lost answer re-sends the same bytes). Worker
/// `worker` starts on sender `worker % len` and moves to the next one on each retry; a short flood wait is slept.
async fn send_part(senders: &[&dyn PartSender], worker: usize, request: PartRequest) -> Result<(), MtprotoError> {
    for attempt in 0..=PART_RETRIES {
        let sender = senders[(worker + attempt as usize) % senders.len()];
        let (failure, wait) = match sender.send_part(request.clone()).await {
            Ok(true) => return Ok(()),
            Ok(false) => (
                MtprotoError::Io(std::io::Error::other("Telegram did not accept the file part")),
                None,
            ),
            Err(error) if error.is_connection() || matches!(error, MtprotoError::Io(_)) => (error, None),
            Err(error) => match flood_wait_seconds(&error) {
                Some(seconds) if seconds <= PART_FLOOD_WAIT_MAX_SECONDS => (error, Some(seconds)),
                _ => return Err(error),
            },
        };
        if attempt == PART_RETRIES {
            return Err(failure);
        }
        let pause = wait.map_or(0.5 * f64::from(attempt + 1), |seconds| seconds.max(1) as f64);
        tokio::time::sleep(Duration::from_secs_f64(pause)).await;
    }
    Ok(())
}

async fn open(path: &Path) -> Result<std::fs::File, MtprotoError> {
    let path: PathBuf = path.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || std::fs::File::open(path))
        .await
        .map_err(std::io::Error::other)??)
}

fn read_part(handle: &mut std::fs::File, index: i64) -> std::io::Result<Vec<u8>> {
    handle.seek(SeekFrom::Start((index * PART_SIZE) as u64))?;
    let mut data = Vec::with_capacity(PART_SIZE as usize);
    handle.take(PART_SIZE as u64).read_to_end(&mut data)?;
    Ok(data)
}

fn md5_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = Md5::new();
    let mut buffer = vec![0u8; IO_CHUNK_BYTES as usize];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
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
