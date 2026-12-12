//! Drive listing, Drive quick access and
//! drive paths APIs. The pin tests of the quick access are covered by
//! `routes_drive::tests::pin_appends_moves_unpins_and_shows_in_folder_responses` and
//! `trashed_folders_cannot_be_pinned_and_leave_quick_access_keeping_their_position`.

mod common;

use serde_json::{Value, json};

use common::{App, Part, Resp, migrated_local_settings, serial};

const REMOTE_STATES: [&str; 4] = ["remote", "uploading", "failed", "local_only"];
const EXIF_JPEG: &[u8] = include_bytes!("fixtures/exif-pixel8.jpg");
const BLUE_JPEG: &[u8] = include_bytes!("fixtures/blue-4x4.jpg");

fn app(root: &std::path::Path) -> App {
    App::new(migrated_local_settings(&root.join("data")))
}

async fn folder(app: &App, name: &str, parent_id: Option<&str>) -> Value {
    app.post_json("/api/drive/folders", json!({"name": name, "parent_id": parent_id}))
        .await
        .expect(200)
}

/// Upload with extra form fields (`folder_id`, `mode`).
async fn upload(app: &App, name: &str, content: &[u8], mime: &str, fields: &[(&str, &str)]) -> Value {
    let mut parts = vec![Part::file("file", name, mime, content)];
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

fn names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect()
}

async fn get(app: &App, path: &str, params: &[(&str, &str)]) -> Resp {
    app.call("GET", path).query(params).send().await
}

/// Asserts the error status and code (with a request id) and returns the error object.
fn error(response: &Resp, status: u16, code: &str) -> Value {
    let body = response.expect_error(status, code);
    assert!(body["error"]["request_id"].as_str().is_some_and(|id| !id.is_empty()));
    body["error"].clone()
}

// Drive listing API ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn drive_items_sort_order_and_folder_item_count() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    folder(&app, "alfa", None).await;
    folder(&app, "inner", Some(&id(&docs))).await;
    upload(&app, "in.txt", b"x", "text/plain", &[("folder_id", &id(&docs))]).await;
    upload(&app, "big.txt", &[b'y'; 50], "text/plain", &[]).await;
    upload(&app, "a.txt", b"z", "text/plain", &[]).await;

    let by_name = common::items(&get(&app, "/api/drive/items", &[("sort", "name")]).await.expect(200));
    assert_eq!(names(&by_name), ["alfa", "Docs", "a.txt", "big.txt"]);
    for item in &by_name {
        match item["type"].as_str().unwrap() {
            "folder" => {
                let expected = if item["name"] == "alfa" { 0 } else { 2 };
                assert_eq!(item["item_count"], expected, "{item}");
            }
            _ => assert_eq!(item["item_count"], Value::Null),
        }
    }

    let by_size = common::items(
        &get(&app, "/api/drive/items", &[("sort", "size"), ("order", "desc")])
            .await
            .expect(200),
    );
    assert_eq!(names(&by_size), ["Docs", "alfa", "big.txt", "a.txt"]);

    let paged = get(&app, "/api/drive/items", &[("sort", "name"), ("limit", "3")])
        .await
        .expect(200);
    let cursor = paged["next_cursor"].as_str().unwrap().to_string();
    let rest = get(
        &app,
        "/api/drive/items",
        &[("sort", "name"), ("limit", "3"), ("cursor", &cursor)],
    )
    .await
    .expect(200);
    let mut all = common::items(&paged);
    all.extend(common::items(&rest));
    assert_eq!(names(&all), ["alfa", "Docs", "a.txt", "big.txt"]);

    assert_eq!(get(&app, "/api/drive/items", &[("sort", "color")]).await.code(), 422);

    for item in by_name.iter().filter(|item| item["type"] == "asset") {
        assert_eq!(item["asset"]["locally_available"], true);
        assert_eq!(item["asset"]["offline_pinned"], false);
    }
}

#[tokio::test]
async fn asset_detail_carries_exif_summary_and_local_state() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let asset = upload(&app, "p.jpg", EXIF_JPEG, "image/jpeg", &[]).await;
    let body = app.get(&format!("/api/assets/{}", id(&asset))).await.expect(200);
    assert_eq!(body["exif"]["camera_make"], "Google");
    assert_eq!(body["exif"]["camera_model"], "Pixel 8");
    assert_eq!(body["exif"]["exposure_display"], "1/250");
    assert_eq!(body["exif"]["iso"], 100);
    assert_eq!(body["exif"]["latitude"], Value::Null);
    assert_eq!(body["locally_available"], true);
    assert_eq!(body["offline_pinned"], false);

    let plain = upload(&app, "n.txt", b"n", "text/plain", &[]).await;
    assert_eq!(plain["exif"], Value::Null);
}

// Drive quick access API ----------------------------------------------------------------------------------------------

#[tokio::test]
async fn quick_access_lists_live_drive_files_recent_and_starred_with_counts_and_states() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    folder(&app, "Sub", Some(&id(&docs))).await;
    app.call("PUT", &format!("/api/drive/folders/{}/pin", id(&docs)))
        .send()
        .await
        .expect(200);
    let old = upload(
        &app,
        "old.txt",
        b"old",
        "text/plain",
        &[("mode", "drive"), ("folder_id", &id(&docs))],
    )
    .await;
    let new = upload(&app, "new.txt", b"new", "text/plain", &[("mode", "drive")]).await;
    let gone = upload(&app, "gone.txt", b"gone", "text/plain", &[("mode", "drive")]).await;
    let photo = upload(&app, "photo.jpg", BLUE_JPEG, "image/jpeg", &[("mode", "photos")]).await;
    app.post_json(
        &format!("/api/photos/{}/favorite", id(&photo)),
        json!({"favorite": true}),
    )
    .await
    .expect(200);
    app.delete(&format!("/api/assets/{}", id(&gone))).await.expect(200);
    let starred = app
        .post_json(&format!("/api/photos/{}/favorite", id(&old)), json!({"favorite": true}))
        .await
        .expect(200);
    assert_eq!(starred["favorite"], true); // any kind, documents too

    let body = app.get("/api/drive/quick-access").await.expect(200);
    let pinned: Vec<(String, Value)> = body["pinned"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (id(&item["folder"]), item["item_count"].clone()))
        .collect();
    assert_eq!(pinned, vec![(id(&docs), json!(2))]);
    let ids = |list: &Value| list.as_array().unwrap().iter().map(id).collect::<Vec<_>>();
    // Starring updates `updated_at`, so the starred file is the most recent one.
    assert_eq!(ids(&body["recent"]), [id(&old), id(&new)]);
    assert_eq!(ids(&body["starred"]), [id(&old)]);
    for asset in body["recent"]
        .as_array()
        .unwrap()
        .iter()
        .chain(body["starred"].as_array().unwrap())
    {
        assert_eq!(asset["mode"], "drive");
        assert_eq!(asset["locally_available"], true);
        assert_eq!(asset["offline_pinned"], false);
        assert!(
            REMOTE_STATES.contains(&asset["remote_state"].as_str().unwrap()),
            "{asset}"
        );
    }

    let limited = get(
        &app,
        "/api/drive/quick-access",
        &[("recent_limit", "1"), ("starred_limit", "0")],
    )
    .await
    .expect(200);
    assert_eq!(ids(&limited["recent"]), [id(&old)]);
    assert_eq!(ids(&limited["starred"]), [id(&old)]); // clamped to at least 1
    let many = get(&app, "/api/drive/quick-access", &[("recent_limit", "500")])
        .await
        .expect(200);
    assert_eq!(many["recent"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn drive_items_assets_carry_their_remote_state() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    upload(&app, "a.txt", b"a", "text/plain", &[]).await;
    let files: Vec<Value> = common::items(&app.get("/api/drive/items").await.expect(200))
        .into_iter()
        .filter(|item| item["type"] == "asset")
        .map(|item| item["asset"].clone())
        .collect();
    assert!(!files.is_empty());
    for asset in files {
        assert!(
            REMOTE_STATES.contains(&asset["remote_state"].as_str().unwrap()),
            "{asset}"
        );
    }
}

// Drive paths API -----------------------------------------------------------------------------------------------------

async fn resolve(app: &App, path: &str) -> Resp {
    get(app, "/api/drive/resolve", &[("path", path)]).await
}

#[tokio::test]
async fn resolve_root_folder_asset_and_id() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    let year = folder(&app, "2026", Some(&id(&docs))).await;
    let asset = upload(&app, "nota.txt", b"hola", "text/plain", &[("folder_id", &id(&year))]).await;

    let root = resolve(&app, "/").await.expect(200);
    assert_eq!(
        root,
        json!({"kind": "root", "path": "/", "folder": null, "asset": null, "breadcrumbs": []})
    );
    assert_eq!(app.get("/api/drive/resolve").await.expect(200)["kind"], "root");

    let found = resolve(&app, "/Docs/2026/").await.expect(200);
    assert_eq!(found["kind"], "folder");
    assert_eq!(found["path"], "/Docs/2026");
    assert_eq!(found["folder"]["id"], year["id"]);
    assert_eq!(found["folder"]["parent_id"], docs["id"]);
    assert_eq!(
        found["breadcrumbs"],
        json!([{"id": docs["id"], "name": "Docs"}, {"id": year["id"], "name": "2026"}])
    );

    let file = resolve(&app, "Docs/2026/nota.txt").await.expect(200);
    assert_eq!(file["kind"], "asset");
    assert_eq!(file["folder"], Value::Null);
    assert_eq!(file["asset"]["id"], asset["id"]);
    assert_eq!(file["asset"]["thumbnail_url"], Value::Null);
    // Same AssetResponse builder.
    assert_eq!(
        file["asset"],
        app.get(&format!("/api/assets/{}", id(&asset))).await.expect(200)
    );

    let by_id = resolve(&app, &format!("id:{}", id(&asset))).await.expect(200);
    assert_eq!(by_id["path"], "/Docs/2026/nota.txt");
    assert_eq!(by_id["breadcrumbs"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn resolve_errors() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    let duplicate = folder(&app, "Docs", None).await;
    let ambiguous = error(&resolve(&app, "/Docs").await, 409, "path_ambiguous");
    assert_eq!(ambiguous["details"]["path"], "/Docs");
    let candidates = ambiguous["details"]["candidates"].as_array().unwrap();
    assert_eq!(
        candidates.iter().map(id).collect::<Vec<_>>(),
        [id(&docs), id(&duplicate)]
    );
    for candidate in candidates {
        assert_eq!(candidate["kind"], "folder");
        assert_eq!(candidate["path"], "/Docs");
        assert!(candidate["created_at"].as_str().is_some_and(|at| !at.is_empty()));
    }

    let missing = error(&resolve(&app, "/Nada/x").await, 404, "path_not_found");
    assert_eq!(missing["details"], json!({"path": "/Nada/x", "missing_from": 0}));
    error(&resolve(&app, "id:folder_missing").await, 404, "path_not_found");

    let dots = error(&resolve(&app, "/a/../b").await, 400, "validation_failed");
    assert_eq!(dots["details"], json!({"reason": "dot_segment"}));
    error(&resolve(&app, "/a//b").await, 400, "validation_failed");
}

#[tokio::test]
async fn trashed_items_are_ignored() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let old = folder(&app, "Docs", None).await;
    app.delete(&format!("/api/drive/folders/{}", id(&old)))
        .await
        .expect(200);
    let new = folder(&app, "Docs", None).await;
    assert_eq!(resolve(&app, "/Docs").await.expect(200)["folder"]["id"], new["id"]);
    let asset = upload(&app, "x.txt", b"x", "text/plain", &[]).await;
    app.delete(&format!("/api/assets/{}", id(&asset))).await.expect(200);
    error(&resolve(&app, "/x.txt").await, 404, "path_not_found");
}

#[tokio::test]
async fn ensure_creates_reuses_oldest_and_is_idempotent() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let body = app
        .post_json("/api/drive/folders/ensure", json!({"path": "/Fotos/2026/Enero"}))
        .await
        .expect(200);
    assert_eq!(body["path"], "/Fotos/2026/Enero");
    let created = body["created"].as_array().unwrap();
    assert_eq!(created.len(), 3);
    assert_eq!(body["folder"]["name"], "Enero");
    assert_eq!(body["folder"]["id"], created[2]);

    let again = app
        .post_json("/api/drive/folders/ensure", json!({"path": "Fotos/2026/Enero/"}))
        .await
        .expect(200);
    assert_eq!(again["created"], json!([]));
    assert_eq!(again["folder"]["id"], body["folder"]["id"]);

    let fotos_id = created[0].clone();
    folder(&app, "Fotos", None).await; // a newer duplicate never wins and never causes path_ambiguous
    let reused = app
        .post_json("/api/drive/folders/ensure", json!({"path": "/Fotos/2026/Febrero"}))
        .await
        .expect(200);
    assert_eq!(reused["created"].as_array().unwrap().len(), 1);
    let breadcrumbs = resolve(&app, &format!("id:{}", id(&reused["folder"])))
        .await
        .expect(200);
    assert_eq!(breadcrumbs["breadcrumbs"][0]["id"], fotos_id);

    let root = app
        .post_json("/api/drive/folders/ensure", json!({"path": "/"}))
        .await
        .expect(200);
    assert_eq!(root, json!({"folder": null, "path": "/", "created": []}));
    // Folders created by ensure appear in the regular Drive listing (same use case as the UI).
    let listing = common::items(&app.get("/api/drive/items").await.expect(200));
    assert_eq!(listing.iter().filter(|item| item["name"] == "Fotos").count(), 2);
    let invalid = app
        .post_json("/api/drive/folders/ensure", json!({"path": "/a/./b"}))
        .await;
    error(&invalid, 400, "validation_failed");
}

#[tokio::test]
async fn tree_depth_ordering_and_truncation() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "docs", None).await;
    folder(&app, "Archivo", None).await;
    let deep = folder(&app, "deep", Some(&id(&docs))).await;
    folder(&app, "deeper", Some(&id(&deep))).await;
    upload(&app, "b.txt", b"b", "text/plain", &[]).await;
    upload(&app, "A.txt", b"a", "text/plain", &[]).await;

    let tree = get(&app, "/api/drive/tree", &[("depth", "2")]).await.expect(200);
    assert_eq!(tree["truncated"], false);
    assert_eq!(tree["nodes"], 6);
    let root = &tree["root"];
    assert_eq!(root["kind"], "root");
    assert_eq!(root["id"], Value::Null);
    assert_eq!(root["path"], "/");
    let children = root["children"].as_array().unwrap();
    assert_eq!(names(children), ["Archivo", "docs", "A.txt", "b.txt"]);
    assert_eq!(children[0]["children"], json!([]));
    let deep_node = &children[1]["children"][0];
    assert_eq!(deep_node["path"], "/docs/deep");
    assert_eq!(deep_node["has_more"], true);
    assert!(deep_node.get("children").is_none());
    let asset_node = &children[2];
    assert_eq!(asset_node["kind"], "asset");
    assert_eq!(asset_node["size_bytes"], 1);
    assert_eq!(asset_node["mime_type"], "text/plain");
    assert!(asset_node["created_at"].as_str().is_some_and(|at| !at.is_empty()));
    assert!(asset_node.get("children").is_none());

    let sub = get(
        &app,
        "/api/drive/tree",
        &[("path", "/docs"), ("depth", "5"), ("include_assets", "false")],
    )
    .await
    .expect(200);
    assert_eq!(sub["root"]["kind"], "folder");
    assert_eq!(sub["root"]["children"][0]["children"][0]["name"], "deeper");

    let truncated = get(&app, "/api/drive/tree", &[("max_nodes", "3")]).await.expect(200);
    assert_eq!(truncated["truncated"], true);
    assert_eq!(truncated["nodes"], 3);
    assert_eq!(truncated["root"]["has_more"], true);

    error(
        &get(&app, "/api/drive/tree", &[("depth", "21")]).await,
        400,
        "validation_failed",
    );
    error(
        &get(&app, "/api/drive/tree", &[("max_nodes", "0")]).await,
        400,
        "validation_failed",
    );
    error(
        &get(&app, "/api/drive/tree", &[("path", "/nada")]).await,
        404,
        "path_not_found",
    );
}

#[tokio::test]
async fn paths_for_ids() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    let slash = folder(&app, "a/b", Some(&id(&docs))).await;
    let asset = upload(&app, "nota.txt", b"n", "text/plain", &[("folder_id", &id(&slash))]).await;
    let response = app
        .post_json(
            "/api/drive/paths",
            json!({"ids": [id(&asset), id(&docs), "missing_id"]}),
        )
        .await
        .expect(200);
    let mut paths = serde_json::Map::new();
    paths.insert(id(&asset), json!("/Docs/a\\/b/nota.txt"));
    paths.insert(id(&docs), json!("/Docs"));
    assert_eq!(response, json!({"paths": paths, "missing": ["missing_id"]}));
    let too_many = app.post_json("/api/drive/paths", json!({"ids": vec!["x"; 501]})).await;
    error(&too_many, 400, "validation_failed");
}

#[tokio::test]
async fn lookup_sha256() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let docs = folder(&app, "Docs", None).await;
    let asset = upload(
        &app,
        "doc.txt",
        b"contenido privado",
        "text/plain",
        &[("folder_id", &id(&docs))],
    )
    .await;
    // sha256(b"contenido privado")
    let digest = "6dd3f3cbf857b71a4d142fee5ee1b7cfa6da98d42ce96c98a407929b4cab76be";
    let absent = "0".repeat(64);
    let response = app
        .post_json("/api/assets/lookup", json!({"sha256": [digest, absent]}))
        .await
        .expect(200);
    let items = response["items"].as_object().unwrap();
    assert_eq!(items.keys().collect::<Vec<_>>(), [digest]);
    assert_eq!(items[digest]["asset"]["id"], asset["id"]);
    assert_eq!(items[digest]["path"], "/Docs/doc.txt");

    app.delete(&format!("/api/assets/{}", id(&asset))).await.expect(200);
    let after = app
        .post_json("/api/assets/lookup", json!({"sha256": [digest]}))
        .await
        .expect(200);
    assert_eq!(after, json!({"items": {}}));
    let upper = app
        .post_json("/api/assets/lookup", json!({"sha256": [digest.to_uppercase()]}))
        .await;
    error(&upper, 400, "validation_failed");
    let too_many = app
        .post_json("/api/assets/lookup", json!({"sha256": vec![absent; 501]}))
        .await;
    error(&too_many, 400, "validation_failed");
}

#[tokio::test]
async fn upload_plan_leaves_out_developer_folders_and_gitignored_files() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let response = app
        .post_json(
            "/api/drive/upload-plan",
            json!({
                "paths": [
                    "proyecto/.gitignore",
                    "proyecto/main.go",
                    "proyecto/debug.log",
                    "proyecto/.git/HEAD",
                    "proyecto/web/node_modules/react/index.js",
                    "proyecto/env/pyvenv.cfg",
                ],
                "gitignores": {"proyecto/.gitignore": "*.log\n"},
            }),
        )
        .await
        .expect(200);
    assert_eq!(
        response,
        json!({
            "kept": [0, 1],
            "skipped": [
                {"path": "proyecto/.git", "reason": "version_control", "files": 1},
                {"path": "proyecto/debug.log", "reason": "gitignore", "files": 1},
                {"path": "proyecto/env", "reason": "python_environment", "files": 1},
                {"path": "proyecto/web/node_modules", "reason": "dependencies", "files": 1},
            ],
        })
    );
    let empty = app.post_json("/api/drive/upload-plan", json!({})).await.expect(200);
    assert_eq!(empty, json!({"kept": [], "skipped": []}));
}

// Local file upload (desktop drops the web view can't read) --------------------------------------------------------

#[tokio::test]
async fn upload_local_reads_a_file_in_place_into_the_chosen_folder() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let semester = folder(&app, "Semestre 4", None).await;
    let source_dir = dir.path().join("OneDrive").join("Gestión de Proyectos");
    std::fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("Trabajo EVM.pdf");
    std::fs::write(&source, b"%PDF-1.4 trabajo").unwrap();

    let response = app
        .post_json(
            "/api/assets/upload-local",
            json!({"path": source.to_string_lossy(), "folder_id": id(&semester)}),
        )
        .await;
    let asset = response.expect(200);

    assert_eq!(asset["filename"], "Trabajo EVM.pdf");
    assert_eq!(asset["folder_id"], id(&semester).as_str());
    assert_eq!(asset["size_bytes"], 16);
    assert_eq!(response.header("x-bento-duplicate").as_deref(), Some("false"));
    // The person's file is copied, never moved.
    assert_eq!(std::fs::read(&source).unwrap(), b"%PDF-1.4 trabajo");
}

#[tokio::test]
async fn upload_local_refuses_relative_paths_folders_missing_files_and_bento_data() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let inside = app.data_dir().join("secret.txt");
    std::fs::write(&inside, b"x").unwrap();

    for path in [
        "relative/file.txt".to_string(),
        dir.path().to_string_lossy().into_owned(),
        dir.path().join("missing.txt").to_string_lossy().into_owned(),
        inside.to_string_lossy().into_owned(),
    ] {
        let response = app.post_json("/api/assets/upload-local", json!({"path": path})).await;
        assert_ne!(response.code(), 200, "{path}");
        assert_eq!(response.error_code(), "validation_failed", "{path}");
    }
}
