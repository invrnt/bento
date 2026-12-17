use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bento_domain::errors::{STORAGE_UNAVAILABLE, VALIDATION_FAILED};
use bento_domain::imports::CONTENT_UNREADABLE;
use bento_ports::takeout::{
    REASON_CANCELLED, REASON_ENTRY_NOT_FOUND, REASON_NOT_ABSOLUTE, REASON_NOT_FOUND, REASON_SIZE_MISMATCH,
    REASON_TOO_LARGE, REASON_TOO_MANY_ENTRIES, REASON_UNKNOWN_SOURCE, REASON_UNREADABLE_ZIP, REASON_UNSAFE_PATH,
    TakeoutArchivePort, TakeoutSourceKind, TakeoutSourceRef, takeout_error_reason,
};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

use super::TakeoutArchiveReader;

/// The cancel flag of extractions that run to the end.
static GO: AtomicBool = AtomicBool::new(false);

fn write_zip(path: &Path, method: CompressionMethod, files: &[(&str, &[u8])]) {
    let mut writer = ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(method);
    for (name, bytes) in files {
        if name.ends_with('/') {
            writer.add_directory(name.to_string(), options).unwrap();
        } else {
            writer.start_file(name.to_string(), options).unwrap();
            writer.write_all(bytes).unwrap();
        }
    }
    writer.finish().unwrap();
}

fn zip_ref(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> TakeoutSourceRef {
    let path = dir.join(name);
    write_zip(&path, CompressionMethod::Deflated, files);
    TakeoutSourceRef::Path(path)
}

/// Rewrites the declared uncompressed size of the only entry, in both its local and central headers.
fn patch_declared_size(path: &Path, size: u32) {
    let mut bytes = std::fs::read(path).unwrap();
    let patch = |bytes: &mut Vec<u8>, signature: &[u8], offset: usize| {
        let start = bytes.windows(4).position(|window| window == signature).unwrap();
        bytes[start + offset..start + offset + 4].copy_from_slice(&size.to_le_bytes());
    };
    patch(&mut bytes, b"PK\x03\x04", 22);
    patch(&mut bytes, b"PK\x01\x02", 24);
    std::fs::write(path, bytes).unwrap();
}

fn reason(error: &bento_domain::errors::DomainError) -> &str {
    takeout_error_reason(error).unwrap()
}

#[test]
fn lists_several_zips_in_source_order() {
    let dir = tempfile::tempdir().unwrap();
    let sources = vec![
        zip_ref(
            dir.path(),
            "takeout-001.zip",
            &[
                ("Takeout/", b""),
                ("Takeout/Google Fotos/", b""),
                ("Takeout/Google Fotos/Photos from 2019/IMG_1.jpg", b"jpeg-1"),
                (
                    "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg.supplemental-metadata.json",
                    b"{}",
                ),
            ],
        ),
        zip_ref(
            dir.path(),
            "takeout-002.zip",
            &[("Takeout/Google Fotos/Photos from 2019/IMG_2.jpg", b"jpeg-two")],
        ),
    ];
    let reader = TakeoutArchiveReader::new();

    let entries = reader.list(&sources).unwrap();
    let listed: Vec<(usize, &str, u64)> = entries
        .iter()
        .map(|entry| (entry.source_index, entry.path.as_str(), entry.size_bytes))
        .collect();
    assert_eq!(
        listed,
        vec![
            (0, "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg", 6),
            (
                0,
                "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg.supplemental-metadata.json",
                2
            ),
            (1, "Takeout/Google Fotos/Photos from 2019/IMG_2.jpg", 8),
        ]
    );

    let infos = reader.inspect(&sources).unwrap();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].kind, TakeoutSourceKind::Zip);
    assert_eq!(
        (infos[0].entries, infos[0].total_bytes, infos[0].readable),
        (2, 8, true)
    );
    assert_eq!((infos[1].entries, infos[1].total_bytes), (1, 8));

    let json = reader
        .read_small(
            &sources,
            0,
            "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg.supplemental-metadata.json",
            1024,
        )
        .unwrap();
    assert_eq!(json, b"{}");
    let dest = dir.path().join("out.jpg");
    let written = reader
        .extract(
            &sources,
            1,
            "Takeout/Google Fotos/Photos from 2019/IMG_2.jpg",
            &dest,
            &GO,
        )
        .unwrap();
    assert_eq!(written, 8);
    assert_eq!(std::fs::read(&dest).unwrap(), b"jpeg-two");

    // The same path in the other zip is another entry.
    let error = reader
        .read_small(&sources, 0, "Takeout/Google Fotos/Photos from 2019/IMG_2.jpg", 1024)
        .unwrap_err();
    assert_eq!(
        (error.code.as_str(), reason(&error)),
        (CONTENT_UNREADABLE, REASON_ENTRY_NOT_FOUND)
    );
}

#[test]
fn lists_a_folder_recursively_without_following_symlinks() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
    std::fs::create_dir(outside.path().join("dir")).unwrap();
    std::fs::write(outside.path().join("dir/inner.jpg"), b"inner").unwrap();

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Takeout");
    let year = root.join("Google Fotos/Photos from 2020");
    std::fs::create_dir_all(&year).unwrap();
    std::fs::write(year.join("a.jpg"), b"aaa").unwrap();
    std::fs::write(year.join("a.jpg.json"), b"{\"title\":\"a.jpg\"}").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), year.join("link.jpg")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("dir"), root.join("Google Fotos/linked")).unwrap();
    }
    let sources = vec![TakeoutSourceRef::Path(root.clone())];
    let reader = TakeoutArchiveReader::new();

    let paths: Vec<String> = reader
        .list(&sources)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert_eq!(
        paths,
        vec![
            "Google Fotos/Photos from 2020/a.jpg",
            "Google Fotos/Photos from 2020/a.jpg.json"
        ]
    );
    let info = &reader.inspect(&sources).unwrap()[0];
    assert_eq!(
        (info.kind, info.entries, info.total_bytes),
        (TakeoutSourceKind::Folder, 2, 20)
    );

    assert_eq!(
        reader
            .read_small(&sources, 0, "Google Fotos/Photos from 2020/a.jpg", 10)
            .unwrap(),
        b"aaa"
    );
    #[cfg(unix)]
    for path in [
        "Google Fotos/Photos from 2020/link.jpg",
        "Google Fotos/linked/inner.jpg",
    ] {
        let error = reader.read_small(&sources, 0, path, 1024).unwrap_err();
        assert_eq!(reason(&error), REASON_ENTRY_NOT_FOUND, "{path}");
    }
    let error = reader.read_small(&sources, 0, "../secret.txt", 1024).unwrap_err();
    assert_eq!(reason(&error), REASON_UNSAFE_PATH);
}

#[test]
fn refuses_traversal_and_unsafe_entry_names() {
    let dir = tempfile::tempdir().unwrap();
    let sources = vec![zip_ref(
        dir.path(),
        "evil.zip",
        &[
            ("../evil", b"evil"),
            ("Takeout/../../evil2", b"evil"),
            ("/etc/evil3", b"evil"),
            ("Takeout\\evil4", b"evil"),
            ("Takeout/ok.jpg", b"ok"),
        ],
    )];
    let reader = TakeoutArchiveReader::new();

    let paths: Vec<String> = reader
        .list(&sources)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert_eq!(paths, vec!["Takeout/ok.jpg"]);
    let info = &reader.inspect(&sources).unwrap()[0];
    assert_eq!((info.entries, info.refused_entries), (1, 4));

    for path in [
        "../evil",
        "Takeout/../../evil2",
        "/etc/evil3",
        "Takeout\\evil4",
        "Takeout/ok.jpg\0",
    ] {
        let error = reader
            .extract(&sources, 0, path, &dir.path().join("out"), &GO)
            .unwrap_err();
        assert_eq!(
            (error.code.as_str(), reason(&error)),
            (CONTENT_UNREADABLE, REASON_UNSAFE_PATH),
            "{path}"
        );
    }
    assert!(!dir.path().parent().unwrap().join("evil").exists());
}

#[test]
fn extracts_by_streaming_and_checks_the_declared_size() {
    let dir = tempfile::tempdir().unwrap();
    let big: Vec<u8> = (0..3 * 1024 * 1024u32).map(|value| (value % 251) as u8).collect();
    let sources = vec![zip_ref(dir.path(), "big.zip", &[("Takeout/video.mp4", &big)])];
    let reader = TakeoutArchiveReader::new();
    let dest = dir.path().join("video.mp4");
    assert_eq!(
        reader.extract(&sources, 0, "Takeout/video.mp4", &dest, &GO).unwrap(),
        big.len() as u64
    );
    assert_eq!(std::fs::read(&dest).unwrap(), big);

    // Larger than the read_small cap.
    let error = reader
        .read_small(&sources, 0, "Takeout/video.mp4", u64::MAX)
        .unwrap_err();
    assert_eq!(reason(&error), REASON_TOO_LARGE);

    // A zip bomb: the entry inflates far beyond its declared size.
    let bomb = dir.path().join("bomb.zip");
    write_zip(
        &bomb,
        CompressionMethod::Deflated,
        &[("Takeout/bomb.jpg", &vec![0u8; 4 * 1024 * 1024])],
    );
    patch_declared_size(&bomb, 1000);
    let sources = vec![TakeoutSourceRef::Path(bomb)];
    let dest = dir.path().join("bomb.jpg");
    let error = reader.extract(&sources, 0, "Takeout/bomb.jpg", &dest, &GO).unwrap_err();
    assert_eq!(
        (error.code.as_str(), reason(&error)),
        (CONTENT_UNREADABLE, REASON_SIZE_MISMATCH)
    );
    assert!(std::fs::metadata(&dest).unwrap().len() <= 1001);

    // A truncated entry: fewer bytes than declared.
    let short = dir.path().join("short.zip");
    write_zip(&short, CompressionMethod::Stored, &[("Takeout/short.jpg", &[7u8; 100])]);
    patch_declared_size(&short, 200);
    let sources = vec![TakeoutSourceRef::Path(short)];
    let error = reader
        .extract(&sources, 0, "Takeout/short.jpg", &dir.path().join("short.jpg"), &GO)
        .unwrap_err();
    assert_eq!(error.code, CONTENT_UNREADABLE);
    let error = reader.read_small(&sources, 0, "Takeout/short.jpg", 1024).unwrap_err();
    assert_eq!(reason(&error), REASON_SIZE_MISMATCH);
    assert_eq!(error.code, CONTENT_UNREADABLE);
}

#[test]
fn keeps_unicode_names() {
    let dir = tempfile::tempdir().unwrap();
    let album = "Takeout/Google Fotos/Vacaciones en Cartagena, España/niño en la montaña.jpg";
    let sources = vec![zip_ref(
        dir.path(),
        "unicode.zip",
        &[
            (album, b"foto"),
            ("Takeout/Google Fotos/Fotos de 2019/Año nuevo ñandú.jpg", b"otra"),
        ],
    )];
    let reader = TakeoutArchiveReader::new();
    let paths: Vec<String> = reader
        .list(&sources)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert!(paths.contains(&album.to_string()));
    assert!(paths.contains(&"Takeout/Google Fotos/Fotos de 2019/Año nuevo ñandú.jpg".to_string()));
    assert_eq!(reader.read_small(&sources, 0, album, 1024).unwrap(), b"foto");

    let folder = dir.path().join("carpeta");
    std::fs::create_dir_all(folder.join("Álbum ñ")).unwrap();
    std::fs::write(folder.join("Álbum ñ/canción.jpg"), b"x").unwrap();
    let sources = vec![TakeoutSourceRef::Path(folder)];
    let entries = reader.list(&sources).unwrap();
    assert_eq!(entries[0].path, "Álbum ñ/canción.jpg");
    assert_eq!(reader.read_small(&sources, 0, "Álbum ñ/canción.jpg", 10).unwrap(), b"x");
}

#[test]
fn handles_many_entries_and_the_entry_limit() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..5000)
        .map(|index| format!("Takeout/Google Fotos/Photos from 2019/IMG_{index}.jpg"))
        .collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|name| (name.as_str(), b"x" as &[u8])).collect();
    let first = zip_ref(dir.path(), "many-1.zip", &files);
    let second = zip_ref(dir.path(), "many-2.zip", &files[..10]);
    let sources = vec![first, second];

    let reader = TakeoutArchiveReader::new();
    assert_eq!(reader.list(&sources).unwrap().len(), 5010);
    assert_eq!(reader.read_small(&sources, 0, &names[4999], 10).unwrap(), b"x");

    // The limit counts across sources.
    let limited = TakeoutArchiveReader::new().with_max_entries(5005);
    let error = limited.list(&sources).unwrap_err();
    assert_eq!(
        (error.code.as_str(), reason(&error)),
        (VALIDATION_FAILED, REASON_TOO_MANY_ENTRIES)
    );
    assert_eq!(error.details["source_index"], 1);
    let infos = limited.inspect(&sources).unwrap();
    assert!(infos.iter().all(|info| info.readable));
}

#[test]
fn reports_bad_sources() {
    let dir = tempfile::tempdir().unwrap();
    let not_zip = dir.path().join("not.zip");
    std::fs::write(&not_zip, b"not a zip at all").unwrap();
    let sources = vec![
        TakeoutSourceRef::Path(dir.path().join("missing.zip")),
        TakeoutSourceRef::Path(not_zip),
        TakeoutSourceRef::Path(PathBuf::from("relative.zip")),
    ];
    let reader = TakeoutArchiveReader::new();

    let infos = reader.inspect(&sources).unwrap();
    let problems: Vec<(bool, Option<&str>)> = infos
        .iter()
        .map(|info| (info.readable, info.problem.as_deref()))
        .collect();
    assert_eq!(
        problems,
        vec![
            (false, Some(REASON_NOT_FOUND)),
            (false, Some(REASON_UNREADABLE_ZIP)),
            (false, Some(REASON_NOT_ABSOLUTE)),
        ]
    );
    let error = reader.list(&sources).unwrap_err();
    assert_eq!(
        (error.code.as_str(), reason(&error)),
        (VALIDATION_FAILED, REASON_NOT_FOUND)
    );
    let error = reader.read_small(&sources, 7, "a.json", 10).unwrap_err();
    assert_eq!(reason(&error), REASON_UNKNOWN_SOURCE);
}

#[test]
fn picks_up_a_rewritten_zip_and_reads_from_several_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("takeout.zip");
    write_zip(&path, CompressionMethod::Deflated, &[("a.jpg", b"first")]);
    let sources = Arc::new(vec![TakeoutSourceRef::Path(path.clone())]);
    let reader = Arc::new(TakeoutArchiveReader::new());
    assert_eq!(reader.read_small(&sources, 0, "a.jpg", 10).unwrap(), b"first");

    let names: Vec<String> = (0..64).map(|index| format!("f{index}.jpg")).collect();
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| (name.as_str(), name.repeat(100).into_bytes()))
        .collect();
    let borrowed: Vec<(&str, &[u8])> = files.iter().map(|(name, bytes)| (*name, bytes.as_slice())).collect();
    write_zip(&path, CompressionMethod::Deflated, &borrowed);

    let handles: Vec<_> = (0..8)
        .map(|thread| {
            let (reader, sources, out) = (reader.clone(), sources.clone(), dir.path().join(format!("t{thread}")));
            std::thread::spawn(move || {
                for index in (thread..64).step_by(8) {
                    let name = format!("f{index}.jpg");
                    let written = reader.extract(&sources, 0, &name, &out, &GO).unwrap();
                    assert_eq!(std::fs::read(&out).unwrap(), name.repeat(100).into_bytes());
                    assert_eq!(written, (name.len() * 100) as u64);
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
}

/// Opens `content://fake/<absolute path>` documents; counts the opens.
#[derive(Default)]
struct FakeDocuments {
    opens: std::sync::atomic::AtomicUsize,
    pipe: bool,
}

impl bento_ports::takeout::TakeoutDocumentOpener for FakeDocuments {
    fn open(&self, uri: &str) -> std::io::Result<std::fs::File> {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        #[cfg(unix)]
        if self.pipe {
            let (reader, _writer) = std::io::pipe()?;
            return Ok(std::fs::File::from(std::os::fd::OwnedFd::from(reader)));
        }
        let path = uri
            .strip_prefix("content://fake")
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::PermissionDenied))?;
        std::fs::File::open(path)
    }
}

fn document(path: &Path) -> TakeoutSourceRef {
    TakeoutSourceRef::Document(format!("content://fake{}", path.display()))
}

#[test]
fn reads_documents_through_the_opener() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("takeout-001.zip");
    write_zip(
        &path,
        CompressionMethod::Deflated,
        &[("Takeout/Google Fotos/Photos from 2019/IMG_1.jpg", b"jpeg-1")],
    );
    let documents = Arc::new(FakeDocuments::default());
    let reader = TakeoutArchiveReader::new().with_documents(documents.clone());
    assert!(reader.opens_documents());
    let sources = vec![document(&path)];

    let infos = reader.inspect(&sources).unwrap();
    assert!(infos[0].readable);
    assert_eq!(infos[0].kind, TakeoutSourceKind::Zip);
    assert_eq!(infos[0].entries, 1);
    let entries = reader.list(&sources).unwrap();
    assert_eq!(entries[0].path, "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg");
    let dest = dir.path().join("out.jpg");
    assert_eq!(reader.extract(&sources, 0, &entries[0].path, &dest, &GO).unwrap(), 6);
    assert_eq!(std::fs::read(&dest).unwrap(), b"jpeg-1");
    // The parsed archive (and its descriptor) is reused between calls.
    assert_eq!(documents.opens.load(std::sync::atomic::Ordering::SeqCst), 1);

    let missing = vec![document(&dir.path().join("gone.zip"))];
    let infos = reader.inspect(&missing).unwrap();
    assert!(!infos[0].readable);
    assert_eq!(infos[0].problem.as_deref(), Some(REASON_NOT_FOUND));
    let error = reader.extract(&missing, 0, "a.jpg", &dest, &GO).unwrap_err();
    assert!(error.is(VALIDATION_FAILED));
    assert_eq!(reason(&error), REASON_NOT_FOUND);
    let denied = vec![TakeoutSourceRef::Document("content://other/1".into())];
    assert_eq!(reason(&reader.list(&denied).unwrap_err()), REASON_NOT_FOUND);
}

#[test]
fn refuses_documents_without_an_opener_and_streams() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("takeout.zip");
    write_zip(&path, CompressionMethod::Stored, &[("a.jpg", b"a")]);
    let sources = vec![document(&path)];

    let reader = TakeoutArchiveReader::new();
    assert!(!reader.opens_documents());
    let error = reader.list(&sources).unwrap_err();
    assert_eq!(reason(&error), bento_ports::takeout::REASON_UNSUPPORTED_SOURCE);

    #[cfg(unix)]
    {
        let streaming = TakeoutArchiveReader::new().with_documents(Arc::new(FakeDocuments {
            pipe: true,
            ..FakeDocuments::default()
        }));
        let infos = streaming.inspect(&sources).unwrap();
        assert_eq!(infos[0].problem.as_deref(), Some(REASON_UNREADABLE_ZIP));
    }
}

#[test]
fn the_entry_limit_counts_media_and_json_only() {
    let dir = tempfile::tempdir().unwrap();
    let sources = vec![zip_ref(
        dir.path(),
        "mixed.zip",
        &[
            ("Takeout/archive_browser.html", b"<html>"),
            ("Takeout/Google Fotos/notes.txt", b"x"),
            ("Takeout/Google Fotos/Photos from 2019/IMG_1.jpg", b"jpeg"),
            ("Takeout/Google Fotos/Photos from 2019/IMG_1.jpg.json", b"{}"),
        ],
    )];
    let reader = TakeoutArchiveReader::new().with_max_entries(2);
    let paths: Vec<String> = reader
        .list(&sources)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert_eq!(
        paths,
        [
            "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg",
            "Takeout/Google Fotos/Photos from 2019/IMG_1.jpg.json"
        ]
    );
    // Every file still shows in the source's count.
    assert_eq!(reader.inspect(&sources).unwrap()[0].entries, 4);
    let tight = TakeoutArchiveReader::new().with_max_entries(1);
    assert_eq!(reason(&tight.list(&sources).unwrap_err()), REASON_TOO_MANY_ENTRIES);
}

#[test]
fn extraction_stops_when_cancelled_and_write_failures_are_storage_errors() {
    let dir = tempfile::tempdir().unwrap();
    let big = vec![7u8; 1024 * 1024];
    let sources = vec![zip_ref(dir.path(), "big.zip", &[("Takeout/big.mp4", &big)])];
    let reader = TakeoutArchiveReader::new();
    let cancel = AtomicBool::new(true);
    let error = reader
        .extract(&sources, 0, "Takeout/big.mp4", &dir.path().join("out"), &cancel)
        .unwrap_err();
    assert_eq!(
        (error.code.as_str(), reason(&error)),
        (CONTENT_UNREADABLE, REASON_CANCELLED)
    );
    cancel.store(false, Ordering::SeqCst);
    let error = reader
        .extract(&sources, 0, "Takeout/big.mp4", &dir.path().join("gone/out"), &cancel)
        .unwrap_err();
    assert_eq!(error.code, STORAGE_UNAVAILABLE);
}

#[test]
fn pooled_zips_close_on_release_and_after_being_idle() {
    let dir = tempfile::tempdir().unwrap();
    let sources = vec![zip_ref(dir.path(), "a.zip", &[("Takeout/a.jpg", b"a")])];
    let reader = TakeoutArchiveReader::new();
    reader.read_small(&sources, 0, "Takeout/a.jpg", 10).unwrap();
    assert_eq!(reader.zips.idle_count(), 1);
    reader.release();
    assert_eq!(reader.zips.idle_count(), 0);

    reader.read_small(&sources, 0, "Takeout/a.jpg", 10).unwrap();
    reader.zips.age_all(std::time::Duration::from_secs(61));
    let other = vec![zip_ref(dir.path(), "b.zip", &[("Takeout/b.jpg", b"b")])];
    reader.read_small(&other, 0, "Takeout/b.jpg", 10).unwrap();
    // The idle `a.zip` was closed by the next call; only `b.zip` stays.
    assert_eq!(reader.zips.idle_count(), 1);

    assert!(reader.check_source(&sources, 0).is_ok());
    std::fs::remove_file(dir.path().join("a.zip")).unwrap();
    assert_eq!(reason(&reader.check_source(&sources, 0).unwrap_err()), REASON_NOT_FOUND);
}
