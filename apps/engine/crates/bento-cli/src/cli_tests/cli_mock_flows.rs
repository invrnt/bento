//! Client-level flows against the canned-answer `FakeApi`.
//!
//! Already ported next to their command modules (not repeated here): `status_exits_6_when_setup_is_required`,
//! `status_ready`, the four login tests (`commands/account.rs`), `requests_carry_token_and_client_header_and_verbose_
//! redacts` (`commands/agent.rs`), `unreachable_api_is_exit_5` (`commands/drive.rs`), `devices_remove_with_yes_prints_
//! the_new_recovery_code` (`commands/devices.rs`) and `backup_add_is_idempotent` (`commands/backup.rs`).

use std::path::Path;
use std::sync::{Arc, Mutex};

use bento_domain::file_io::sha256_file;
use serde_json::{Value, json};

use crate::commands::test_support::{FakeApi, Recorded, Responder, error_response};

fn folder(id: &str) -> Value {
    json!({
        "id": id, "name": "Fotos", "parent_id": null,
        "created_at": "2024-01-01T00:00:00+00:00", "updated_at": "2024-01-01T00:00:00+00:00"
    })
}

fn asset(id: &str, name: &str, duplicate: bool, folder_id: Option<&str>) -> Value {
    json!({
        "id": id, "kind": "document", "mode": "x", "folder_id": folder_id, "filename": name,
        "mime_type": "text/plain", "size_bytes": 1, "sha256": "0".repeat(64), "favorite": false,
        "processing_state": "indexed", "created_at": "2024-01-01T00:00:00+00:00",
        "updated_at": "2024-01-01T00:00:00+00:00", "duplicate": duplicate
    })
}

fn one(value: Value) -> Vec<Responder> {
    vec![value.into()]
}

/// `(folder_id, filename)` of a multipart upload body.
fn multipart_fields(request: &Recorded) -> (String, String) {
    let text = String::from_utf8_lossy(&request.body).into_owned();
    let name = text
        .split("filename=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let folder = text
        .split("name=\"folder_id\"")
        .nth(1)
        .map(|rest| {
            rest.split("\r\n\r\n")
                .nth(1)
                .unwrap()
                .split("\r\n")
                .next()
                .unwrap()
                .to_string()
        })
        .unwrap_or_default();
    (folder, name)
}

fn status_of<'a>(summary: &'a Value, status: &str) -> Vec<&'a Value> {
    summary["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["status"] == status)
        .collect()
}

// Upload planning ------------------------------------------------------------------------------------------------

fn local_tree(root: &Path) -> std::path::PathBuf {
    let day = root.join("Viaje").join("Dia1");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("existing.txt"), "already in bento").unwrap();
    std::fs::write(day.join("new.txt"), "new content").unwrap();
    std::fs::write(root.join("Viaje").join("top.txt"), "top").unwrap();
    root.join("Viaje")
}

#[tokio::test]
async fn upload_skips_known_content_and_ensures_each_folder_once_parents_first() {
    let dir = tempfile::tempdir().unwrap();
    let viaje = local_tree(dir.path());
    let known = sha256_file(&viaje.join("Dia1").join("existing.txt")).unwrap();
    let api = FakeApi::start().await;
    let lookup_known = known.clone();
    api.on(
        "POST",
        "/assets/lookup",
        vec![FakeApi::func(move |request| {
            let asked = request.json()["sha256"].as_array().cloned().unwrap_or_default();
            if asked.contains(&json!(lookup_known)) {
                json!({"items": {lookup_known.clone(): {
                    "asset": asset("asset_old", "existing.txt", false, Some("folder_1")),
                    "path": "/Archivo/existing.txt"
                }}})
                .into()
            } else {
                json!({"items": {}}).into()
            }
        })],
    );
    let ensured: Arc<Mutex<Vec<String>>> = Arc::default();
    let ensured_log = ensured.clone();
    api.on(
        "POST",
        "/drive/folders/ensure",
        vec![FakeApi::func(move |request| {
            let path = request.json()["path"].as_str().unwrap().to_string();
            ensured_log.lock().unwrap().push(path.clone());
            json!({"folder": folder(&format!("folder_{}", path.replace('/', "_"))), "path": path, "created": []}).into()
        })],
    );
    let uploads: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let uploads_log = uploads.clone();
    api.on(
        "POST",
        "/assets/upload",
        vec![FakeApi::func(move |request| {
            let (folder_id, name) = multipart_fields(request);
            uploads_log.lock().unwrap().push((folder_id, name.clone()));
            asset(&format!("asset_{name}"), &name, false, Some("folder_1")).into()
        })],
    );
    let viaje = viaje.to_string_lossy().into_owned();
    let result = api
        .cli(&["upload", &viaje, "--to", "/Fotos", "--json", "--jobs", "1"], "")
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let summary = result.json();
    assert_eq!(
        (
            summary["uploaded"].clone(),
            summary["duplicates"].clone(),
            summary["failed"].clone()
        ),
        (json!(2), json!(1), json!(0))
    );
    assert_eq!(*ensured.lock().unwrap(), ["/Fotos/Viaje", "/Fotos/Viaje/Dia1"]);
    let mut uploads = uploads.lock().unwrap().clone();
    uploads.sort();
    assert_eq!(
        uploads,
        [
            ("folder__Fotos_Viaje".to_string(), "top.txt".to_string()),
            ("folder__Fotos_Viaje_Dia1".to_string(), "new.txt".to_string()),
        ]
    );
    let duplicate = status_of(&summary, "duplicate")[0];
    assert_eq!(duplicate["path"], "/Archivo/existing.txt");
    assert_eq!(duplicate["asset"]["id"], "asset_old");
    let mut uploaded: Vec<&str> = status_of(&summary, "uploaded")
        .iter()
        .map(|item| item["path"].as_str().unwrap())
        .collect();
    uploaded.sort();
    assert_eq!(uploaded, ["/Fotos/Viaje/Dia1/new.txt", "/Fotos/Viaje/top.txt"]);
}

#[tokio::test]
async fn upload_retries_transient_failures_and_reports_partial() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ok.txt"), "ok").unwrap();
    std::fs::write(dir.path().join("bad.txt"), "bad").unwrap();
    let api = FakeApi::start().await;
    api.on("POST", "/assets/lookup", one(json!({"items": {}})));
    let attempts: Arc<Mutex<std::collections::BTreeMap<String, i64>>> = Arc::default();
    let counted = attempts.clone();
    api.on(
        "POST",
        "/assets/upload",
        vec![FakeApi::func(move |request| {
            let (_, name) = multipart_fields(request);
            let attempt = {
                let mut attempts = counted.lock().unwrap();
                let entry = attempts.entry(name.clone()).or_insert(0);
                *entry += 1;
                *entry
            };
            if name == "ok.txt" && attempt < 3 {
                return error_response(503, "storage_unavailable", json!({}));
            }
            if name == "bad.txt" {
                return error_response(415, "unsupported_media_type", json!({}));
            }
            asset("asset_ok", &name, false, None).into()
        })],
    );
    let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let (ok, bad, missing) = (path("ok.txt"), path("bad.txt"), path("missing.txt"));
    let result = api.cli(&["upload", &ok, &bad, &missing, "--json"], "").await;
    assert_eq!(result.code, 7, "{}", result.stderr);
    let summary = result.json();
    let by_name = |name: &str| -> Value {
        summary["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| Path::new(item["local_path"].as_str().unwrap()).file_name().unwrap() == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(by_name("ok.txt")["status"], "uploaded");
    assert_eq!(by_name("ok.txt")["path"], "/ok.txt");
    assert_eq!(
        *attempts.lock().unwrap(),
        std::collections::BTreeMap::from([("bad.txt".to_string(), 1), ("ok.txt".to_string(), 3)])
    );
    assert_eq!(by_name("bad.txt")["error"]["code"], "unsupported_media_type");
    assert_eq!(by_name("missing.txt")["error"]["code"], "local_not_found");
    assert!(
        api.calls("POST", "/drive/folders/ensure").is_empty(),
        "the root needs no ensure"
    );
}

#[tokio::test]
async fn no_dedupe_skips_the_lookup_and_reports_api_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    let api = FakeApi::start().await;
    api.on(
        "POST",
        "/drive/folders/ensure",
        one(json!({"folder": folder("folder_1"), "path": "/Fotos", "created": []})),
    );
    api.on(
        "POST",
        "/assets/upload",
        one(asset("asset_a", "a.txt", true, Some("folder_9"))),
    );
    api.on(
        "POST",
        "/drive/paths",
        one(json!({"paths": {"asset_a": "/Otro/a.txt"}, "missing": []})),
    );
    let file = dir.path().join("a.txt").to_string_lossy().into_owned();
    let result = api
        .cli(&["upload", &file, "--to", "/Fotos", "--no-dedupe", "--json"], "")
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(api.calls("POST", "/assets/lookup").is_empty());
    let item = &result.json()["items"][0];
    assert_eq!(
        (item["status"].clone(), item["path"].clone()),
        (json!("duplicate"), json!("/Otro/a.txt"))
    );
}

#[tokio::test]
async fn download_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("a.txt"), "local copy").unwrap();
    let api = FakeApi::start().await;
    api.on(
        "GET",
        "/drive/resolve",
        one(json!({
            "kind": "asset", "path": "/a.txt", "folder": null,
            "asset": asset("asset_a", "a.txt", false, Some("folder_1")), "breadcrumbs": []
        })),
    );
    api.on(
        "GET",
        "/assets/asset_a/download",
        vec![Responder::Raw(b"remote".to_vec())],
    );
    let to = target.to_string_lossy().into_owned();
    let first = api.cli(&["download", "/a.txt", "--to", &to, "--json"], "").await;
    assert_eq!(first.code, 0, "{}", first.stderr);
    assert_eq!(first.json()["skipped"], 1);
    assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "local copy");
    let second = api
        .cli(&["download", "/a.txt", "--to", &to, "--overwrite", "--json"], "")
        .await;
    assert_eq!(second.json()["downloaded"], 1, "{}", second.stderr);
    assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "remote");
}

#[tokio::test]
async fn flood_wait_exit_code() {
    let api = FakeApi::start().await;
    api.on(
        "POST",
        "/sync/now",
        vec![error_response(
            429,
            "telegram_flood_wait",
            json!({"retry_after_seconds": 30}),
        )],
    );
    let result = api.cli(&["sync", "now", "--json"], "").await;
    assert_eq!(result.code, 8, "{}", result.stderr);
    assert_eq!(result.error()["details"]["retry_after_seconds"], 30);
}

// Status and setup -----------------------------------------------------------------------------------------------

fn vault_body(state: &str) -> Value {
    json!({
        "state": state, "vault_id": null, "created_at": null, "recovery_kit_saved": false, "devices_count": 1,
        "usage": {"files": 0, "bytes": 0}, "other_vaults": 0
    })
}

fn status_api(api: &FakeApi, vault_state: &str) {
    api.on(
        "GET",
        "/health",
        one(json!({"status": "ok", "storage_backend": "telegram", "telegram_configured": true})),
    );
    api.on(
        "GET",
        "/version",
        one(json!({"name": "Bento", "version": "0.3.0", "environment": "local"})),
    );
    let authorized = vault_state != "signed_out";
    let account = if authorized {
        json!({"user_id": 1, "display_name": "Ana", "username": "ana", "phone_masked": "+57 ••• 12", "premium": false})
    } else {
        Value::Null
    };
    api.on(
        "GET",
        "/account",
        one(json!({
            "step": "authorized", "account": account, "qr_url": null, "qr": null, "qr_expires_at": null,
            "password_hint": null, "error": null
        })),
    );
    api.on("GET", "/vault", one(vault_body(vault_state)));
    api.on(
        "GET",
        "/sync/status",
        one(json!({
            "state": "idle", "pending_ops": 0, "last_push_at": null, "last_pull_at": null, "bootstrap": null,
            "waiting_until": null, "error": null
        })),
    );
    api.on(
        "GET",
        "/activity",
        one(json!({"summary": "up_to_date", "uploads": {}, "downloads": {}, "attention": []})),
    );
}

#[tokio::test]
async fn setup_without_tty_returns_step_and_next() {
    let api = FakeApi::start().await;
    status_api(&api, "locked");
    let result = api.cli(&["setup", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let body = result.json();
    assert_eq!(body["step"], "join_vault");
    assert_eq!(body["complete"], false);
    assert!(
        body["next"].as_array().unwrap().contains(&json!("bento join CODE")),
        "{body}"
    );
    status_api(&api, "no_vault");
    assert_eq!(
        api.cli(&["setup", "--json"], "").await.json()["next"],
        json!(["bento vault create"])
    );
    status_api(&api, "signed_out");
    assert_eq!(api.cli(&["setup", "--json"], "").await.json()["step"], "telegram_login");
}

#[tokio::test]
async fn setup_unlocks_with_the_recovery_code() {
    let api = FakeApi::start().await;
    status_api(&api, "locked");
    let ready = json!({
        "state": "ready", "vault_id": "vlt_1", "created_at": null, "recovery_kit_saved": true, "devices_count": 2,
        "usage": {"files": 3, "bytes": 10}, "other_vaults": 0
    });
    api.on("GET", "/vault", vec![vault_body("locked").into(), ready.clone().into()]);
    api.on("POST", "/vault/unlock", one(ready));
    let result = api
        .cli(&["setup", "--recovery-code", "AAAA-BBBB-CCCC", "--json"], "")
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(result.json()["complete"], true);
    assert_eq!(result.json()["done"], json!(["unlocked"]));
    assert_eq!(
        api.calls("POST", "/vault/unlock")[0].json(),
        json!({"recovery_code": "AAAA-BBBB-CCCC"})
    );
}

#[tokio::test]
async fn setup_local_storage_is_already_complete() {
    let api = FakeApi::start().await;
    status_api(&api, "local_only");
    api.on(
        "GET",
        "/health",
        one(json!({"status": "ok", "storage_backend": "local", "telegram_configured": false})),
    );
    let result = api.cli(&["setup", "--json"], "").await;
    assert_eq!(result.json()["step"], "local_only", "{}", result.stderr);
    assert_eq!(result.json()["complete"], true);
}

// Pairing --------------------------------------------------------------------------------------------------------

const SAS: [&str; 4] = ["🐙", "🌵", "🎈", "🚀"];

fn pairing(state: &str, extra: Value) -> Value {
    let mut body = json!({
        "id": "pair_1", "role": "host", "transport": "relay", "state": state, "code": "K7Q2-MXR9-T4WA",
        "link": "bento://join?v=1&c=K7Q2-MXR9-T4WA", "web_link": null, "qr": {"size": 1, "rows": ["1"]},
        "expires_at": "2999-01-01T00:00:00+00:00", "peer": null, "sas": null, "telegram_qr": null, "error": null,
        "vault": null
    });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn peer() -> Value {
    json!({"device_name": "Servidor", "platform": "linux"})
}

#[tokio::test]
async fn pair_approve_flow_prints_sas_and_approves() {
    let api = FakeApi::start().await;
    api.on("POST", "/pairing/host", one(pairing("waiting", json!({}))));
    api.on(
        "GET",
        "/pairing/pair_1",
        vec![
            pairing("connected", json!({})).into(),
            pairing("awaiting_approval", json!({"peer": peer(), "sas": SAS})).into(),
            pairing("completed", json!({"peer": peer()})).into(),
        ],
    );
    api.on(
        "POST",
        "/pairing/pair_1/approve",
        one(pairing("approving", json!({"peer": peer()}))),
    );
    let result = api.cli(&["pair", "--approve", "--lang", "es"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(result.stdout.contains("K7Q2-MXR9-T4WA"), "{}", result.stdout);
    assert!(result.stdout.contains("bento join K7Q2-MXR9-T4WA"), "{}", result.stdout);
    assert!(result.stderr.contains("🐙   🌵   🎈   🚀"), "{}", result.stderr);
    assert!(
        result.stdout.contains("«Servidor» ya tiene acceso"),
        "{}",
        result.stdout
    );
    assert_eq!(api.calls("POST", "/pairing/pair_1/approve").len(), 1);
}

#[tokio::test]
async fn pair_wait_off_a_tty_asks_for_explicit_approval() {
    let api = FakeApi::start().await;
    api.on("POST", "/pairing/host", one(pairing("waiting", json!({}))));
    api.on(
        "GET",
        "/pairing/pair_1",
        one(pairing(
            "awaiting_approval",
            json!({"peer": {"device_name": "X", "platform": "linux"}, "sas": SAS}),
        )),
    );
    let result = api.cli(&["pair", "--wait", "--json"], "").await;
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert_eq!(result.error()["code"], "confirmation_required");
    assert_eq!(result.error()["details"]["next"], "bento pair approve pair_1");
    assert!(api.calls("POST", "/pairing/pair_1/approve").is_empty());
}

#[tokio::test]
async fn join_shows_sas_telegram_qr_and_completes() {
    let api = FakeApi::start().await;
    let guest = |extra: Value| {
        let mut extra = extra;
        for (key, value) in [
            ("role", json!("guest")),
            ("code", Value::Null),
            ("link", Value::Null),
            ("qr", Value::Null),
        ] {
            extra[key] = value;
        }
        extra
    };
    api.on("POST", "/pairing/join", one(pairing("connected", guest(json!({})))));
    api.on(
        "GET",
        "/pairing/pair_1",
        vec![
            pairing("awaiting_approval", guest(json!({"sas": SAS}))).into(),
            pairing(
                "needs_telegram_login",
                guest(json!({"telegram_qr": {"size": 1, "rows": ["1"]}})),
            )
            .into(),
            pairing("bootstrapping", guest(json!({}))).into(),
            pairing("completed", guest(json!({}))).into(),
        ],
    );
    api.on(
        "GET",
        "/sync/status",
        one(json!({"state": "bootstrapping", "bootstrap": {"done": 3, "total": 10}})),
    );
    let result = api.cli(&["join", "K7Q2-MXR9-T4WA", "--lang", "es"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        api.calls("POST", "/pairing/join")[0].json(),
        json!({"code": "K7Q2-MXR9-T4WA"})
    );
    assert!(
        result.stderr.contains("Confirma en tu otro dispositivo"),
        "{}",
        result.stderr
    );
    assert!(result.stdout.contains("Escanea con Telegram"), "{}", result.stdout);
    assert!(result.stderr.contains("3/10"), "{}", result.stderr);
    assert!(
        result.stdout.contains("Este dispositivo ya está en tu nube"),
        "{}",
        result.stdout
    );
}

#[tokio::test]
async fn join_failure_exit_code() {
    let api = FakeApi::start().await;
    api.on("POST", "/pairing/join", one(pairing("connected", json!({}))));
    api.on(
        "GET",
        "/pairing/pair_1",
        one(pairing(
            "rejected",
            json!({"error": {"code": "pairing_rejected", "message": "no"}}),
        )),
    );
    let result = api.cli(&["join", "K7Q2-MXR9-T4WA", "--json"], "").await;
    assert_eq!(result.code, 4, "{}", result.stderr);
    assert_eq!(result.error()["code"], "pairing_rejected");
}

#[tokio::test]
async fn pair_json_streams_code_and_sas_events_before_the_final_document() {
    let api = FakeApi::start().await;
    api.on("POST", "/pairing/host", one(pairing("waiting", json!({}))));
    api.on(
        "GET",
        "/pairing/pair_1",
        vec![
            pairing("awaiting_approval", json!({"peer": peer(), "sas": SAS})).into(),
            pairing("completed", json!({"peer": peer()})).into(),
        ],
    );
    api.on(
        "POST",
        "/pairing/pair_1/approve",
        one(pairing("approving", json!({"peer": peer()}))),
    );
    let result = api.cli(&["pair", "--approve", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let events: Vec<Value> = result
        .stderr
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let names: Vec<&str> = events.iter().map(|event| event["event"].as_str().unwrap()).collect();
    assert_eq!(names, ["pairing_code", "pairing_sas"]);
    assert_eq!(events[0]["code"], "K7Q2-MXR9-T4WA");
    assert_eq!(events[1]["sas"], json!(SAS));
    assert_eq!(result.json()["state"], "completed");
}

// Confirmations --------------------------------------------------------------------------------------------------

#[tokio::test]
async fn irreversible_commands_need_yes_off_a_tty() {
    for args in [
        vec!["trash", "empty"],
        vec!["trash", "purge", "id:asset_1"],
        vec!["devices", "remove", "dev_2"],
        vec!["vault", "recovery", "rotate"],
        vec!["share", "/a.jpg", "--chat", "5"],
        vec!["logout"],
    ] {
        let api = FakeApi::start().await;
        api.on("GET", "/devices/dev_2/removal-preview", one(json!({"recipients": []})));
        api.on(
            "GET",
            "/drive/resolve",
            one(json!({
                "kind": "asset", "path": "/a.jpg", "folder": null,
                "asset": asset("asset_1", "a.jpg", false, Some("folder_1")), "breadcrumbs": []
            })),
        );
        let mut argv = args.clone();
        argv.push("--json");
        let result = api.cli(&argv, "").await;
        assert_eq!(result.code, 2, "{args:?}: {}", result.stderr);
        assert_eq!(result.error()["code"], "confirmation_required", "{args:?}");
        assert!(
            api.requests()
                .iter()
                .all(|request| request.method != "POST" && request.method != "DELETE"),
            "{args:?}"
        );
    }
}

// Settings, trash, find ------------------------------------------------------------------------------------------

fn settings_schema() -> Value {
    json!({
        "revision": 3,
        "fields": [
            {"key": "worker_concurrency", "type": "integer", "secret": false},
            {"key": "telegram_api_hash", "type": "secret", "secret": true},
        ]
    })
}

#[tokio::test]
async fn settings_set_validates_then_patches_with_revision() {
    let api = FakeApi::start().await;
    api.on("GET", "/settings/schema", one(settings_schema()));
    let plan = json!({"mode": "x", "affected_keys": [], "services": ["worker"]});
    api.on(
        "POST",
        "/settings/validate",
        one(json!({"valid": true, "errors": [], "warnings": [], "probes": [], "restart_plan": plan})),
    );
    api.on("GET", "/settings/values", one(json!({"revision": 3, "values": {}})));
    api.on(
        "PATCH",
        "/settings/values",
        one(json!({"revision": 4, "values": {}, "restart_plan": plan})),
    );
    let result = api
        .cli(&["settings", "set", "worker_concurrency=2", "--json"], "")
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        api.calls("POST", "/settings/validate")[0].json(),
        json!({"values": {"worker_concurrency": 2}})
    );
    assert_eq!(
        api.calls("PATCH", "/settings/values")[0].json(),
        json!({"values": {"worker_concurrency": 2}, "revision": 3})
    );
    assert_eq!(
        api.cli(&["settings", "set", "telegram_api_hash=x", "--json"], "")
            .await
            .code,
        2
    );
    assert_eq!(api.cli(&["settings", "set", "nope=1", "--json"], "").await.code, 3);

    let invalid = FakeApi::start().await;
    invalid.on("GET", "/settings/schema", one(settings_schema()));
    invalid.on(
        "POST",
        "/settings/validate",
        one(json!({
            "valid": false, "errors": [{"key": "worker_concurrency", "code": "out_of_range", "message": "x"}],
            "warnings": []
        })),
    );
    let rejected = invalid
        .cli(&["settings", "set", "worker_concurrency=99", "--json"], "")
        .await;
    assert_eq!(rejected.code, 2, "{}", rejected.stderr);
    assert_eq!(rejected.error()["details"]["errors"][0]["code"], "out_of_range");
    assert!(invalid.calls("PATCH", "/settings/values").is_empty());
}

#[tokio::test]
async fn trash_restore_by_ambiguous_name_lists_candidates() {
    let api = FakeApi::start().await;
    let entry = |id: &str| {
        json!({
            "id": id, "type": "asset", "name": "a.txt", "size_bytes": 1, "deleted_at": "2024-01-01T00:00:00+00:00",
            "purge_at": "2024-02-01T00:00:00+00:00", "thumbnail_url": null
        })
    };
    api.on(
        "GET",
        "/trash",
        one(json!({"items": [entry("asset_1"), entry("asset_2")], "next_cursor": null})),
    );
    let result = api.cli(&["trash", "restore", "a.txt", "--json"], "").await;
    assert_eq!(result.code, 4, "{}", result.stderr);
    assert_eq!(result.error()["details"]["candidates"].as_array().unwrap().len(), 2);
    api.on("POST", "/trash/restore", one(json!({"restored": 1})));
    assert_eq!(
        api.cli(&["trash", "restore", "id:asset_2", "--json"], "").await.json(),
        json!({"restored": 1, "ids": ["asset_2"]})
    );
}

#[tokio::test]
async fn find_adds_paths() {
    let api = FakeApi::start().await;
    api.on(
        "GET",
        "/search",
        one(json!({
            "items": [{
                "id": "hit_1", "type": "document", "asset_id": "asset_1", "title": "luz.pdf", "subtitle": null,
                "thumbnail_url": null, "score": 1.0, "reason": "name", "processing_state": "indexed"
            }],
            "facets": [], "next_cursor": null
        })),
    );
    api.on(
        "POST",
        "/drive/paths",
        one(json!({"paths": {"asset_1": "/Documentos/luz.pdf"}, "missing": []})),
    );
    let result = api.cli(&["find", "luz", "--json"], "").await;
    assert_eq!(
        result.json()["items"][0]["path"],
        "/Documentos/luz.pdf",
        "{}",
        result.stderr
    );
    assert_eq!(api.calls("GET", "/search")[0].param("q").as_deref(), Some("luz"));
}
