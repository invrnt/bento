//! Albums and the photo timeline (the photo gallery
//! HTTP contract, `api/photo-backup-contract.md` §3.4).

mod common;

use std::path::Path;

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{Value, json};

use bento_adapters::db::models::format_datetime;
use bento_adapters::repositories::assets::SQLiteAssetRepository;
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, MediaSubtype, ProcessingState};
use bento_domain::photo_layout::photo_folder_ids;
use bento_domain::photo_time::CaptureSource;
use bento_ports::repositories::AssetRepositoryPort;
use common::{App, Part, exec_sql, migrated_local_settings, serial};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap()
}

async fn upload(app: &App, name: &str, content: &[u8], fields: &[(&str, &str)]) -> Value {
    let mut parts = vec![Part::file("file", name, "text/plain", content)];
    parts.extend(fields.iter().map(|(key, value)| Part::text(key, value)));
    app.call("POST", "/api/assets/upload")
        .multipart(&parts)
        .send()
        .await
        .expect(200)
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_string()
}

// Albums API ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn album_detail_and_item_removal_match_the_web_client() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(&dir.path().join("data")));
    let photo = upload(&app, "playa.txt", b"not really a photo", &[("mode", "photos")]).await;
    let album = app
        .post_json("/api/photos/albums", json!({"title": "Vacaciones"}))
        .await
        .expect(200);
    let album_url = format!("/api/photos/albums/{}", id(&album));
    app.post_json(&format!("{album_url}/items"), json!({"asset_id": id(&photo)}))
        .await
        .expect(200);

    let detail = app.get(&album_url).await.expect(200);
    assert_eq!(detail["title"], "Vacaciones");
    assert_eq!(detail["asset_ids"], json!([id(&photo)]));

    let removed = app
        .delete(&format!("{album_url}/items/{}", id(&photo)))
        .await
        .expect(200);
    assert_eq!(removed["asset_ids"], json!([]));
    assert_eq!(app.get(&album_url).await.expect(200)["asset_ids"], json!([]));

    app.get("/api/photos/albums/album_missing")
        .await
        .expect_error(404, "album_not_found");
    let missing = app
        .delete(&format!("/api/photos/albums/album_missing/items/{}", id(&photo)))
        .await;
    assert_eq!(missing.code(), 404);
}

#[tokio::test]
async fn album_rename_cover_and_delete_keep_the_photos() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(&dir.path().join("data")));
    let photo = upload(&app, "playa.txt", b"photo bytes", &[("mode", "photos")]).await;
    let other = upload(&app, "otro.txt", b"other", &[]).await;
    let album = app
        .post_json("/api/photos/albums", json!({"title": "Vacaciones"}))
        .await
        .expect(200);
    let album_url = format!("/api/photos/albums/{}", id(&album));
    app.post_json(&format!("{album_url}/items"), json!({"asset_id": id(&photo)}))
        .await
        .expect(200);

    let renamed = app
        .patch_json(&album_url, json!({"title": "Playa 2026"}))
        .await
        .expect(200);
    assert_eq!(renamed["title"], "Playa 2026");
    assert_eq!(renamed["cover_asset_id"], Value::Null);

    let cover = app
        .patch_json(&album_url, json!({"cover_asset_id": id(&photo)}))
        .await
        .expect(200);
    assert_eq!(cover["cover_asset_id"], json!(id(&photo)));
    assert_eq!(cover["title"], "Playa 2026");
    assert_eq!(
        app.get(&album_url).await.expect(200)["cover_asset_id"],
        json!(id(&photo))
    );
    let not_member = app.patch_json(&album_url, json!({"cover_asset_id": id(&other)})).await;
    not_member.expect_error(400, "validation_failed");
    assert_eq!(app.patch_json(&album_url, json!({})).await.code(), 400);
    assert_eq!(app.patch_json(&album_url, json!({"title": "  "})).await.code(), 400);
    let cleared = app
        .patch_json(&album_url, json!({"cover_asset_id": null}))
        .await
        .expect(200);
    assert_eq!(cleared["cover_asset_id"], Value::Null);

    let deleted = app.delete(&album_url).await.expect(200);
    assert!(deleted["deleted_at"].is_string());
    assert_eq!(app.get(&album_url).await.code(), 404);
    let albums = common::items(&app.get("/api/photos/albums").await.expect(200));
    assert!(albums.iter().all(|item| item["id"] != album["id"]));
    assert_eq!(app.get(&format!("/api/assets/{}", id(&photo))).await.code(), 200);
    assert_eq!(app.delete("/api/photos/albums/album_missing").await.code(), 404);
    assert_eq!(
        app.patch_json("/api/photos/albums/album_missing", json!({"title": "x"}))
            .await
            .code(),
        404
    );
}

// Photo timeline API --------------------------------------------------------------------------------------------------

struct Seed {
    id: &'static str,
    taken_local: String,
    offset_min: i64,
    kind: AssetKind,
    subtype: Option<MediaSubtype>,
    favorite: bool,
    source: CaptureSource,
    motion_bytes: Option<i64>,
}

fn seed(id: &'static str, taken_local: &str) -> Seed {
    Seed {
        id,
        taken_local: taken_local.to_string(),
        offset_min: -300,
        kind: AssetKind::Image,
        subtype: Some(MediaSubtype::Photo),
        favorite: false,
        source: CaptureSource::ExifOffset,
        motion_bytes: None,
    }
}

fn asset(seed: &Seed) -> Asset {
    let local = NaiveDateTime::parse_from_str(&seed.taken_local, "%Y-%m-%dT%H:%M:%S").unwrap();
    let mime = if seed.kind == AssetKind::Video {
        "video/mp4"
    } else {
        "image/jpeg"
    };
    // Any distinct 64-hex value serves.
    let sha256 = format!("{:0<64}", hex::encode(seed.id));
    let mut metadata = AssetMetadata::unchecked(format!("{}.jpg", seed.id), mime, 100, sha256);
    metadata.taken_at = Some(Utc.from_utc_datetime(&(local - Duration::minutes(seed.offset_min))));
    metadata.taken_offset_min = Some(seed.offset_min);
    metadata.taken_local = Some(local.format("%Y-%m-%dT%H:%M:%S%.6f").to_string());
    metadata.taken_source = Some(seed.source);
    metadata.width = Some(4000);
    metadata.height = Some(3000);
    metadata.media_subtype = seed.subtype;
    metadata.motion_video_bytes = seed.motion_bytes;
    Asset::new(
        seed.id,
        seed.kind,
        AssetMode::Photos,
        None,
        format!("{}.jpg", seed.id),
        metadata.checked().unwrap(),
        ProcessingState::Indexed,
        seed.favorite,
        now(),
        now(),
    )
    .unwrap()
}

async fn add_assets(data_dir: &Path, seeds: &[Seed]) {
    let repository = SQLiteAssetRepository::new(common::catalog(data_dir));
    for seed in seeds {
        repository.add(&asset(seed)).await.unwrap();
    }
}

/// The gallery fixture: five photos, an album, a device and an asset source; returns the app and its data dir.
async fn gallery(root: &Path) -> (App, std::path::PathBuf) {
    let settings = migrated_local_settings(&root.join("data"));
    let data_dir = root.join("data");
    let seeds = vec![
        // 23:30 in Bogotá is already the next day in UTC: grouped by the local day.
        Seed {
            favorite: true,
            ..seed("asset_a", "2026-03-10T23:30:00")
        },
        Seed {
            kind: AssetKind::Video,
            subtype: Some(MediaSubtype::Video),
            ..seed("asset_b", "2026-03-10T08:00:00")
        },
        Seed {
            subtype: Some(MediaSubtype::Screenshot),
            source: CaptureSource::Filename,
            ..seed("asset_c", "2026-03-02T09:00:00")
        },
        Seed {
            subtype: Some(MediaSubtype::MotionPhoto),
            motion_bytes: Some(10),
            ..seed("asset_d", "2026-02-14T19:00:00")
        },
        Seed {
            favorite: true,
            ..seed("asset_e", "2025-12-31T23:59:59")
        },
    ];
    add_assets(&data_dir, &seeds).await;
    let at = format_datetime(&now());
    exec_sql(
        &data_dir,
        &format!(
            "INSERT INTO albums (id, title, created_at, updated_at) VALUES ('album_1', 'Viaje', '{at}', '{at}');
             INSERT INTO devices (id, name, platform, public_key, added_at)
                 VALUES ('dev_pixel', 'Pixel de Ana', 'android', 'k', '{at}');
             INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_1', 'asset_b', '{at}');
             INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_1', 'asset_e', '{at}');
             INSERT INTO asset_sources (asset_id, device_id, kind, label, added_at)
                 VALUES ('asset_c', 'dev_pixel', 'phone_folder', 'Cámara', '{at}');"
        ),
    );
    (App::new(settings), data_dir)
}

fn ids(page: &Value) -> Vec<String> {
    page["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["assets"].as_array().unwrap().iter().map(id))
        .collect()
}

async fn timeline(app: &App, params: &[(&str, &str)]) -> Value {
    app.call("GET", "/api/photos/timeline")
        .query(params)
        .send()
        .await
        .expect(200)
}

#[tokio::test]
async fn timeline_orders_by_local_time_groups_by_local_day_and_pages_by_keyset() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let body = timeline(&app, &[]).await;
    assert_eq!(ids(&body), ["asset_a", "asset_b", "asset_c", "asset_d", "asset_e"]);
    let dates: Vec<&str> = body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["date"].as_str().unwrap())
        .collect();
    assert_eq!(dates, ["2026-03-10", "2026-03-02", "2026-02-14", "2025-12-31"]);
    let first = &body["groups"][0]["assets"][0];
    assert_eq!(first["taken_local"], "2026-03-10T23:30:00.000000");
    assert_eq!(first["taken_offset_min"], -300);
    assert_eq!(first["width"], 4000);
    assert_eq!(first["height"], 3000);
    assert_eq!(first["placement"], "auto");
    assert_eq!(body["groups"][1]["assets"][0]["date_estimated"], true);

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("limit", "2".to_string())];
        if let Some(cursor) = &cursor {
            params.push(("cursor", cursor.clone()));
        }
        let params: Vec<(&str, &str)> = params.iter().map(|(key, value)| (*key, value.as_str())).collect();
        let page = timeline(&app, &params).await;
        seen.extend(ids(&page));
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => break,
        }
    }
    assert_eq!(seen, ids(&body));

    let legacy = app
        .call("GET", "/api/photos/timeline")
        .query(&[("cursor", "2")])
        .send()
        .await;
    legacy.expect_error(400, "validation_failed");
}

#[tokio::test]
async fn timeline_filters_share_the_cursor_and_the_index() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let cases: [(&str, &[&str]); 7] = [
        ("all", &["asset_a", "asset_b", "asset_c", "asset_d", "asset_e"]),
        ("favorites", &["asset_a", "asset_e"]),
        ("videos", &["asset_b"]),
        ("screenshots", &["asset_c"]),
        ("motion", &["asset_d"]),
        ("album:album_1", &["asset_b", "asset_e"]),
        ("device:dev_pixel", &["asset_c"]),
    ];
    for (filter, expected) in cases {
        assert_eq!(ids(&timeline(&app, &[("filter", filter)]).await), expected, "{filter}");
        let index = app
            .call("GET", "/api/photos/timeline/index")
            .query(&[("filter", filter)])
            .send()
            .await
            .expect(200);
        let total: i64 = index["months"]
            .as_array()
            .unwrap()
            .iter()
            .map(|month| month["count"].as_i64().unwrap())
            .sum();
        assert_eq!(total, expected.len() as i64, "{filter}");
    }
}

#[tokio::test]
async fn invalid_filters_are_rejected() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    for value in ["bogus", "album", "favorites:x", "album:"] {
        let response = app
            .call("GET", "/api/photos/timeline")
            .query(&[("filter", value)])
            .send()
            .await;
        assert_eq!(response.code(), 400, "{value}");
    }
    let index = app
        .call("GET", "/api/photos/timeline/index")
        .query(&[("filter", "nope")])
        .send()
        .await;
    assert_eq!(index.code(), 400);
}

#[tokio::test]
async fn month_index_uses_local_months_and_cursors_jump_to_the_month() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let months = app.get("/api/photos/timeline/index").await.expect(200)["months"].clone();
    let pairs: Vec<(String, i64)> = months
        .as_array()
        .unwrap()
        .iter()
        .map(|month| {
            (
                month["month"].as_str().unwrap().to_string(),
                month["count"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [
            ("2026-03".to_string(), 3),
            ("2026-02".to_string(), 1),
            ("2025-12".to_string(), 1)
        ]
    );
    let february = timeline(&app, &[("cursor", months[1]["first_cursor"].as_str().unwrap())]).await;
    assert_eq!(ids(&february), ["asset_d", "asset_e"]);
}

#[tokio::test]
async fn selection_by_prefix_bounds_and_bulk_actions() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let select = |body: Value| app.post_json("/api/photos/selection", body);
    let march = select(json!({"from_local": "2026-03", "to_local": "2026-02"}))
        .await
        .expect(200);
    assert_eq!(march["count"], 3);
    let day = select(json!({"from_local": "2026-03-10", "to_local": "2026-03-09"}))
        .await
        .expect(200);
    assert_eq!(day["count"], 2);
    let everything = select(json!({"filter": "favorites"})).await.expect(200);
    assert_eq!(everything["count"], 2);
    let explicit = select(json!({"asset_ids": ["asset_c"]})).await.expect(200);
    assert_eq!(explicit["count"], 1);
    assert_eq!(select(json!({"from_local": "marzo"})).await.code(), 400);

    let favorited = app
        .post_json(
            "/api/photos/bulk",
            json!({"selection_id": march["selection_id"], "action": "favorite"}),
        )
        .await
        .expect(200);
    assert_eq!(favorited, json!({"count": 3}));
    assert_eq!(
        ids(&timeline(&app, &[("filter", "favorites")]).await),
        ["asset_a", "asset_b", "asset_c", "asset_e"]
    );
    let album = app
        .post_json(
            "/api/photos/bulk",
            json!({"asset_ids": ["asset_a", "asset_missing"], "action": "add_to_album", "album_id": "album_1"}),
        )
        .await
        .expect(200);
    assert_eq!(album, json!({"count": 1}));
    let members = app.get("/api/photos/albums/album_1").await.expect(200)["asset_ids"].clone();
    assert!(members.as_array().unwrap().contains(&json!("asset_a")));

    let trashed = app
        .post_json(
            "/api/photos/bulk",
            json!({"selection_id": explicit["selection_id"], "action": "trash"}),
        )
        .await
        .expect(200);
    assert_eq!(trashed, json!({"count": 1}));
    assert!(!ids(&timeline(&app, &[]).await).contains(&"asset_c".to_string()));

    let missing = app
        .post_json(
            "/api/photos/bulk",
            json!({"selection_id": "sel_gone", "action": "favorite"}),
        )
        .await;
    missing.expect_error(404, "selection_not_found");
    let unknown = app
        .post_json(
            "/api/photos/bulk",
            json!({"asset_ids": ["asset_a"], "action": "explode"}),
        )
        .await;
    assert_eq!(unknown.code(), 422);
}

#[tokio::test]
async fn bulk_date_shift_and_set_move_auto_photos_to_their_month() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let shifted = app
        .post_json(
            "/api/photos/bulk",
            json!({"asset_ids": ["asset_a"], "action": "shift_date", "delta_minutes": 60}),
        )
        .await
        .expect(200);
    assert_eq!(shifted, json!({"count": 1}));
    let moved = app.get("/api/assets/asset_a").await.expect(200);
    assert_eq!(moved["taken_local"], "2026-03-11T00:30:00.000000");
    assert_eq!(moved["taken_source"], "user");
    assert_eq!(
        moved["folder_id"],
        json!(photo_folder_ids("personal", NaiveDate::from_ymd_opt(2026, 3, 11).unwrap()).2)
    );

    let set = app
        .post_json(
            "/api/photos/bulk",
            json!({
                "asset_ids": ["asset_b", "asset_e"],
                "action": "set_date",
                "taken_local": "2020-01-05T10:00:00",
                "offset_min": 60,
            }),
        )
        .await
        .expect(200);
    assert_eq!(set, json!({"count": 2}));
    let all = ids(&timeline(&app, &[]).await);
    assert_eq!(all[all.len() - 2..], ["asset_e", "asset_b"]);
    let missing_delta = app
        .post_json(
            "/api/photos/bulk",
            json!({"asset_ids": ["asset_a"], "action": "shift_date"}),
        )
        .await;
    assert_eq!(missing_delta.code(), 400);
}

#[tokio::test]
async fn edit_date_and_rotate() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let body = app
        .patch_json(
            "/api/photos/asset_c/date",
            json!({"taken_local": "2024-07-01T18:45:00", "offset_min": -300}),
        )
        .await
        .expect(200);
    assert_eq!(body["taken_local"], "2024-07-01T18:45:00.000000");
    assert_eq!(body["taken_offset_min"], -300);
    assert_eq!(body["taken_source"], "user");
    assert_eq!(body["date_estimated"], false);
    assert!(body["taken_at"].as_str().unwrap().starts_with("2024-07-01T23:45:00"));
    let zoned = app
        .patch_json(
            "/api/photos/asset_c/date",
            json!({"taken_local": "2024-07-01T18:45:00+02:00"}),
        )
        .await;
    assert_eq!(zoned.code(), 400);
    let missing = app
        .patch_json(
            "/api/photos/asset_missing/date",
            json!({"taken_local": "2024-07-01T18:45:00"}),
        )
        .await;
    assert_eq!(missing.code(), 404);

    let rotate = |degrees: i64| app.post_json("/api/photos/asset_a/rotate", json!({"degrees": degrees}));
    assert_eq!(rotate(90).await.expect(200)["rotation"], 90);
    assert_eq!(rotate(180).await.expect(200)["rotation"], 270);
    assert_eq!(rotate(-90).await.expect(200)["rotation"], 180);
    assert_eq!(rotate(45).await.code(), 422);
}

#[tokio::test]
async fn memories_are_past_years_same_local_day_at_least_three_items() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let settings = migrated_local_settings(&dir.path().join("data"));
    let ids_for = |prefix: &'static str, count: usize, stamp: &dyn Fn(usize) -> String| -> Vec<Seed> {
        (0..count)
            .map(|n| seed(Box::leak(format!("{prefix}_{n}").into_boxed_str()), &stamp(n)))
            .collect()
    };
    let mut seeds = Vec::new();
    seeds.extend(ids_for("asset_2023", 3, &|n| format!("2023-11-29T1{n}:00:00")));
    seeds.extend(ids_for("asset_2022", 2, &|n| format!("2022-11-29T1{n}:00:00")));
    seeds.extend(ids_for("asset_2020", 4, &|n| format!("2020-11-29T0{n}:00:00")));
    seeds.extend(ids_for("asset_2026", 3, &|n| format!("2026-11-29T0{n}:00:00")));
    seeds.extend(ids_for("asset_2010", 3, &|n| format!("2010-11-29T0{n}:00:00"))); // older than 10 years
    seeds.extend(ids_for("asset_near", 3, &|n| format!("2023-11-28T0{n}:00:00")));
    add_assets(&dir.path().join("data"), &seeds).await;
    let app = App::new(settings);
    let items = common::items(
        &app.call("GET", "/api/photos/memories")
            .query(&[("today", "2026-11-29")])
            .send()
            .await
            .expect(200),
    );
    let summary: Vec<(i64, String, i64)> = items
        .iter()
        .map(|item| {
            (
                item["years_ago"].as_i64().unwrap(),
                item["day"].as_str().unwrap().to_string(),
                item["count"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [(3, "2023-11-29".to_string(), 3), (6, "2020-11-29".to_string(), 4)]
    );
    assert_eq!(items[0]["cover_asset_id"], "asset_2023_2");
    let page = timeline(
        &app,
        &[("cursor", items[0]["cursor"].as_str().unwrap()), ("limit", "1")],
    )
    .await;
    assert_eq!(ids(&page), ["asset_2023_2"]);
    assert_eq!(app.get("/api/photos/memories").await.code(), 422);
}

#[tokio::test]
async fn photo_detail_lists_sources_and_the_previous_version() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, data_dir) = gallery(dir.path()).await;
    let at = format_datetime(&now());
    exec_sql(
        &data_dir,
        &format!("UPDATE assets SET replaced_by = 'asset_c', deleted_at = '{at}' WHERE id = 'asset_e';"),
    );
    let body = app.get("/api/photos/asset_c").await.expect(200);
    assert_eq!(
        body["sources"],
        json!([{
            "device_id": "dev_pixel",
            "device_name": "Pixel de Ana",
            "kind": "phone_folder",
            "label": "Cámara",
            "added_at": "2026-11-29T12:00:00+00:00",
        }])
    );
    assert_eq!(body["previous_version_id"], "asset_e");
    assert_eq!(app.get("/api/assets/asset_c").await.expect(200)["sources"], json!([]));
}

#[tokio::test]
async fn motion_video_streams_the_trailing_bytes_with_ranges() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let app = App::new(migrated_local_settings(&data_dir));
    let payload = b"JPEGDATA\x00\x00\x00\x18ftypmp42VIDEO-BYTES";
    let uploaded = upload(&app, "motion.txt", payload, &[("mode", "photos")]).await;
    let motion_url = format!("/api/assets/{}/motion", id(&uploaded));
    assert_eq!(app.get(&motion_url).await.code(), 404);

    let video = &payload[8..];
    exec_sql(
        &data_dir,
        &format!(
            "UPDATE assets SET media_subtype = 'motion_photo', motion_video_bytes = {} WHERE id = '{}';",
            video.len(),
            id(&uploaded)
        ),
    );
    let whole = app.get(&motion_url).await;
    assert_eq!(whole.code(), 200);
    assert_eq!(&whole.body[..], video);
    assert_eq!(whole.header("content-type").as_deref(), Some("video/mp4"));
    assert_eq!(whole.header("accept-ranges").as_deref(), Some("bytes"));
    let part = app.call("GET", &motion_url).header("range", "bytes=4-7").send().await;
    assert_eq!(part.code(), 206);
    assert_eq!(&part.body[..], &video[4..8]);
    assert_eq!(part.header("content-range"), Some(format!("bytes 4-7/{}", video.len())));
    let past = app.call("GET", &motion_url).header("range", "bytes=999-").send().await;
    assert_eq!(past.code(), 416);
    assert_eq!(
        app.get(&format!("/api/assets/{}", id(&uploaded))).await.expect(200)["motion"],
        true
    );
}

#[tokio::test]
async fn upload_rejects_bad_source_fields() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(&dir.path().join("data")));
    let send = |fields: Vec<Part>| {
        let mut parts = vec![Part::file("file", "a.txt", "text/plain", b"abc")];
        parts.extend(fields);
        app.call("POST", "/api/assets/upload").multipart(&parts).send()
    };
    assert_eq!(send(vec![Part::text("source_kind", "telegram")]).await.code(), 400);
    assert_eq!(send(vec![Part::text("file_mtime_ms", "ayer")]).await.code(), 400);
    let ok = send(vec![
        Part::text("source_kind", "share"),
        Part::text("file_mtime_ms", "1700000000000"),
    ])
    .await;
    assert_eq!(ok.code(), 200);
}

#[tokio::test]
async fn search_filters_by_device() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = gallery(dir.path()).await;
    let body = app
        .call("GET", "/api/search")
        .query(&[("q", "asset"), ("device_id", "dev_pixel")])
        .send()
        .await
        .expect(200);
    let items = common::items(&body);
    let found: Vec<&str> = items.iter().map(|item| item["asset_id"].as_str().unwrap()).collect();
    assert_eq!(found, ["asset_c"]);
    assert_eq!(body["devices"], json!([{"id": "dev_pixel", "name": "Pixel de Ana"}]));
}

// Guided cleanup ------------------------------------------------------------------------------------------------------

async fn cleanup(app: &App, kind: &str) -> Value {
    app.call("GET", "/api/photos/cleanup")
        .query(&[("kind", kind)])
        .send()
        .await
        .expect(200)
}

fn group_ids(group: &Value) -> Vec<String> {
    group["assets"].as_array().unwrap().iter().map(id).collect()
}

#[tokio::test]
async fn cleanup_reviews_similar_photos_old_screenshots_and_large_videos() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let app = App::new(migrated_local_settings(&data_dir));
    let recent = (Utc::now() - Duration::days(2)).format("%Y-%m-%dT%H:%M:%S").to_string();
    let video = |id: &'static str| Seed {
        kind: AssetKind::Video,
        subtype: Some(MediaSubtype::Video),
        ..seed(id, "2026-01-05T10:00:00")
    };
    let screenshot = |id: &'static str, taken: &str| Seed {
        subtype: Some(MediaSubtype::Screenshot),
        ..seed(id, taken)
    };
    add_assets(
        &data_dir,
        &[
            seed("burst_1", "2026-04-01T10:00:00"),
            seed("burst_2", "2026-04-01T10:00:01"),
            Seed {
                favorite: true,
                ..seed("burst_fav", "2026-04-01T10:00:02")
            },
            seed("lonely", "2026-04-02T10:00:00"),
            seed("no_thumbnail", "2026-04-03T10:00:00"),
            screenshot("shot_old", "2025-06-01T09:00:00"),
            screenshot("shot_recent", &recent),
            video("video_small"),
            video("video_big"),
        ],
    )
    .await;
    let at = format_datetime(&now());
    exec_sql(
        &data_dir,
        &format!(
            "UPDATE assets SET size_bytes = 5000, width = 8000, height = 6000 WHERE id = 'burst_2';
             UPDATE assets SET size_bytes = 900000000 WHERE id = 'video_big';
             INSERT INTO asset_dhashes (asset_id, dhash, computed_at) VALUES
                 ('burst_1', 1023, '{at}'), ('burst_2', 1022, '{at}'), ('burst_fav', 1021, '{at}'),
                 ('lonely', -1, '{at}');"
        ),
    );

    let similar = cleanup(&app, "similar").await;
    assert_eq!(similar["kind"], "similar");
    // `no_thumbnail` has no thumbnail yet: it stays pending (asked about again later), never marked unreadable.
    assert_eq!(similar["pending"], 1);
    let groups = similar["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(group_ids(&groups[0]), vec!["burst_1", "burst_2", "burst_fav"]);
    assert_eq!(groups[0]["keep_asset_id"], "burst_fav");
    assert_eq!(groups[0]["selected_asset_ids"], json!(["burst_1", "burst_2"]));
    assert_eq!(groups[0]["selected_bytes"], 5100);
    assert_eq!(similar["selected_bytes"], 5100);

    let screenshots = cleanup(&app, "screenshots").await;
    let groups = screenshots["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["key"], "2025-06");
    assert_eq!(group_ids(&groups[0]), vec!["shot_old"]);
    assert_eq!(groups[0]["selected_asset_ids"], json!(["shot_old"]));

    let videos = cleanup(&app, "large_videos").await;
    assert_eq!(group_ids(&videos["groups"][0]), vec!["video_big", "video_small"]);
    assert_eq!(videos["groups"][0]["selected_asset_ids"], json!([]));
    assert_eq!(videos["selected_bytes"], 0);

    let unknown = app
        .call("GET", "/api/photos/cleanup")
        .query(&[("kind", "duplicates")])
        .send()
        .await
        .expect(422);
    assert_eq!(unknown["detail"][0]["type"], "literal_error");
    assert_eq!(unknown["detail"][0]["loc"], json!(["query", "kind"]));
    let missing = app.get("/api/photos/cleanup").await;
    assert_eq!(missing.code(), 422);

    // The suggestion goes to the (recoverable) trash through the ordinary bulk action.
    let trashed = app
        .post_json(
            "/api/photos/bulk",
            json!({"action": "trash", "asset_ids": ["burst_1", "burst_2"]}),
        )
        .await
        .expect(200);
    assert_eq!(trashed["count"], 2);
    assert_eq!(cleanup(&app, "similar").await["groups"], json!([]));
    assert_eq!(
        app.call("GET", "/api/photos/cleanup")
            .query(&[("kind", "large_videos"), ("limit", "1")])
            .send()
            .await
            .expect(200)["groups"][0]["assets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

// Photo editor ------------------------------------------------------------------------------------------------------

const BLUE_JPEG: &[u8] = include_bytes!("fixtures/blue-4x4.jpg");
const WHITE_PNG: &[u8] = include_bytes!("fixtures/white-16x16.png");

#[tokio::test]
async fn an_edited_copy_lands_next_to_its_original_and_leaves_it_untouched() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(&dir.path().join("data")));
    let taken = Utc
        .with_ymd_and_hms(2019, 7, 14, 18, 5, 0)
        .unwrap()
        .timestamp_millis()
        .to_string();
    let original = app
        .call("POST", "/api/assets/upload")
        .multipart(&[
            Part::file("file", "playa.jpg", "image/jpeg", BLUE_JPEG),
            Part::text("mode", "photos"),
            Part::text("file_mtime_ms", &taken),
        ])
        .send()
        .await
        .expect(200);
    let url = format!("/api/photos/{}/edited-copy", id(&original));

    let copy = app
        .call("POST", &url)
        .multipart(&[Part::file("file", "playa (editada).png", "image/png", WHITE_PNG)])
        .send()
        .await
        .expect(200);

    assert_ne!(id(&copy), id(&original));
    assert_eq!(copy["filename"], "playa (editada).png");
    assert_eq!(copy["taken_local"], original["taken_local"]);
    assert_eq!(copy["taken_source"], original["taken_source"]);
    assert_eq!(copy["folder_id"], original["folder_id"]);
    assert_eq!(copy["favorite"], false);
    let unchanged = app.get(&format!("/api/photos/{}", id(&original))).await.expect(200);
    assert_eq!(unchanged["sha256"], original["sha256"]);
    assert_eq!(unchanged["deleted_at"], Value::Null);

    let text = app
        .call("POST", &url)
        .multipart(&[Part::file("file", "notas.png", "image/png", b"not an image")])
        .send()
        .await;
    assert_eq!(text.code(), 400);
    let missing = app
        .call("POST", "/api/photos/asset_missing/edited-copy")
        .multipart(&[Part::file("file", "x.png", "image/png", WHITE_PNG)])
        .send()
        .await;
    assert_eq!(missing.code(), 404);
}
