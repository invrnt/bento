mod common;

use std::collections::HashMap;

use base64::Engine as _;
use serde_json::Value;

use bento_application::content::FULL_FETCH_THRESHOLD_BYTES;
use bento_domain::assets::AssetMetadata;
use bento_domain::file_io::sha256_file;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_http::routes_content::CONTENT_SECURITY_POLICY;
use bento_infrastructure::settings::Settings;
use bento_ports::blob_store::StoreOptions;
use common::{
    App, cached_path, cut_network, make_remote_only, migrated_local_settings, pipeline, restore_network, serial,
    upload_originals, vault_app,
};

/// A 16x16 white RGB PNG.
const PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFElEQVR4nGP4TyJgGNUwqmH4agAAr639H708R/EAAAAASUVORK5CYII=";

fn png_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap()
}

fn local_app(root: &std::path::Path) -> App {
    App::new(migrated_local_settings(&root.join("data")))
}

/// The jobs of `asset_id` by type.
async fn asset_jobs(app: &App, asset_id: &str) -> HashMap<String, Value> {
    common::items(&app.get("/api/jobs").await.expect(200))
        .into_iter()
        .filter(|item| item["asset_id"] == asset_id)
        .map(|item| (item["type"].as_str().unwrap().to_string(), item))
        .collect()
}

// Assets API ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn upload_duplicate_download_and_logical_delete_local_mode() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());
    let content = b"private document";

    let first = app
        .call("POST", "/api/assets/upload")
        .multipart(&[common::Part::file("file", "note.txt", "text/plain", content)])
        .send()
        .await;
    let body = first.expect(200);
    assert_eq!(body["filename"], "note.txt");
    assert_eq!(body["mime_type"], "text/plain");
    // Its text is read by the worker's `text_extract` job (with or without OCR), so it is not settled yet.
    assert_eq!(body["processing_state"], "blob_stored");
    assert_eq!(body["duplicate"], false);
    assert_eq!(first.header("x-bento-duplicate").as_deref(), Some("false"));

    let duplicate = app
        .call("POST", "/api/assets/upload")
        .multipart(&[common::Part::file("file", "renamed.txt", "text/plain", content)])
        .send()
        .await;
    let duplicate_body = duplicate.expect(200);
    assert_eq!(duplicate_body["id"], body["id"]);
    assert_eq!(duplicate_body["duplicate"], true);
    assert_eq!(duplicate.header("x-bento-duplicate").as_deref(), Some("true"));

    let id = body["id"].as_str().unwrap();
    let download = app.get(&format!("/api/assets/{id}/download")).await;
    assert_eq!(download.code(), 200);
    assert_eq!(&download.body[..], content);

    app.delete(&format!("/api/assets/{id}")).await.expect(200);
    assert_eq!(app.get(&format!("/api/assets/{id}")).await.code(), 404);
}

#[tokio::test]
async fn asset_error_model_for_missing_asset_and_unsupported_preview() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());

    let missing = app.get("/api/assets/asset_missing").await;
    let body = missing.expect_error(404, "asset_not_found");
    assert!(body["error"]["request_id"].as_str().is_some_and(|id| !id.is_empty()));

    let asset = app.upload("notes.txt", b"plain text", "text/plain").await;
    let preview = app
        .get(&format!("/api/assets/{}/preview", asset["id"].as_str().unwrap()))
        .await;
    preview.expect_error(415, "unsupported_media_type");
}

#[tokio::test]
async fn upload_queues_ocr_after_the_thumbnail_when_ocr_is_configured() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        ocr_provider: "mock".to_string(),
        ..migrated_local_settings(&dir.path().join("data"))
    };
    let app = App::new(settings);
    let asset = app.upload("scan.png", &png_bytes(), "image/png").await;
    let by_type = asset_jobs(&app, asset["id"].as_str().unwrap()).await;
    assert!(
        by_type.contains_key("thumbnail") && by_type.contains_key("ocr"),
        "{by_type:?}"
    );
    assert!(by_type["thumbnail"]["priority"].as_i64().unwrap() < by_type["ocr"]["priority"].as_i64().unwrap());
    assert!(!by_type.contains_key("embedding")); // embeddings provider stays disabled
}

#[tokio::test]
async fn upload_queues_no_ocr_when_ocr_is_disabled() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());
    let asset = app.upload("scan.png", &png_bytes(), "image/png").await;
    let by_type = asset_jobs(&app, asset["id"].as_str().unwrap()).await;
    assert!(!by_type.contains_key("ocr"), "{by_type:?}");
}

// Content API ---------------------------------------------------------------------------------------------------------

/// 153,600 bytes: many 4 KiB cipher segments.
fn content() -> Vec<u8> {
    (0..600).flat_map(|_| 0..=255u8).collect()
}

/// Above the full-fetch threshold, so a remote-only original is read by ranges, never fetched whole into the cache.
fn large_content() -> Vec<u8> {
    let repeats = (FULL_FETCH_THRESHOLD_BYTES as usize + 1024 * 1024) / 256;
    (0..repeats).flat_map(|_| 0..=255u8).collect()
}

#[tokio::test]
async fn content_serves_local_files_with_ranges_and_headers() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());
    let asset = app.upload("nota.txt", b"0123456789abcdef", "text/plain").await;
    let url = format!("/api/assets/{}/content", asset["id"].as_str().unwrap());
    let ranged = |range: &'static str| app.call("GET", &url).header("range", range).send();

    let full = app.get(&url).await;
    assert_eq!(full.code(), 200);
    assert_eq!(&full.body[..], b"0123456789abcdef");
    assert_eq!(full.header("accept-ranges").as_deref(), Some("bytes"));
    assert!(full.header("content-type").unwrap().starts_with("text/plain"));
    assert!(
        full.header("content-disposition")
            .unwrap()
            .starts_with("inline; filename=\"nota.txt\"")
    );
    assert_eq!(full.header("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(full.header("content-security-policy").unwrap().contains("sandbox"));

    let part = ranged("bytes=2-5").await;
    assert_eq!(part.code(), 206);
    assert_eq!(&part.body[..], b"2345");
    assert_eq!(part.header("content-range").as_deref(), Some("bytes 2-5/16"));
    assert_eq!(part.header("content-length").as_deref(), Some("4"));
    assert_eq!(&ranged("bytes=-3").await.body[..], b"def");
    assert_eq!(&ranged("bytes=10-").await.body[..], b"abcdef");
    assert_eq!(
        ranged("bytes=15-99").await.header("content-range").as_deref(),
        Some("bytes 15-15/16")
    );
    assert_eq!(ranged("bytes=0-1,4-5").await.code(), 200);

    for invalid in ["bytes=16-", "bytes=9-3", "bytes=x-1", "bytes=-0"] {
        let response = ranged(invalid).await;
        assert_eq!(response.code(), 416, "{invalid}");
        assert_eq!(
            response.header("content-range").as_deref(),
            Some("bytes */16"),
            "{invalid}"
        );
    }

    let head = app.call("HEAD", &url).header("range", "bytes=0-3").send().await;
    assert_eq!(head.code(), 206);
    assert!(head.body.is_empty());
    assert_eq!(head.header("content-length").as_deref(), Some("4"));
    assert_eq!(app.get("/api/assets/asset_missing/content").await.code(), 404);
}

#[tokio::test]
async fn remote_only_content_streams_ranges_from_the_vault() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = vault_app(dir.path()).await;
    let settings = app.settings.clone();
    let large = large_content();
    let asset = app.upload("clip.mp4", &large, "video/mp4").await;
    let asset_id = asset["id"].as_str().unwrap();
    upload_originals(&settings, &[asset_id]).await;
    let blob_id = make_remote_only(&settings, asset_id).await.id;
    let url = format!("/api/assets/{asset_id}/content");
    let size = large.len();

    for (start, end) in [
        (0, 0),
        (4095, 4096),
        (8190, 8200),
        (100_000, 140_000),
        (size / 2 - 3, size / 2 + 70_000),
    ] {
        let response = app
            .call("GET", &url)
            .header("range", &format!("bytes={start}-{end}"))
            .send()
            .await;
        assert_eq!(response.code(), 206, "{start}-{end}");
        assert!(response.body[..] == large[start..=end], "{start}-{end}");
        assert_eq!(
            response.header("content-range"),
            Some(format!("bytes {start}-{end}/{size}"))
        );
        assert_eq!(response.header("content-type").as_deref(), Some("video/mp4"));
    }
    let tail = app
        .call("GET", &url)
        .header("range", &format!("bytes={}-{}", size - 7, size - 1))
        .send()
        .await;
    assert_eq!(tail.code(), 206);
    assert!(tail.body[..] == large[size - 7..]);
    assert!(
        cached_path(&settings, &blob_id).await.is_none(),
        "ranges are read from the vault, never fetched whole"
    );

    let whole = app.get(&url).await;
    assert_eq!(whole.code(), 200);
    assert!(whole.body[..] == large[..]);
    let past = app
        .call("GET", &url)
        .header("range", &format!("bytes={size}-"))
        .send()
        .await;
    assert_eq!(past.code(), 416);
    assert!(cached_path(&settings, &blob_id).await.is_none());
}

#[tokio::test]
async fn download_and_thumbnail_fetch_remote_blobs_lazily_into_the_cache() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = vault_app(dir.path()).await;
    let settings = app.settings.clone();
    let cloud = dir.path().join("cloud");
    let mut pdf = b"%PDF-1.4 ".to_vec();
    pdf.extend(content());
    let asset = app.upload("informe.pdf", &pdf, "application/pdf").await;
    let asset_id = asset["id"].as_str().unwrap();
    upload_originals(&settings, &[asset_id]).await;
    let blob_id = make_remote_only(&settings, asset_id).await.id;

    let download = app.get(&format!("/api/assets/{asset_id}/download")).await;
    assert_eq!(download.code(), 200);
    assert!(download.body[..] == pdf[..]);
    assert_eq!(download.header("cache-control").as_deref(), Some("no-store"));
    assert!(
        download
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(download.header("x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(
        download.header("content-security-policy").as_deref(),
        Some(CONTENT_SECURITY_POLICY)
    );
    let cached = cached_path(&settings, &blob_id).await.expect("cached");
    assert!(std::fs::read(&cached).unwrap() == pdf);

    cut_network(&cloud); // served from the cache the second time: the vault is unreachable now
    assert!(app.get(&format!("/api/assets/{asset_id}/content")).await.body[..] == pdf[..]);

    assert_eq!(app.get(&format!("/api/assets/{asset_id}/thumbnail")).await.code(), 404);
    make_remote_only(&settings, asset_id).await;
    restore_network(&cloud);
    assert_eq!(app.post("/api/account/logout").await.code(), 200); // no session: the vault is not available
    let unavailable = app.get(&format!("/api/assets/{asset_id}/download")).await;
    unavailable.expect_error(503, "storage_unavailable");
}

// Playback copies (`architecture/video-playback-copies.md` §5) --------------------------------------------------------

/// Stores `bytes` as the playback copy of `asset_id` in the local blob store, as the `video_playback` job does.
async fn add_playback(settings: &Settings, asset_id: &str, bytes: &[u8]) -> BlobRef {
    let components = pipeline(settings);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("clip.playback.mp4");
    std::fs::write(&path, bytes).unwrap();
    let sha256 = sha256_file(&path).unwrap();
    let metadata = AssetMetadata::new("clip.playback.mp4", "video/mp4", bytes.len() as i64, sha256).unwrap();
    let blob_ref = components
        .local_store
        .store(
            &path.to_string_lossy(),
            Some(asset_id),
            BlobKind::Playback,
            &metadata,
            StoreOptions::default(),
        )
        .await
        .expect("store playback");
    components.blob_refs.add(&blob_ref).await.expect("playback ref");
    blob_ref
}

/// Bytes that differ from the original's at every offset checked.
fn playback_bytes(size: usize) -> Vec<u8> {
    (0..size).map(|index| (index % 253) as u8 ^ 0x5a).collect()
}

#[tokio::test]
async fn playback_serves_a_local_copy_with_ranges_and_headers() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());
    let asset = app.upload("clip.mp4", &content(), "video/mp4").await;
    let asset_id = asset["id"].as_str().unwrap();
    let url = format!("/api/assets/{asset_id}/playback");

    assert_eq!(asset["playback_url"], Value::Null);
    app.get(&url).await.expect_error(404, "playback_unavailable");
    app.get("/api/assets/asset_missing/playback")
        .await
        .expect_error(404, "asset_not_found");

    let copy = playback_bytes(20_000);
    add_playback(&app.settings, asset_id, &copy).await;
    let full = app.get(&url).await;
    assert_eq!(full.code(), 200);
    assert!(full.body[..] == copy[..]);
    assert_eq!(full.header("content-type").as_deref(), Some("video/mp4"));
    assert_eq!(full.header("content-length"), Some(copy.len().to_string()));
    assert_eq!(full.header("accept-ranges").as_deref(), Some("bytes"));
    assert_eq!(full.header("cache-control").as_deref(), Some("private, no-store"));
    assert!(
        full.header("content-disposition")
            .unwrap()
            .starts_with("inline; filename=\"clip.playback.mp4\"")
    );
    assert_eq!(full.header("x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(
        full.header("content-security-policy").as_deref(),
        Some(CONTENT_SECURITY_POLICY)
    );

    let part = app.call("GET", &url).header("range", "bytes=100-4195").send().await;
    assert_eq!(part.code(), 206);
    assert!(part.body[..] == copy[100..=4195]);
    assert_eq!(part.header("content-range").as_deref(), Some("bytes 100-4195/20000"));
    let past = app.call("GET", &url).header("range", "bytes=20000-").send().await;
    assert_eq!(past.code(), 416);
    assert_eq!(past.header("content-range").as_deref(), Some("bytes */20000"));

    let head = app.call("HEAD", &url).header("range", "bytes=0-9").send().await;
    assert_eq!(head.code(), 206);
    assert!(head.body.is_empty());
    assert_eq!(head.header("content-length").as_deref(), Some("10"));
    assert_eq!(head.header("content-type").as_deref(), Some("video/mp4"));

    // The original is untouched: `/content` still serves it.
    assert!(app.get(&format!("/api/assets/{asset_id}/content")).await.body[..] == content()[..]);
}

#[tokio::test]
async fn asset_responses_carry_a_playback_url_only_when_a_copy_exists() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = local_app(dir.path());
    let video = app.upload("clip.mp4", &content(), "video/mp4").await;
    let video_id = video["id"].as_str().unwrap();
    let photo = app.upload("scan.png", &png_bytes(), "image/png").await;
    let photo_id = photo["id"].as_str().unwrap();
    let playback_url = |body: &Value| body["playback_url"].clone();

    for path in [format!("/api/assets/{video_id}"), format!("/api/photos/{video_id}")] {
        assert_eq!(playback_url(&app.get(&path).await.expect(200)), Value::Null, "{path}");
    }
    add_playback(&app.settings, video_id, &playback_bytes(1000)).await;
    let expected = Value::String(format!("/api/assets/{video_id}/playback"));
    for path in [format!("/api/assets/{video_id}"), format!("/api/photos/{video_id}")] {
        assert_eq!(playback_url(&app.get(&path).await.expect(200)), expected, "{path}");
    }
    let detail = app.get(&format!("/api/assets/{photo_id}")).await.expect(200);
    assert_eq!(playback_url(&detail), Value::Null);
}

#[tokio::test]
async fn remote_only_playback_streams_ranges_from_the_vault() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = vault_app(dir.path()).await;
    let settings = app.settings.clone();
    let asset = app.upload("clip.mp4", &content(), "video/mp4").await;
    let asset_id = asset["id"].as_str().unwrap();
    // Far below the full-fetch threshold: an original this size would be downloaded whole on first open.
    let copy = playback_bytes(150_000);
    assert!((copy.len() as i64) < FULL_FETCH_THRESHOLD_BYTES);
    let local = add_playback(&settings, asset_id, &copy).await;
    let components = pipeline(&settings);
    components.pipeline.upload(&local.id).await.expect("upload playback");
    let remote = components
        .blob_refs
        .latest_for_asset(asset_id, BlobKind::Playback)
        .await
        .unwrap()
        .expect("playback ref");
    assert_eq!(remote.backend, StorageBackend::Telegram);
    components
        .cache
        .remove(std::slice::from_ref(&remote.id))
        .await
        .expect("cache remove");
    assert!(cached_path(&settings, &remote.id).await.is_none());
    let url = format!("/api/assets/{asset_id}/playback");
    let size = copy.len();

    for (start, end) in [(0, 0), (4095, 4096), (100_000, 140_000), (size - 7, size - 1)] {
        let response = app
            .call("GET", &url)
            .header("range", &format!("bytes={start}-{end}"))
            .send()
            .await;
        assert_eq!(response.code(), 206, "{start}-{end}");
        assert!(response.body[..] == copy[start..=end], "{start}-{end}");
        assert_eq!(
            response.header("content-range"),
            Some(format!("bytes {start}-{end}/{size}"))
        );
        assert_eq!(response.header("content-type").as_deref(), Some("video/mp4"));
    }
    let whole = app.get(&url).await;
    assert_eq!(whole.code(), 200);
    assert!(whole.body[..] == copy[..]);
    assert!(
        cached_path(&settings, &remote.id).await.is_none(),
        "a playback copy is streamed by ranges, never fetched whole"
    );
    let detail = app.get(&format!("/api/assets/{asset_id}")).await.expect(200);
    assert_eq!(detail["playback_url"], format!("/api/assets/{asset_id}/playback"));
}
