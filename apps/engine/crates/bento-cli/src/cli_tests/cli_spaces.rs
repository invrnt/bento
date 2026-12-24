//! Shared spaces: `--space` on the library commands, `bento spaces …`, and the confirmations nothing may skip.

use serde_json::{Value, json};

use super::cli_interactive::run_tty;
use crate::commands::test_support::{FakeApi, Recorded, Responder, error_response};

const LINK: &str = "https://bento.example/invite#v=1&d=SECRETO";
const EMOJIS: [&str; 10] = ["🐙", "🌵", "🎈", "🚀", "🍋", "🐢", "🎸", "🌙", "🍄", "🧭"];

fn one(value: Value) -> Vec<Responder> {
    vec![value.into()]
}

fn space(id: &str, name: Value) -> Value {
    json!({
        "id": id, "kind": if id == "personal" { "personal" } else { "shared" }, "name": name, "color": "indigo",
        "role": "owner", "state": "active", "owner": {"user_id": 1, "name": "Ana"}, "members_count": 2,
        "created_at": "2026-12-01T00:00:00Z", "joined_at": "2026-12-01T00:00:00Z", "ended_at": null,
        "usage": {"files": 3, "bytes": 1024}, "bootstrap": null, "notify": true, "pending_requests": 0,
        "leaving": false, "deleting": false, "repairing": false, "pending_removals": [], "error": null
    })
}

async fn with_spaces() -> FakeApi {
    let api = FakeApi::start().await;
    api.on(
        "GET",
        "/spaces",
        one(json!({
            "items": [space("personal", Value::Null), space("spc_1", json!("Familia")), space("spc_2", json!("Casa"))],
            "limit": 4, "can_create": true
        })),
    );
    api
}

fn invite(readmission: bool, sign_pub: &str) -> Value {
    let key = json!([{"user_id": 7, "sign_pub": sign_pub, "safety_emojis": EMOJIS}]);
    json!({
        "id": "inv_1", "space_id": "spc_1", "state": "open", "created_at": "2026-12-01T00:00:00Z",
        "expires_at": "2999-01-01T00:00:00Z", "link": "bento://invite?v=1&d=SECRETO", "web_link": LINK,
        "qr": {"size": 1, "rows": ["1"]},
        "requests": [{"user_id": 7, "name": "Carlos Ruiz", "username": "carlos", "is_contact": false,
                      "requested_at": "2026-12-01T00:00:00Z", "state": "pending"}],
        "readmissions": if readmission { key.clone() } else { json!([]) },
        "introduced": if readmission { json!([]) } else { key },
        "approved": null
    })
}

fn on_invites(api: &FakeApi, invites: Vec<Value>) {
    let answers = invites
        .into_iter()
        .map(|invite| json!({"items": [invite]}).into())
        .collect();
    api.on("GET", "/spaces/spc_1/invites", answers);
}

const APPROVE: &str = "/spaces/spc_1/invites/inv_1/approve";

/// `/drive/resolve` for files and folders named after their id: `/a1.jpg`, `/f1`, or `id:a1` of the space.
fn on_resolve(api: &FakeApi) {
    api.on(
        "GET",
        "/drive/resolve",
        vec![FakeApi::func(|request: &Recorded| {
            let path = request.param("path").unwrap_or_default();
            let space = request.param("space").unwrap_or_else(|| "personal".into());
            let id = path.trim_start_matches('/').trim_end_matches(".jpg").to_owned();
            if id.is_empty() {
                return json!({"kind": "root", "path": "/", "folder": null, "asset": null}).into();
            }
            if id.starts_with('f') {
                return json!({"kind": "folder", "path": path, "folder": {"id": id, "space_id": space}, "asset": null})
                    .into();
            }
            json!({"kind": "asset", "path": path, "folder": null, "asset": {"id": id, "space_id": space}}).into()
        })],
    );
}

fn transfer(state: &str, copied: i64, done: i64, failures: Value) -> Value {
    json!({
        "id": "xfer_1", "mode": "move", "state": state, "total": 2, "done": done,
        "failed": failures.as_array().unwrap().len(), "copied": copied, "cancelled": 0,
        "source_space_id": "personal", "target_space_id": "spc_1", "target_album_id": null, "failures": failures,
        "undoable": true, "created_at": "2026-12-01T00:00:00Z", "finished_at": null, "undone_at": null
    })
}

// `--space` ------------------------------------------------------------------------------------

#[tokio::test]
async fn listings_name_the_space_only_when_asked() {
    let api = with_spaces().await;
    on_resolve(&api);
    api.on("GET", "/drive/items", one(json!({"items": [], "next_cursor": null})));
    api.on("GET", "/photos/albums", one(json!({"items": [], "next_cursor": null})));
    api.on("GET", "/trash", one(json!({"items": [], "next_cursor": null})));
    for argv in [&["ls", "/", "--json"][..], &["albums", "--json"], &["trash", "--json"]] {
        let result = api.cli(argv, "").await;
        assert_eq!(result.code, 0, "{argv:?}: {}", result.stderr);
    }
    assert!(api.requests().iter().all(|request| request.param("space").is_none()));
    assert!(api.calls("GET", "/spaces").is_empty());

    for argv in [&["ls", "/", "--json"][..], &["albums", "--json"], &["trash", "--json"]] {
        let mut argv = argv.to_vec();
        argv.extend(["--space", "familia"]);
        let result = api.cli(&argv, "").await;
        assert_eq!(result.code, 0, "{argv:?}: {}", result.stderr);
    }
    for path in ["/drive/items", "/photos/albums", "/trash"] {
        let last = api.calls("GET", path).pop().unwrap();
        assert_eq!(last.param("space").as_deref(), Some("spc_1"), "{path}");
    }
}

#[tokio::test]
async fn personal_is_sent_without_looking_it_up() {
    let api = FakeApi::start().await;
    api.on(
        "POST",
        "/drive/folders/ensure",
        one(json!({"folder": {"id": "f1", "name": "A"}, "path": "/A", "created": []})),
    );
    let cases: [(&[&str], Value); 2] = [
        (&[], json!({"path": "/A"})),
        (&["--space", "personal"], json!({"path": "/A", "space_id": "personal"})),
    ];
    for (extra, expected) in cases {
        let mut argv = vec!["mkdir", "-p", "/A", "--json"];
        argv.extend(extra);
        let result = api.cli(&argv, "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(
            api.calls("POST", "/drive/folders/ensure").pop().unwrap().json(),
            expected
        );
    }
    assert!(api.calls("GET", "/spaces").is_empty());
}

#[tokio::test]
async fn uploads_carry_the_space_in_every_request() {
    let api = with_spaces().await;
    api.on("POST", "/assets/lookup", one(json!({"items": {}})));
    api.on(
        "POST",
        "/assets/upload",
        one(json!({"id": "a1", "original_filename": "a.txt"})),
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hola").unwrap();
    let file = file.to_string_lossy().into_owned();
    api.cli(&["upload", file.as_str(), "--space", "Familia", "--json"], "")
        .await;
    assert_eq!(api.calls("POST", "/assets/lookup")[0].json()["space_id"], "spc_1");
    let body = String::from_utf8_lossy(&api.calls("POST", "/assets/upload")[0].body).into_owned();
    assert!(body.contains("name=\"space_id\"") && body.contains("spc_1"), "{body}");

    api.cli(&["upload", file.as_str(), "--json"], "").await;
    let body = String::from_utf8_lossy(&api.calls("POST", "/assets/upload").pop().unwrap().body).into_owned();
    assert!(!body.contains("space_id"), "{body}");
    assert!(
        api.calls("POST", "/assets/lookup")
            .pop()
            .unwrap()
            .json()
            .get("space_id")
            .is_none()
    );
}

#[tokio::test]
async fn an_upload_to_a_shared_folder_by_id_needs_the_flag() {
    let api = with_spaces().await;
    api.on(
        "GET",
        "/drive/resolve",
        one(json!({"kind": "folder", "path": "/Viaje", "folder": {"id": "f1", "space_id": "spc_1"}, "asset": null})),
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hola").unwrap();
    let result = api
        .cli(
            &[
                "upload",
                &file.to_string_lossy(),
                "--to",
                "id:f1",
                "--no-dedupe",
                "--json",
            ],
            "",
        )
        .await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (2, json!("space_mismatch"))
    );
    assert!(api.calls("POST", "/assets/upload").is_empty());
    assert!(api.calls("POST", "/drive/folders/ensure").is_empty());
}

#[tokio::test]
async fn an_unknown_space_says_when_the_feature_is_off() {
    let api = with_spaces().await;
    let result = api.cli(&["ls", "--space", "Nadie", "--json"], "").await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (3, json!("space_not_found"))
    );
    api.on(
        "GET",
        "/spaces/joins",
        vec![error_response(404, "spaces_disabled", json!({}))],
    );
    let result = api.cli(&["ls", "--space", "Nadie", "--json"], "").await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (1, json!("spaces_disabled"))
    );
}

// Backup ---------------------------------------------------------------------------------------

fn source(path: &str, space_id: &str, ended: i64) -> Value {
    json!({
        "id": "src_1", "path": path, "label": "Fotos", "enabled": true, "state": "idle", "files_total": 0,
        "files_done": 0, "files_pending": 0, "bytes_pending": 0, "last_scan_at": null, "error": null,
        "space_id": space_id, "since_ms": if space_id == "personal" { Value::Null } else { json!(1) },
        "space_ended_files": ended
    })
}

#[tokio::test]
async fn a_backup_folder_changes_space_only_when_asked_and_confirmed() {
    let api = with_spaces().await;
    let dir = tempfile::tempdir().unwrap();
    let path = crate::commands::backup::resolve_path(dir.path())
        .to_string_lossy()
        .into_owned();
    api.on(
        "GET",
        "/backup/sources",
        one(json!({"items": [source(&path, "personal", 37)]})),
    );
    api.on("PATCH", "/backup/sources/src_1", one(source(&path, "spc_1", 0)));

    // Without the flag nothing is sent, although files wait for a decision.
    let result = api.cli(&["backup", "add", path.as_str(), "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let refused = api
        .cli(&["backup", "add", path.as_str(), "--space", "Familia", "--json"], "")
        .await;
    assert_eq!(refused.code, 2);
    assert_eq!(refused.error()["code"], "confirmation_required");
    assert_eq!(refused.error()["details"]["space_ended_files"], 37);
    assert!(api.calls("PATCH", "/backup/sources/src_1").is_empty());

    let result = api
        .cli(
            &[
                "backup",
                "add",
                path.as_str(),
                "--space",
                "Familia",
                "--label",
                "Otra",
                "--yes",
                "--json",
            ],
            "",
        )
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let patches = api.calls("PATCH", "/backup/sources/src_1");
    assert_eq!(patches[0].json(), json!({"space_id": "spc_1"}));
    assert_eq!(patches[1].json(), json!({"label": "Otra"}));

    let (code, _, stderr) = run_tty(&["backup", "add", path.as_str(), "--space", "Familia"], &api, "n\n").await;
    assert_eq!(code, 1);
    assert!(stderr.contains("37") && stderr.contains("Familia"), "{stderr}");
    assert_eq!(api.calls("PATCH", "/backup/sources/src_1").len(), 2);
}

#[tokio::test]
async fn what_the_folder_had_before_goes_only_to_the_personal_space() {
    let api = with_spaces().await;
    let dir = tempfile::tempdir().unwrap();
    let path = crate::commands::backup::resolve_path(dir.path())
        .to_string_lossy()
        .into_owned();
    api.on(
        "GET",
        "/backup/sources",
        one(json!({"items": [source(&path, "spc_1", 0)]})),
    );
    api.on("PATCH", "/backup/sources/src_1", one(source(&path, "personal", 0)));
    let refused: [&[&str]; 2] = [&[], &["--space", "Familia"]];
    for space in refused {
        let mut argv = vec!["backup", "add", path.as_str(), "--include-existing", "--yes", "--json"];
        argv.extend(space);
        assert_eq!(api.cli(&argv, "").await.code, 2);
    }
    let argv = [
        "backup",
        "add",
        path.as_str(),
        "--space",
        "personal",
        "--include-existing",
        "--json",
    ];
    assert_eq!(api.cli(&argv, "").await.code, 0);
    let patches = api.calls("PATCH", "/backup/sources/src_1");
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].json(), json!({"space_id": "personal", "since_ms": null}));
}

// Spaces and people ----------------------------------------------------------------------------

#[tokio::test]
async fn a_new_space_takes_a_color_nobody_uses() {
    let api = with_spaces().await;
    api.on("POST", "/spaces", one(space("spc_9", json!("Viaje"))));
    let result = api.cli(&["spaces", "create", " Viaje ", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let body = api.calls("POST", "/spaces")[0].json();
    assert_eq!((&body["name"], &body["color"]), (&json!("Viaje"), &json!("shu")));
    let id = body["creation_id"].as_str().unwrap();
    assert!(!id.is_empty() && id.len() <= 64, "{id}");
    assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{id}");
}

#[tokio::test]
async fn a_creation_without_an_answer_is_repeated_with_its_id() {
    let api = with_spaces().await;
    let lost = || error_response(503, "storage_unavailable", json!({}));
    api.on(
        "POST",
        "/spaces",
        vec![lost(), space("spc_9", json!("Viaje")).into(), lost()],
    );
    let ids = |api: &FakeApi| -> Vec<Value> {
        api.calls("POST", "/spaces")
            .iter()
            .map(|call| call.json()["creation_id"].clone())
            .collect()
    };
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert_eq!(
        (result.code, result.json()["id"].clone()),
        (0, json!("spc_9")),
        "{}",
        result.stderr
    );
    let first = ids(&api);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0], first[1]);

    // Another command is another space; when it never gets an answer it says how to go on with the same one.
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (5, json!("storage_unavailable"))
    );
    let all = ids(&api);
    assert_eq!(all.len(), 5);
    assert_ne!(all[2], first[0]);
    assert_eq!(result.error()["details"]["creation_id"], all[2]);
    // Said at the first request without an answer, once.
    let events: Vec<Value> = result
        .stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == "space_creation")
        .collect();
    assert_eq!(
        events,
        [json!({"event": "space_creation", "creation_id": all[2].clone()})]
    );

    api.cli(&["spaces", "create", "Viaje", "--creation-id", "mi-id_1", "--json"], "")
        .await;
    assert_eq!(ids(&api).pop().unwrap(), "mi-id_1");
}

#[tokio::test]
async fn a_creation_that_telegram_makes_wait_can_be_continued() {
    let api = with_spaces().await;
    let wait = || error_response(429, "telegram_flood_wait", json!({"retry_after_seconds": 30}));
    api.on("POST", "/spaces", vec![wait()]);
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert_eq!(result.error()["code"], "telegram_flood_wait");
    let calls = api.calls("POST", "/spaces");
    assert_eq!(calls.len(), 1);
    let id = calls[0].json()["creation_id"].clone();
    assert_eq!(result.error()["details"]["creation_id"], id);
    assert_eq!(result.error()["details"]["retry_after_seconds"], 30);
    let (_, _, stderr) = run_tty(&["spaces", "create", "Viaje"], &api, "").await;
    assert!(stderr.contains("--creation-id"), "{stderr}");
}

#[tokio::test]
async fn a_refusal_after_a_lost_answer_keeps_the_id() {
    let api = with_spaces().await;
    let not_ready = || error_response(409, "vault_not_ready", json!({}));
    api.on("POST", "/spaces", vec![not_ready()]);
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert!(result.error()["details"].get("creation_id").is_none());

    api.on(
        "POST",
        "/spaces",
        vec![error_response(503, "storage_unavailable", json!({})), not_ready()],
    );
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert_eq!(result.error()["code"], "vault_not_ready");
    let sent = api.calls("POST", "/spaces").pop().unwrap().json()["creation_id"].clone();
    assert_eq!(result.error()["details"]["creation_id"], sent);
}

#[tokio::test]
async fn a_refused_creation_is_not_repeated() {
    let api = with_spaces().await;
    api.on(
        "POST",
        "/spaces",
        vec![error_response(409, "space_limit_reached", json!({}))],
    );
    let result = api.cli(&["spaces", "create", "Viaje", "--json"], "").await;
    assert_eq!(result.error()["code"], "space_limit_reached");
    assert!(result.error()["details"].get("creation_id").is_none());
    assert_eq!(api.calls("POST", "/spaces").len(), 1);
}

#[tokio::test]
async fn a_repair_that_costs_something_says_what_before_doing_it() {
    let api = FakeApi::start().await;
    let on_repair = |repair: Value| {
        let mut broken = space("spc_1", json!("Familia"));
        broken["error"] =
            json!({"code": "space_keys_missing", "message": "x", "details": {"epoch": 3, "repair": repair}});
        api.on("GET", "/spaces", one(json!({"items": [broken]})));
    };
    let path = "/spaces/spc_1/repair";
    let mut repairing = space("spc_1", json!("Familia"));
    repairing["repairing"] = json!(true);
    api.on("POST", path, one(repairing));

    let removes = json!({"removes": {"user_id": 7, "name": "Beto"}, "may_lose_content": true});
    on_repair(removes.clone());
    let refused = api.cli(&["spaces", "repair", "Familia", "--json"], "").await;
    assert_eq!(
        (refused.code, refused.error()["code"].clone()),
        (2, json!("confirmation_required"))
    );
    assert_eq!(refused.error()["details"]["repair"], removes);
    let (code, _, stderr) = run_tty(&["spaces", "repair", "Familia"], &api, "n\n").await;
    assert_eq!(code, 1);
    assert!(
        stderr.contains("quitará a Beto") && stderr.contains("se perderá"),
        "{stderr}"
    );
    assert!(api.calls("POST", path).is_empty());

    on_repair(json!({"removes": null, "may_lose_content": true}));
    let (code, _, stderr) = run_tty(&["spaces", "repair", "Familia"], &api, "s\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("nadie saldrá") && !stderr.contains("quitar"),
        "{stderr}"
    );
    let result = api.cli(&["spaces", "repair", "Familia", "--yes", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);

    // Nothing is missing: nothing to ask.
    api.on(
        "GET",
        "/spaces",
        one(json!({"items": [space("spc_1", json!("Familia"))]})),
    );
    let result = api.cli(&["spaces", "repair", "Familia", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(api.calls("POST", path).len(), 3);
}

#[tokio::test]
async fn the_list_is_the_dto_and_a_table() {
    let api = with_spaces().await;
    let result = api.cli(&["spaces", "--json"], "").await;
    assert_eq!(result.json()["items"][1]["id"], "spc_1");
    let (code, stdout, _) = run_tty(&["spaces"], &api, "").await;
    assert_eq!(code, 0);
    assert!(stdout.contains("Mi espacio") && stdout.contains("Familia"), "{stdout}");
}

#[tokio::test]
async fn removing_a_person_is_pending_until_the_space_forgets_them() {
    let api = with_spaces().await;
    let member = json!({"user_id": 7, "name": "Carlos", "username": "carlos", "role": "member", "me": false});
    api.on("GET", "/spaces/spc_1/members", one(json!({"items": [member]})));
    api.on(
        "DELETE",
        "/spaces/spc_1/members/7",
        one(json!({"member": member, "telegram_removed": true})),
    );
    let mut waiting = space("spc_1", json!("Familia"));
    waiting["pending_removals"] = json!([7]);
    api.on(
        "GET",
        "/spaces/spc_1",
        vec![waiting.into(), space("spc_1", json!("Familia")).into()],
    );
    let argv = ["spaces", "remove", "Familia", "@Carlos", "--json"];
    assert_eq!(api.cli(&argv, "").await.error()["code"], "confirmation_required");
    let argv = ["spaces", "remove", "Familia", "@Carlos", "--yes", "--json"];
    assert_eq!(api.cli(&argv, "").await.json()["pending"], true);
    assert_eq!(api.cli(&argv, "").await.json()["pending"], false);
    // A display name may be anybody's.
    let argv = ["spaces", "remove", "Familia", "Carlos", "--yes", "--json"];
    assert_eq!(api.cli(&argv, "").await.error()["code"], "usage_error");
}

#[tokio::test]
async fn verifying_needs_the_emojis_of_the_other_screen() {
    let api = with_spaces().await;
    let member = json!({"user_id": 7, "name": "Carlos", "role": "member", "me": false, "safety_emojis": EMOJIS});
    api.on("GET", "/spaces/spc_1/members", one(json!({"items": [member]})));
    api.on("POST", "/spaces/spc_1/members/7/verify", one(member.clone()));
    let result = api
        .cli(&["spaces", "verify", "Familia", "7", "--yes", "--json"], "")
        .await;
    assert_eq!(result.error()["code"], "confirmation_required");
    let wrong = api
        .cli(&["spaces", "verify", "Familia", "7", "--emojis", "🐙", "--json"], "")
        .await;
    assert_eq!(
        (wrong.code, wrong.error()["code"].clone()),
        (4, json!("space_request_changed"))
    );
    let (code, _, _) = run_tty(&["spaces", "verify", "Familia", "7"], &api, "n\n").await;
    assert_eq!(code, 4);
    assert!(api.calls("POST", "/spaces/spc_1/members/7/verify").is_empty());
    let compared = EMOJIS.join(" ");
    let result = api
        .cli(
            &[
                "spaces",
                "verify",
                "Familia",
                "7",
                "--emojis",
                compared.as_str(),
                "--json",
            ],
            "",
        )
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        api.calls("POST", "/spaces/spc_1/members/7/verify")[0].json(),
        json!({"verified": true, "safety_emojis": EMOJIS})
    );
}

#[tokio::test]
async fn leaving_never_drops_unsent_files_by_itself() {
    let api = with_spaces().await;
    let pending = || {
        error_response(
            409,
            "space_uploads_pending",
            json!({"pending": 5, "uploads": 3, "changes": 2}),
        )
    };
    let path = "/spaces/spc_1/leave";
    api.on("POST", path, vec![pending()]);
    let result = api.cli(&["spaces", "leave", "Familia", "--yes", "--json"], "").await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (4, json!("space_uploads_pending"))
    );
    assert_eq!(api.calls("POST", path).len(), 1);
    assert_eq!(api.calls("POST", path)[0].json(), json!({"discard_pending": false}));

    api.on("POST", path, vec![pending(), json!({"left": true}).into()]);
    let (code, stdout, stderr) = run_tty(&["spaces", "leave", "Familia"], &api, "s\ns\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains('3') && stdout.contains("Familia"), "{stderr}{stdout}");
    assert_eq!(
        api.calls("POST", path).pop().unwrap().json(),
        json!({"discard_pending": true})
    );
}

// Invitations ----------------------------------------------------------------------------------

#[tokio::test]
async fn an_invitation_waits_for_the_space_and_is_announced() {
    let api = with_spaces().await;
    api.on(
        "POST",
        "/spaces/spc_1/invites",
        vec![
            error_response(409, "space_sync_pending", json!({"reason": "outbox"})),
            invite(false, "k").into(),
            invite(false, "k").into(),
        ],
    );
    let result = api.cli(&["spaces", "invite", "Familia", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let event: Value = serde_json::from_str(result.stderr.lines().next().unwrap()).unwrap();
    assert_eq!(
        (event["event"].clone(), event["web_link"].clone()),
        (json!("space_invite"), json!(LINK))
    );
    assert_eq!(result.json()["id"], "inv_1");
    let (_, stdout, _) = run_tty(&["spaces", "invite", "Familia"], &api, "").await;
    assert!(stdout.contains(LINK), "{stdout}");
}

#[tokio::test]
async fn approving_shows_who_asks_and_sends_what_was_shown() {
    let api = with_spaces().await;
    on_invites(&api, vec![invite(false, "k1")]);
    api.on("POST", APPROVE, one(invite(false, "k1")));
    let argv = ["spaces", "approve", "Familia", "inv_1", "@carlos", "--json"];
    let refused = api.cli(&argv, "").await;
    assert_eq!(
        (refused.code, refused.error()["code"].clone()),
        (2, json!("confirmation_required"))
    );
    assert_eq!(refused.error()["details"]["request"]["is_contact"], false);
    assert!(api.calls("POST", APPROVE).is_empty());

    let (code, _, stderr) = run_tty(&["spaces", "approve", "Familia", "inv_1", "7"], &api, "s\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("Carlos Ruiz (@carlos)"), "{stderr}");
    assert!(stderr.contains("no está en tus contactos"), "{stderr}");
    assert_eq!(
        api.calls("POST", APPROVE)[0].json(),
        json!({"user_id": 7, "sign_pub": "k1", "emojis_match": false})
    );
}

#[tokio::test]
async fn a_readmission_is_never_confirmed_by_yes() {
    let api = with_spaces().await;
    on_invites(&api, vec![invite(true, "k1")]);
    api.on("POST", APPROVE, one(invite(true, "k1")));
    let base = ["spaces", "approve", "Familia", "inv_1", "7", "--yes"];
    let mut argv = base.to_vec();
    argv.push("--json");
    let refused = api.cli(&argv, "").await;
    assert_eq!(
        (refused.code, refused.error()["code"].clone()),
        (4, json!("space_readmission_unconfirmed"))
    );
    assert_eq!(refused.error()["details"]["safety_emojis"], json!(EMOJIS));
    // On a terminal `--yes` still asks.
    let (code, _, _) = run_tty(&base, &api, "\n").await;
    assert_eq!(code, 1);
    assert!(api.calls("POST", APPROVE).is_empty());

    let compared = EMOJIS.concat();
    let argv = [
        "spaces",
        "approve",
        "Familia",
        "inv_1",
        "7",
        "--emojis",
        compared.as_str(),
        "--json",
    ];
    let result = api.cli(&argv, "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        api.calls("POST", APPROVE)[0].json(),
        json!({"user_id": 7, "sign_pub": "k1", "emojis_match": true})
    );
}

#[tokio::test]
async fn a_request_that_changed_is_shown_again() {
    let api = with_spaces().await;
    on_invites(&api, vec![invite(false, "k1"), invite(true, "k2")]);
    api.on(
        "POST",
        APPROVE,
        vec![
            error_response(409, "space_request_changed", json!({})),
            invite(true, "k2").into(),
        ],
    );
    let (code, _, stderr) = run_tty(&["spaces", "approve", "Familia", "inv_1", "7"], &api, "s\ns\n").await;
    assert_eq!(code, 0, "{stderr}");
    let calls = api.calls("POST", APPROVE);
    assert_eq!(
        calls[1].json(),
        json!({"user_id": 7, "sign_pub": "k2", "emojis_match": true})
    );

    on_invites(&api, vec![invite(false, "k1")]);
    api.on(
        "POST",
        APPROVE,
        vec![error_response(409, "space_request_changed", json!({}))],
    );
    let result = api
        .cli(&["spaces", "approve", "Familia", "inv_1", "7", "--yes", "--json"], "")
        .await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (4, json!("space_request_changed"))
    );
    assert_eq!(api.calls("POST", APPROVE).len(), 3);
}

fn finished(outcome: Value, approved: Value) -> Value {
    let mut invite = invite(false, "k1");
    invite["state"] = json!(match outcome["result"].as_str().unwrap() {
        "granted" => "completed",
        "expired" => "expired",
        _ => "revoked",
    });
    invite["link"] = Value::Null;
    invite["web_link"] = Value::Null;
    invite["qr"] = Value::Null;
    invite["approved"] = approved;
    invite["outcome"] = outcome;
    invite
}

fn outcome(result: &str, user_id: Value, readmission: bool) -> Value {
    json!({"result": result, "user_id": user_id, "readmission": readmission, "finished_at": "2026-12-02T00:00:00Z"})
}

#[tokio::test]
async fn invitations_say_how_they_ended() {
    let api = with_spaces().await;
    let carlos = || json!({"user_id": 7, "name": "Carlos Ruiz"});
    let show = async |invite: Value| {
        on_invites(&api, vec![invite]);
        let (code, stdout, stderr) = run_tty(&["spaces", "invites", "Familia", "--finished"], &api, "").await;
        assert_eq!(code, 0, "{stderr}");
        // Nobody can answer a request of an invitation that is over.
        assert!(!stdout.contains("quiere entrar"), "{stdout}");
        stdout
    };
    for (result, approved, readmission, expected) in [
        ("granted", carlos(), false, "Carlos Ruiz (@carlos) ya entró"),
        ("granted", carlos(), true, "recuperó el acceso"),
        ("expired", carlos(), false, "Normalmente podrás enviarle otra."),
        ("expired", Value::Null, false, "Se acabó el plazo"),
        ("cancelled", carlos(), false, "Si su Bento todavía no había respondido"),
        ("cancelled", carlos(), true, "sigue en el espacio"),
        ("cancelled", Value::Null, false, "La invitación se anuló."),
        ("keys_changed", carlos(), false, "tus dispositivos cambiaron"),
        ("keys_in_use", carlos(), true, "no necesitaba"),
        ("member_gone", carlos(), false, "ya no está en el espacio"),
        ("ended", carlos(), false, "otro de tus dispositivos"),
    ] {
        let user_id = approved["user_id"].clone();
        let stdout = show(finished(outcome(result, user_id, readmission), approved)).await;
        assert!(stdout.contains(expected), "{result}: {stdout}");
    }
    assert_eq!(
        api.calls("GET", "/spaces/spc_1/invites")[0]
            .param("include_finished")
            .as_deref(),
        Some("true")
    );

    // Without the flag nothing else is asked for.
    on_invites(&api, vec![invite(false, "k1")]);
    let (_, stdout, _) = run_tty(&["spaces", "invites", "Familia"], &api, "").await;
    assert!(stdout.contains("quiere entrar"), "{stdout}");
    let last = api.calls("GET", "/spaces/spc_1/invites").pop().unwrap();
    assert_eq!(last.param("include_finished"), None);
}

#[tokio::test]
async fn an_unknown_contact_is_not_a_stranger() {
    let api = with_spaces().await;
    let mut unknown = invite(false, "k1");
    unknown["requests"][0]["is_contact"] = Value::Null;
    on_invites(&api, vec![unknown]);
    let (_, stdout, _) = run_tty(&["spaces", "invites", "Familia"], &api, "").await;
    assert!(stdout.contains("no se sabe si está en tus contactos"), "{stdout}");
    assert!(!stdout.contains("no está en tus contactos"), "{stdout}");
}

#[tokio::test]
async fn cancelling_after_approving_is_asked_first() {
    let api = with_spaces().await;
    let path = "/spaces/spc_1/invites/inv_1";
    let carlos = || json!({"user_id": 7, "name": "Carlos Ruiz"});
    let approved = |introduced: bool| {
        let mut invite = invite(false, "k1");
        invite["state"] = json!("approved");
        invite["approved"] = carlos();
        if !introduced {
            invite["introduced"] = json!([]);
        }
        invite
    };
    api.on("GET", "/spaces/spc_1/members", one(json!({"items": [{"user_id": 1}]})));
    api.on(
        "DELETE",
        path,
        one(finished(outcome("cancelled", json!(7), false), carlos())),
    );
    let argv = ["spaces", "revoke", "Familia", "inv_1"];

    api.on("GET", path, one(approved(true)));
    let refused = api.cli(&["spaces", "revoke", "Familia", "inv_1", "--json"], "").await;
    assert_eq!(
        (refused.code, refused.error()["code"].clone()),
        (2, json!("confirmation_required"))
    );
    assert_eq!(refused.error()["details"]["approved"], carlos());
    assert_eq!(refused.error()["details"]["introduced"], true);
    let (code, _, stderr) = run_tty(&argv, &api, "n\n").await;
    assert_eq!(code, 1);
    assert!(stderr.contains("tampoco con otra invitación"), "{stderr}");
    assert!(api.calls("DELETE", path).is_empty());

    api.on("GET", path, one(approved(false)));
    let (code, stdout, stderr) = run_tty(&argv, &api, "s\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("Si su Bento todavía no ha respondido"), "{stderr}");
    assert!(stdout.contains("puedes enviarle otra invitación"), "{stdout}");
    let result = api
        .cli(&["spaces", "revoke", "Familia", "inv_1", "--yes", "--json"], "")
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(api.calls("DELETE", path).len(), 2);
}

#[tokio::test]
async fn cancelling_what_costs_nobody_their_place_asks_nothing() {
    let api = with_spaces().await;
    let path = "/spaces/spc_1/invites/inv_1";
    api.on(
        "GET",
        "/spaces/spc_1/members",
        one(json!({"items": [{"user_id": 1}, {"user_id": 7}]})),
    );
    api.on(
        "DELETE",
        path,
        one(finished(outcome("cancelled", Value::Null, false), Value::Null)),
    );
    // Nobody was let in yet.
    api.on("GET", path, one(invite(false, "k1")));
    let (code, stdout, stderr) = run_tty(&["spaces", "revoke", "Familia", "inv_1"], &api, "").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("el enlace ya no sirve"), "{stdout}");
    // A member who only gets their access back.
    let mut back = invite(true, "k1");
    back["state"] = json!("approved");
    back["approved"] = json!({"user_id": 7, "name": "Carlos Ruiz"});
    api.on("GET", path, one(back));
    let result = api.cli(&["spaces", "revoke", "Familia", "inv_1", "--json"], "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(api.calls("DELETE", path).len(), 2);
}

// Joining --------------------------------------------------------------------------------------

fn join(state: &str, error: Value) -> Value {
    json!({
        "id": "join_1", "state": state, "space_id": "spc_1", "space": {"name": "Familia", "color": "green"},
        "owner": {"name": "Ana"}, "created_at": "2026-12-01T00:00:00Z", "expires_at": "2999-01-01T00:00:00Z",
        "safety_emojis": EMOJIS, "readmission": false, "error": error
    })
}

#[tokio::test]
async fn join_wait_reports_every_state_until_the_download_ends() {
    let api = with_spaces().await;
    api.on("POST", "/spaces/joins", one(join("waiting_approval", Value::Null)));
    api.on(
        "GET",
        "/spaces/joins/join_1",
        vec![
            join("waiting_approval", Value::Null).into(),
            join("joining", Value::Null).into(),
            join("completed", Value::Null).into(),
        ],
    );
    let mut loading = space("spc_1", json!("Familia"));
    loading["bootstrap"] = json!({"done": 1, "total": 4});
    api.on(
        "GET",
        "/spaces",
        vec![
            json!({"items": [loading]}).into(),
            json!({"items": [space("spc_1", json!("Familia"))]}).into(),
        ],
    );
    // The link may come from stdin, out of the shell history.
    let result = api
        .cli(&["spaces", "join", "-", "--wait", "--json"], &format!("{LINK}\n"))
        .await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(api.calls("POST", "/spaces/joins")[0].json(), json!({"link": LINK}));
    let events: Vec<Value> = result
        .stderr
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let states: Vec<&str> = events
        .iter()
        .filter(|event| event["event"] == "space_join")
        .map(|event| event["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["waiting_approval", "joining", "completed"]);
    assert!(
        events
            .iter()
            .filter(|event| event["event"] == "space_join")
            .all(|event| event["readmission"] == false)
    );
    assert_eq!(events.last().unwrap()["progress"], json!({"done": 1, "total": 4}));
    assert_eq!(result.json()["state"], "completed");
}

#[tokio::test]
async fn someone_who_was_already_in_is_told_to_compare_the_emojis() {
    let api = with_spaces().await;
    let mut again = join("joining", Value::Null);
    again["readmission"] = json!(true);
    api.on("GET", "/spaces/joins", one(json!({"items": [again.clone()]})));
    api.on("POST", "/spaces/joins", one(again));
    let listed = api.cli(&["spaces", "joins"], "").await;
    assert!(
        listed.stdout.contains("Waiting to get access again"),
        "{}",
        listed.stdout
    );
    let asked = api.cli(&["spaces", "join", LINK], "").await;
    assert_eq!(asked.code, 0, "{}", asked.stderr);
    assert!(
        asked.stderr.contains("To give you access again, Ana"),
        "{}",
        asked.stderr
    );
}

#[tokio::test]
async fn a_join_that_fails_says_why_without_the_link() {
    let api = with_spaces().await;
    let error = json!({"code": "space_invite_revoked", "message": "x", "details": {}});
    api.on("POST", "/spaces/joins", one(join("rejected", error)));
    let result = api.cli(&["spaces", "join", LINK, "--wait", "--json"], "").await;
    assert_eq!(
        (result.code, result.error()["code"].clone()),
        (4, json!("space_invite_revoked"))
    );
    assert!(!result.stderr.contains("SECRETO"), "{}", result.stderr);
    api.on("POST", "/spaces/joins", one(join("expired", Value::Null)));
    let result = api.cli(&["spaces", "join", LINK, "--wait", "--json"], "").await;
    assert_eq!(result.error()["code"], "space_join_expired");
}

// Copy and move --------------------------------------------------------------------------------

#[tokio::test]
async fn a_move_returns_once_everything_is_copied() {
    let api = with_spaces().await;
    on_resolve(&api);
    api.on(
        "POST",
        "/spaces/transfer",
        one(json!({"transfer_id": "xfer_1", "accepted": 2})),
    );
    api.on(
        "GET",
        "/spaces/transfers/xfer_1",
        vec![
            transfer("running", 1, 0, json!([])).into(),
            transfer("running", 2, 0, json!([])).into(),
            transfer("completed", 2, 2, json!([])).into(),
        ],
    );
    let argv = [
        "spaces", "transfer", "--to", "Familia", "--move", "/a1.jpg", "/f1", "/a1.jpg", "--folder", "/f9", "--json",
    ];
    let result = api.cli(&argv, "").await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(result.json()["state"], "running");
    assert_eq!(
        api.calls("POST", "/spaces/transfer")[0].json(),
        json!({"asset_ids": ["a1"], "folder_ids": ["f1"], "target_space_id": "spc_1", "target_folder_id": "f9",
               "mode": "move"})
    );
    let resolved = api.calls("GET", "/drive/resolve");
    assert_eq!(resolved[0].param("space"), None);
    assert_eq!(resolved.last().unwrap().param("space").as_deref(), Some("spc_1"));
    assert_eq!(result.stderr.lines().count(), 2, "{}", result.stderr);
}

#[tokio::test]
async fn failed_files_are_reported_by_code() {
    let api = with_spaces().await;
    on_resolve(&api);
    let failures = json!([{"asset_id": "a1", "code": "disk_full"}, {"asset_id": "a2", "code": "raro"}]);
    api.on(
        "POST",
        "/spaces/transfer",
        one(json!({"transfer_id": "xfer_1", "accepted": 2})),
    );
    api.on(
        "GET",
        "/spaces/transfers/xfer_1",
        one(transfer("failed", 0, 0, failures)),
    );
    api.on(
        "POST",
        "/drive/paths",
        one(json!({"paths": {"a1": "/a1.jpg"}, "missing": ["a2"]})),
    );
    let argv = ["spaces", "transfer", "--to", "Familia", "/a1.jpg", "/a2.jpg"];
    let (code, stdout, stderr) = run_tty(&argv, &api, "").await;
    assert_eq!(code, 7, "{stderr}");
    assert!(stderr.contains("todas las personas de «Familia»"), "{stderr}");
    assert!(stdout.contains("✗ /a1.jpg: No hay espacio suficiente"), "{stdout}");
    assert!(stdout.contains("✗ id:a2: no se pudo copiar"), "{stdout}");
    assert!(stderr.contains("bento spaces transfers undo xfer_1"), "{stderr}");
}

#[tokio::test]
async fn transfers_that_make_no_sense_never_start() {
    let api = with_spaces().await;
    on_resolve(&api);
    let many: Vec<String> = (0..2_001).map(|index| format!("/a{index}.jpg")).collect();
    let mut too_many = vec!["spaces", "transfer", "--json", "--to", "Familia"];
    too_many.extend(many.iter().map(String::as_str));
    for argv in [
        &too_many[..],
        &[
            "spaces", "transfer", "--json", "--to", "Familia", "--space", "spc_1", "/a1.jpg",
        ],
        &["spaces", "transfer", "--json", "--to", "personal", "/a1.jpg"],
        &["spaces", "transfer", "--json", "--to", "Familia", "/"],
        &[
            "spaces",
            "transfer",
            "--json",
            "--to",
            "Familia",
            "--wait",
            "--no-wait",
            "/a1.jpg",
        ],
    ] {
        let result = api.cli(argv, "").await;
        assert_eq!((result.code, result.error()["code"].clone()), (2, json!("usage_error")));
    }
    assert!(api.calls("POST", "/spaces/transfer").is_empty());
}

#[tokio::test]
async fn a_transfer_can_be_undone_and_cancelled() {
    let api = with_spaces().await;
    api.on(
        "POST",
        "/spaces/transfers/xfer_1/undo",
        one(transfer("cancelled", 0, 0, json!([]))),
    );
    api.on(
        "DELETE",
        "/spaces/transfers/xfer_1",
        one(transfer("cancelled", 1, 1, json!([]))),
    );
    for command in ["undo", "cancel"] {
        let result = api.cli(&["spaces", "transfers", command, "xfer_1", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["state"], "cancelled");
    }
    assert!(api.calls("POST", "/trash/restore").is_empty());
}

// Texts ----------------------------------------------------------------------------------------

#[test]
fn every_error_code_of_the_contract_has_a_message() {
    let contract = include_str!("../../../../../../docs/api/shared-spaces-contract.md");
    let section = contract
        .split("## 12. Error codes")
        .nth(1)
        .and_then(|rest| rest.split("Mapped in").next())
        .unwrap();
    let codes: Vec<&str> = section.split('`').skip(1).step_by(2).collect();
    assert!(codes.len() > 30, "{codes:?}");
    for lang in ["es", "en"] {
        for code in &codes {
            assert!(crate::i18n::errors(lang).contains_key(code), "{lang}: {code}");
        }
    }
}
