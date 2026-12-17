//! The Google Takeout import API over a small but realistic Takeout built in the test: two zips, a year folder, an
//! album folder with `metadata.json` repeating a year file, a favorite, the trash, a sidecar name cut to 51
//! characters, a file without sidecar, and a file already in Bento. Batches run through the service the
//! `takeout_import` job calls; a restart in the middle is simulated by dropping the process caches and the job.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use zip::write::{SimpleFileOptions, ZipWriter};

use bento_ports::repositories::AssetRepositoryPort;
use common::{App, pipeline, serial};

const ROOT: &str = "Takeout/Google Fotos";
const ALBUM: &str = "Vacaciones en Cartagena";
/// 2019-07-04T10:11:12Z.
const TAKEN_1: i64 = 1_562_235_072;
const TAKEN_PXL: i64 = 1_562_278_942;
const TAKEN_2: i64 = 1_562_300_000;

fn jpeg(index: usize) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/red-80x60-{index}.jpg"));
    std::fs::read(path).unwrap()
}

fn sidecar(title: &str, seconds: i64, location: Option<(f64, f64)>, favorited: bool) -> Vec<u8> {
    let (latitude, longitude) = location.unwrap_or((0.0, 0.0));
    json!({
        "title": title,
        "photoTakenTime": {"timestamp": seconds.to_string(), "formatted": "4 jul 2019"},
        "geoData": {"latitude": latitude, "longitude": longitude, "altitude": 0.0},
        "favorited": favorited,
    })
    .to_string()
    .into_bytes()
}

fn write_zip(path: &Path, files: &[(String, Vec<u8>)]) {
    let mut writer = ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, bytes) in files {
        writer.start_file(name.clone(), SimpleFileOptions::default()).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

/// The two zips of the Takeout, outside the data directory.
fn takeout(root: &Path) -> Vec<PathBuf> {
    let year = format!("{ROOT}/Photos from 2019");
    let album = format!("{ROOT}/{ALBUM}");
    let first = root.join("takeout-20261210T101010Z-001.zip");
    write_zip(
        &first,
        &[
            (format!("{year}/IMG_0001.jpg"), jpeg(0)),
            (
                format!("{year}/IMG_0001.jpg.supplemental-metadata.json"),
                sidecar("IMG_0001.jpg", TAKEN_1, Some((10.4236, -75.5478)), true),
            ),
            (format!("{year}/PXL_20190704_222222123.MP.jpg"), jpeg(1)),
            (
                format!("{year}/PXL_20190704_222222123.MP.jpg.supplemental-met.json"),
                sidecar("PXL_20190704_222222123.MP.jpg", TAKEN_PXL, None, false),
            ),
            (format!("{year}/no_sidecar.jpg"), jpeg(2)),
            (format!("{ROOT}/Trash/deleted.jpg"), jpeg(3)),
            (format!("{ROOT}/print-subscriptions.json"), b"{}".to_vec()),
        ],
    );
    let second = root.join("takeout-20261210T101010Z-002.zip");
    write_zip(
        &second,
        &[
            (
                format!("{album}/metadata.json"),
                json!({"title": ALBUM}).to_string().into_bytes(),
            ),
            (format!("{album}/IMG_0001.jpg"), jpeg(0)),
            (
                format!("{album}/IMG_0001.jpg.supplemental-metadata.json"),
                sidecar("IMG_0001.jpg", TAKEN_1, Some((10.4236, -75.5478)), true),
            ),
            (format!("{album}/IMG_0002.jpg"), jpeg(4)),
            (
                format!("{album}/IMG_0002.jpg.supplemental-metadata.json"),
                sidecar("IMG_0002.jpg", TAKEN_2, None, false),
            ),
        ],
    );
    vec![first, second]
}

fn paths(zips: &[PathBuf]) -> Value {
    json!({"paths": zips.iter().map(|path| path.to_string_lossy().into_owned()).collect::<Vec<_>>()})
}

async fn asset_named(app: &App, filename: &str) -> Value {
    let timeline = app.get("/api/photos/timeline?limit=100").await.expect(200);
    let groups = timeline["groups"].as_array().cloned().unwrap_or_default();
    groups
        .iter()
        .flat_map(|group| group["assets"].as_array().cloned().unwrap_or_default())
        .find(|item| item["filename"] == filename)
        .unwrap_or_else(|| panic!("{filename} not in the timeline: {timeline}"))
}

#[tokio::test]
async fn a_takeout_imports_with_dates_places_favorites_albums_and_resumes_after_a_restart() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = common::vault_app(root).await;
    let zips = takeout(root);
    // Already in Bento before the import.
    let existing = app.upload("mine.jpg", &jpeg(4), "image/jpeg").await;

    let preview = app
        .post_json("/api/imports/takeout/preview", paths(&zips))
        .await
        .expect(200);
    assert_eq!(
        common::keys(&preview),
        [
            "albums",
            "edited_copies",
            "favorites",
            "photos",
            "skipped_trash",
            "sources",
            "total_bytes",
            "videos",
            "with_location",
            "without_sidecar",
        ]
    );
    assert_eq!(preview["photos"], 4);
    assert_eq!(preview["videos"], 0);
    assert_eq!(preview["favorites"], 1);
    assert_eq!(preview["with_location"], 1);
    assert_eq!(preview["without_sidecar"], 1);
    assert_eq!(preview["skipped_trash"], 1);
    assert_eq!(preview["albums"], json!([{"key": ALBUM, "title": ALBUM, "items": 2}]));
    assert_eq!(preview["sources"][0]["kind"], "zip");
    assert_eq!(preview["sources"][0]["entries"], 7);

    let started = app.post_json("/api/imports/takeout", paths(&zips)).await.expect(202);
    let id = started["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("tki_"));
    // Planned by the job, not by the request.
    assert_eq!(started["status"], "planning");
    assert_eq!(started["total"], 0);
    assert!(started["reason"].is_null());
    assert_eq!(started["sources"][1]["available"], true);
    assert_eq!(
        common::keys(&started),
        [
            "albums",
            "created_at",
            "current",
            "duplicates",
            "errors",
            "failed",
            "finished_at",
            "id",
            "imported",
            "reason",
            "skipped",
            "sources",
            "status",
            "total",
            "updated_at",
        ]
    );
    let again = app.post_json("/api/imports/takeout", paths(&zips)).await;
    assert_eq!(
        again.expect_error(409, "conflict")["error"]["details"]["reason"],
        "import_running"
    );

    // The first job plans the import (reusing the preview's plan).
    assert!(pipeline(&app.settings).takeout.run_job().await.unwrap());
    let planned = app.get(&format!("/api/imports/takeout/{id}")).await.expect(200);
    assert_eq!(planned["status"], "importing");
    assert_eq!(planned["total"], 5);
    assert_eq!(planned["skipped"], 1);

    // The engine stops before the first batch ran: the job is lost, one item was taken.
    common::exec_sql(
        &app.data_dir(),
        &format!(
            "DELETE FROM jobs WHERE type = 'takeout_import'; \
             UPDATE takeout_import_items SET status = 'importing' WHERE import_id = '{id}' AND idx = 0;"
        ),
    );
    bento_infrastructure::storage_pipeline::reset_storage_pipeline();
    let app = App::new(app.settings.clone());
    let takeout = pipeline(&app.settings).takeout.clone();
    assert_eq!(takeout.resume_after_restart().await.unwrap(), 1);
    let queued = common::catalog(&app.data_dir())
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT payload FROM jobs WHERE type = 'takeout_import' AND status = 'queued'",
                [],
                |row| row.get::<_, String>(0),
            )?)
        })
        .unwrap();
    assert!(queued.contains(&id));
    while takeout.run_job().await.unwrap() {}

    let done = app.get(&format!("/api/imports/takeout/{id}")).await.expect(200);
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["imported"], 3, "{done}");
    assert_eq!(done["duplicates"], 1);
    assert_eq!(done["failed"], 0);
    assert_eq!(done["skipped"], 1);
    assert_eq!(done["albums"], 1);
    assert_eq!(done["errors"], json!([]));
    assert!(done["current"].is_null());
    assert!(done["finished_at"].is_string());
    assert!(done["reason"].is_null());
    let retry = app.post(&format!("/api/imports/takeout/{id}/retry-failed")).await;
    assert_eq!(
        retry.expect_error(409, "conflict")["error"]["details"]["reason"],
        "nothing_to_retry"
    );

    // Dates and place come from the sidecars.
    let first = asset_named(&app, "IMG_0001.jpg").await;
    assert_eq!(first["taken_source"], "sidecar", "{first}");
    assert_eq!(first["taken_at"], "2019-07-04T10:11:12+00:00");
    assert_eq!(first["favorite"], true);
    assert_eq!(first["mode"], "photos");
    let detail = app
        .get(&format!("/api/photos/{}", first["id"].as_str().unwrap()))
        .await
        .expect(200);
    assert_eq!(detail["sources"][0]["kind"], "takeout", "{detail}");
    assert_eq!(detail["sources"][0]["label"], "Google Photos");
    let pxl = asset_named(&app, "PXL_20190704_222222123.MP.jpg").await;
    assert_eq!(pxl["taken_source"], "sidecar");
    let plain = asset_named(&app, "no_sidecar.jpg").await;
    assert_ne!(plain["taken_source"], "sidecar");
    let stored = pipeline(&app.settings)
        .assets
        .get(first["id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.metadata.gps_lat, Some(10.4236));
    assert_eq!(stored.metadata.gps_lon, Some(-75.5478));

    // One album, with the album copy of IMG_0001 and the file that was already in Bento.
    let albums = app.get("/api/photos/albums").await.expect(200);
    let albums = common::items(&albums);
    assert_eq!(albums.len(), 1, "{albums:?}");
    assert_eq!(albums[0]["title"], ALBUM);
    let mut members: Vec<String> = albums[0]["asset_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    members.sort();
    let mut expected = vec![
        first["id"].as_str().unwrap().to_string(),
        existing["id"].as_str().unwrap().to_string(),
    ];
    expected.sort();
    assert_eq!(members, expected);

    let listed = app.get("/api/imports/takeout").await.expect(200);
    assert_eq!(listed["imports"][0]["id"], id.as_str());
    // Nothing is left to pause; the trashed file never reached Bento.
    let pause = app.post(&format!("/api/imports/takeout/{id}/pause")).await;
    assert_eq!(
        pause.expect_error(409, "conflict")["error"]["details"]["reason"],
        "invalid_state"
    );
    let timeline = app.get("/api/photos/timeline?limit=100").await.expect(200).to_string();
    assert!(!timeline.contains("deleted.jpg"));
}

#[tokio::test]
async fn takeout_errors_follow_the_contract() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = App::new(common::migrated_local_settings(&root.join("data")));
    let zips = takeout(root);

    let relative = app
        .post_json("/api/imports/takeout/preview", json!({"paths": ["takeout.zip"]}))
        .await;
    assert_eq!(
        relative.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "not_absolute"
    );
    // Android documents need the Android host's bridge.
    let document = app
        .post_json(
            "/api/imports/takeout/preview",
            json!({"paths": ["content://com.android.providers.downloads.documents/document/1"]}),
        )
        .await;
    assert_eq!(
        document.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "unsupported_source"
    );
    let missing = root.join("gone.zip").to_string_lossy().into_owned();
    let gone = app
        .post_json("/api/imports/takeout/preview", json!({"paths": [missing]}))
        .await;
    assert_eq!(
        gone.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "not_found"
    );
    let other = root.join("documents.zip");
    write_zip(&other, &[("Documents/a.txt".to_string(), b"a".to_vec())]);
    let not_takeout = app
        .post_json("/api/imports/takeout/preview", paths(std::slice::from_ref(&other)))
        .await;
    assert_eq!(
        not_takeout.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "not_a_takeout"
    );
    let garbage = root.join("garbage.zip");
    std::fs::write(&garbage, b"not a zip").unwrap();
    let unreadable = app.post_json("/api/imports/takeout/preview", paths(&[garbage])).await;
    assert_eq!(
        unreadable.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "unreadable_zip"
    );
    let inside = app.data_dir().join("copy.zip");
    std::fs::copy(&zips[0], &inside).unwrap();
    let inside = app.post_json("/api/imports/takeout/preview", paths(&[inside])).await;
    assert_eq!(
        inside.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "inside_data_dir"
    );
    app.post_json("/api/imports/takeout/preview", json!({"paths": []}))
        .await
        .expect(422);
    app.get("/api/imports/takeout/tki_unknown")
        .await
        .expect_error(404, "not_found");

    // Planning problems fail the started import with the reason.
    let failed = app.post_json("/api/imports/takeout", paths(&[other])).await.expect(202);
    assert_eq!(failed["status"], "planning");
    let takeout = pipeline(&app.settings).takeout.clone();
    assert!(!takeout.run_job().await.unwrap());
    let failed = app
        .get(&format!("/api/imports/takeout/{}", failed["id"].as_str().unwrap()))
        .await
        .expect(200);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["reason"], "not_a_takeout");

    let id = app.post_json("/api/imports/takeout", paths(&zips)).await.expect(202)["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Nothing to pause while planning.
    app.post(&format!("/api/imports/takeout/{id}/pause"))
        .await
        .expect_error(409, "conflict");
    takeout.run_job().await.unwrap();
    let paused = app.post(&format!("/api/imports/takeout/{id}/pause")).await.expect(200);
    assert_eq!(paused["status"], "paused");
    assert!(!pipeline(&app.settings).takeout.run_batch(&id).await.unwrap());
    let resumed = app.post(&format!("/api/imports/takeout/{id}/resume")).await.expect(200);
    assert_eq!(resumed["status"], "importing");
    let cancelled = app.post(&format!("/api/imports/takeout/{id}/cancel")).await.expect(200);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["imported"], 0);
    app.post(&format!("/api/imports/takeout/{id}/resume"))
        .await
        .expect_error(409, "conflict");
    let retry = app.post(&format!("/api/imports/takeout/{id}/retry-failed")).await;
    assert_eq!(
        retry.expect_error(409, "conflict")["error"]["details"]["reason"],
        "invalid_state"
    );
    // A cancelled import no longer blocks a new one.
    app.post_json("/api/imports/takeout", paths(&zips)).await.expect(202);
}
