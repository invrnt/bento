//! Parallel upload beyond the two unit tests in `upload.rs`: the exact part layout Telegram
//! accepts (`upload.saveFilePart` up to 10 MiB, `upload.saveBigFilePart` above; every part but the last exactly
//! 512 KiB, a divisor of 512 KiB and a multiple of 1 KiB; one `file_id` and one `file_total_parts` per file).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use grammers_tl_types as tl;
use parking_lot::Mutex;

use bento_adapters::telegram_mtproto::errors::MtprotoError;
use bento_adapters::telegram_mtproto::upload::{
    BIG_FILE_BYTES, Md5, PARALLEL_PARTS, PART_RETRIES, PART_SIZE, PartRequest, PartSender, Progress, upload_bytes,
    upload_input_file_with,
};

#[derive(Default)]
struct Recorder {
    requests: Mutex<Vec<PartRequest>>,
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    failures: AtomicUsize,
    refuse: AtomicUsize,
    rpc_failure: Mutex<Option<String>>,
    attempts: AtomicUsize,
}

#[async_trait]
impl PartSender for Recorder {
    async fn send_part(&self, request: PartRequest) -> Result<bool, MtprotoError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        if let Some(name) = self.rpc_failure.lock().clone() {
            return Err(bento_adapters::telegram_mtproto::errors::rpc_error(400, &name, None));
        }
        if self.failures.load(Ordering::SeqCst) > 0 {
            self.failures.fetch_sub(1, Ordering::SeqCst);
            return Err(MtprotoError::Io(std::io::Error::other("answer lost")));
        }
        if self.refuse.load(Ordering::SeqCst) > 0 {
            self.refuse.fetch_sub(1, Ordering::SeqCst);
            return Ok(false);
        }
        self.requests.lock().push(request);
        Ok(true)
    }
}

impl Recorder {
    /// `file_part -> bytes`, checking every request belongs to one file and one kind.
    fn parts(&self, big: bool, total: i32) -> BTreeMap<i32, Vec<u8>> {
        let requests = self.requests.lock();
        let mut ids = std::collections::HashSet::new();
        let mut parts = BTreeMap::new();
        for request in requests.iter() {
            match request {
                PartRequest::Small {
                    file_id,
                    file_part,
                    bytes,
                } => {
                    assert!(!big, "a small file never uses saveBigFilePart");
                    ids.insert(*file_id);
                    assert!(
                        parts.insert(*file_part, bytes.clone()).is_none(),
                        "part {file_part} sent twice"
                    );
                }
                PartRequest::Big {
                    file_id,
                    file_part,
                    file_total_parts,
                    bytes,
                } => {
                    assert!(big, "a big file only uses saveBigFilePart");
                    assert_eq!(*file_total_parts, total);
                    ids.insert(*file_id);
                    assert!(
                        parts.insert(*file_part, bytes.clone()).is_none(),
                        "part {file_part} sent twice"
                    );
                }
            }
        }
        assert_eq!(ids.len(), 1, "every part carries the same file_id");
        assert_eq!(
            parts.keys().copied().collect::<Vec<_>>(),
            (0..total).collect::<Vec<_>>()
        );
        parts
    }
}

fn md5_hex(data: &[u8]) -> String {
    let mut digest = Md5::new();
    digest.update(data);
    hex::encode(digest.finalize())
}

fn pattern(size: usize) -> Vec<u8> {
    (0..size).map(|index| (index * 31 % 251) as u8).collect()
}

fn check_layout(parts: &BTreeMap<i32, Vec<u8>>, data: &[u8]) {
    let last = parts.len() as i32 - 1;
    for (index, bytes) in parts {
        if *index < last {
            assert_eq!(bytes.len() as i64, PART_SIZE, "part {index} is a full part");
        } else {
            assert!(bytes.len() as i64 <= PART_SIZE);
        }
    }
    let joined: Vec<u8> = parts.values().flatten().copied().collect();
    assert_eq!(joined, data, "the parts reassemble into exactly the file");
}

#[test]
fn the_part_size_follows_telegram_rules() {
    assert_eq!(PART_SIZE, 512 * 1024);
    assert_eq!(PART_SIZE % 1024, 0);
    assert_eq!((512 * 1024) % PART_SIZE, 0);
    assert_eq!(BIG_FILE_BYTES, 10 * 1024 * 1024);
    assert_eq!(PARALLEL_PARTS, 8);
}

#[tokio::test]
async fn a_file_of_exactly_ten_mib_is_small_and_one_byte_more_is_big() {
    let directory = tempfile::tempdir().unwrap();

    let exact = pattern(BIG_FILE_BYTES as usize);
    let path = directory.path().join("exact");
    std::fs::write(&path, &exact).unwrap();
    let recorder = Recorder::default();
    let handle = upload_input_file_with(&recorder, &path, Some("a.bpart"), 4, None, BIG_FILE_BYTES)
        .await
        .unwrap();
    match handle {
        tl::enums::InputFile::File(file) => {
            assert_eq!(file.parts, 20);
            assert_eq!(file.name, "a.bpart");
            assert_eq!(file.md5_checksum, md5_hex(&exact));
        }
        other => panic!("expected InputFile, got {other:?}"),
    }
    check_layout(&recorder.parts(false, 20), &exact);

    let mut over = exact;
    over.push(7);
    let path = directory.path().join("over");
    std::fs::write(&path, &over).unwrap();
    let recorder = Recorder::default();
    let handle = upload_input_file_with(&recorder, &path, None, 4, None, BIG_FILE_BYTES)
        .await
        .unwrap();
    match handle {
        tl::enums::InputFile::Big(big) => {
            assert_eq!(big.parts, 21);
            assert_eq!(big.name, "over");
        }
        other => panic!("expected InputFileBig, got {other:?}"),
    }
    let parts = recorder.parts(true, 21);
    assert_eq!(parts[&20], vec![7u8], "the last part holds the remainder");
    check_layout(&parts, &over);
}

#[tokio::test]
async fn small_and_empty_files_and_in_memory_payloads() {
    let directory = tempfile::tempdir().unwrap();

    // `max(1, ceil(size / PART_SIZE))`: an empty file is one empty part.
    let empty = directory.path().join("empty");
    std::fs::write(&empty, b"").unwrap();
    let recorder = Recorder::default();
    let handle = upload_input_file_with(&recorder, &empty, None, PARALLEL_PARTS, None, BIG_FILE_BYTES)
        .await
        .unwrap();
    match handle {
        tl::enums::InputFile::File(file) => {
            assert_eq!(file.parts, 1);
            assert_eq!(file.md5_checksum, "d41d8cd98f00b204e9800998ecf8427e");
        }
        other => panic!("expected InputFile, got {other:?}"),
    }
    assert_eq!(recorder.parts(false, 1)[&0], Vec::<u8>::new());

    // A part boundary: exactly two full parts, no trailing empty part.
    let two = pattern(2 * PART_SIZE as usize);
    let path = directory.path().join("two");
    std::fs::write(&path, &two).unwrap();
    let recorder = Recorder::default();
    let handle = upload_input_file_with(&recorder, &path, None, PARALLEL_PARTS, None, BIG_FILE_BYTES)
        .await
        .unwrap();
    assert!(matches!(handle, tl::enums::InputFile::File(ref file) if file.parts == 2));
    check_layout(&recorder.parts(false, 2), &two);

    // `upload_bytes` (sync documents) splits the same way and names the file.
    let payload = pattern(PART_SIZE as usize + 10);
    let recorder = Recorder::default();
    let handle = upload_bytes(&recorder, &payload, "x.bsync").await.unwrap();
    match handle {
        tl::enums::InputFile::File(file) => {
            assert_eq!((file.parts, file.name.as_str()), (2, "x.bsync"));
            assert_eq!(file.md5_checksum, md5_hex(&payload));
        }
        other => panic!("expected InputFile, got {other:?}"),
    }
    check_layout(&recorder.parts(false, 2), &payload);
}

#[tokio::test]
async fn parallel_parts_never_exceed_the_requested_workers_and_progress_reaches_the_size() {
    let directory = tempfile::tempdir().unwrap();
    let data = pattern(5 * PART_SIZE as usize + 4);
    let path = directory.path().join("blob");
    std::fs::write(&path, &data).unwrap();
    let recorder = Recorder::default();
    let log = Arc::new(Mutex::new(Vec::<(i64, i64)>::new()));
    let sink = Arc::clone(&log);
    let progress: Progress = Arc::new(move |sent, total| {
        let sink = Arc::clone(&sink);
        Box::pin(async move { sink.lock().push((sent, total)) })
    });
    let handle = upload_input_file_with(&recorder, &path, Some("x.bpart"), 3, Some(progress), 2 * PART_SIZE)
        .await
        .unwrap();
    assert!(matches!(handle, tl::enums::InputFile::Big(ref big) if big.parts == 6));
    check_layout(&recorder.parts(true, 6), &data);
    assert!(recorder.peak.load(Ordering::SeqCst) <= 3);
    let log = log.lock();
    assert_eq!(log.len(), 6, "one progress report per part");
    assert!(log.iter().all(|(_, total)| *total == data.len() as i64));
    assert!(log.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert_eq!(log.last().unwrap().0, data.len() as i64);
}

#[tokio::test]
async fn lost_parts_are_resent_a_bounded_number_of_times_and_rpc_errors_are_not() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("small");
    std::fs::write(&path, b"abc").unwrap();

    // A refused part (`False`) is retried like a lost answer.
    let recorder = Recorder::default();
    recorder.refuse.store(1, Ordering::SeqCst);
    upload_input_file_with(&recorder, &path, None, 1, None, BIG_FILE_BYTES)
        .await
        .unwrap();
    assert_eq!(recorder.attempts.load(Ordering::SeqCst), 2);

    // PART_RETRIES retries after the first attempt, then the error surfaces.
    let recorder = Recorder::default();
    recorder.failures.store(PART_RETRIES as usize + 1, Ordering::SeqCst);
    let error = upload_input_file_with(&recorder, &path, None, 1, None, BIG_FILE_BYTES)
        .await
        .unwrap_err();
    assert!(matches!(error, MtprotoError::Io(_)));
    assert_eq!(recorder.attempts.load(Ordering::SeqCst), PART_RETRIES as usize + 1);

    // An RPC error (e.g. FILE_PARTS_INVALID) is not a transient loss: no retry.
    let recorder = Recorder::default();
    *recorder.rpc_failure.lock() = Some("FILE_PARTS_INVALID".to_string());
    let error = upload_input_file_with(&recorder, &path, None, 1, None, BIG_FILE_BYTES)
        .await
        .unwrap_err();
    assert!(error.is("FILE_PARTS_INVALID"));
    assert_eq!(recorder.attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn vault_part_lookup_and_album_limits() {
    use bento_adapters::telegram_mtproto::chats::{MAX_CAPTION_CHARS, SAVED_MESSAGES_TITLE};
    use bento_adapters::telegram_mtproto::parts::{ALBUM_SIZE, FIND_CACHE_SECONDS, FIND_RECENT_LIMIT, REQUEST_SIZE};
    use bento_adapters::telegram_mtproto::transport::{
        ARCHIVE_FOLDER_ID, FIRST_CUSTOM_FILTER_ID, MAX_TEXT_CHARS, MUTE_FOREVER, check_text,
    };

    // An album is at most ten documents (12 parts go out as 10 + 2).
    assert_eq!(ALBUM_SIZE, 10);
    assert_eq!(
        (0..12)
            .collect::<Vec<_>>()
            .chunks(ALBUM_SIZE)
            .map(<[i32]>::len)
            .collect::<Vec<_>>(),
        vec![10, 2]
    );
    // `find_part` reads one page of recent history (never `messages.search`) and reuses it for a minute.
    assert_eq!(FIND_RECENT_LIMIT, 100);
    assert_eq!(FIND_CACHE_SECONDS, 60.0);
    // Range reads fetch whole 512 KiB `upload.getFile` requests.
    assert_eq!(REQUEST_SIZE, 512 * 1024);
    // Vault channels: muted forever (`2**31 - 1`), Files and Sync archived, the Bento folder a custom filter.
    assert_eq!(i64::from(MUTE_FOREVER), (1_i64 << 31) - 1);
    assert_eq!((ARCHIVE_FOLDER_ID, FIRST_CUSTOM_FILTER_ID), (1, 2));
    assert_eq!(MAX_TEXT_CHARS, 4096);
    assert!(check_text(&"x".repeat(4096)).is_ok());
    assert_eq!(check_text(&"x".repeat(4097)).unwrap_err().code, "validation_failed");
    assert_eq!(MAX_CAPTION_CHARS, 1024);
    assert_eq!(SAVED_MESSAGES_TITLE, "Saved Messages");
}

#[test]
fn part_documents_are_forced_files_named_by_their_attribute() {
    use bento_adapters::telegram_mtproto::messages::uploaded_document;

    let file: tl::enums::InputFile = tl::types::InputFile {
        id: 1,
        parts: 1,
        name: "abc.bpart".to_string(),
        md5_checksum: String::new(),
    }
    .into();
    let tl::enums::InputMedia::UploadedDocument(media) =
        uploaded_document(file, "abc.bpart", "application/octet-stream")
    else {
        panic!("expected an uploaded document");
    };
    assert!(media.force_file, "force_document=True");
    assert_eq!(media.mime_type, "application/octet-stream");
    assert_eq!(
        media.attributes,
        vec![tl::enums::DocumentAttribute::Filename(
            tl::types::DocumentAttributeFilename {
                file_name: "abc.bpart".to_string(),
            }
        )]
    );
}
