//! The guided flows on a simulated terminal (prompts,
//! confirmations, recovery kit, backups), in Spanish, against the canned-answer `FakeApi`.

use serde_json::{Value, json};

use crate::app::{RunOptions, run};
use crate::commands::test_support::{FakeApi, Responder};
use crate::output::{SharedBuffer, Streams};

/// Runs the CLI with every stream a terminal and `answers` typed on stdin; `(code, stdout, stderr)`.
async fn run_tty(args: &[&str], api: &FakeApi, answers: &str) -> (i32, String, String) {
    let stdout = SharedBuffer::new();
    let stderr = SharedBuffer::new();
    let streams = Streams {
        stdout: Box::new(stdout.clone()),
        stderr: Box::new(stderr.clone()),
        stdin: Box::new(std::io::Cursor::new(answers.as_bytes().to_vec())),
        stdout_tty: true,
        stderr_tty: true,
        stdin_tty: true,
    };
    let mut argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    argv.extend(["--lang".to_string(), "es".to_string()]);
    let code = run(
        argv,
        RunOptions {
            streams: Some(streams),
            environ: Some(api.env(&[("NO_COLOR", "1")])),
            ..RunOptions::default()
        },
    )
    .await;
    (code, stdout.contents(), stderr.contents())
}

fn one(value: Value) -> Vec<Responder> {
    vec![value.into()]
}

fn vault(state: &str) -> Value {
    json!({
        "state": state, "vault_id": null, "created_at": null, "recovery_kit_saved": false, "devices_count": 1,
        "usage": {"files": 0, "bytes": 0}, "other_vaults": 0
    })
}

fn ready() -> Value {
    json!({
        "state": "ready", "vault_id": "vlt_1", "created_at": null, "recovery_kit_saved": true, "devices_count": 1,
        "usage": {"files": 0, "bytes": 0}, "other_vaults": 0
    })
}

/// A status API (health, version, an authorized account, sync status and activity).
fn status_api(api: &FakeApi) {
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
    api.on(
        "GET",
        "/account",
        one(json!({
            "step": "authorized",
            "account": {"user_id": 1, "display_name": "Ana", "username": "ana", "phone_masked": "+57 ••• 12",
                        "premium": false},
            "qr_url": null, "qr": null, "qr_expires_at": null, "password_hint": null, "error": null
        })),
    );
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

#[tokio::test]
async fn setup_creates_the_vault_confirms_the_kit_and_offers_backups() {
    let api = FakeApi::start().await;
    status_api(&api);
    api.on("GET", "/vault", vec![vault("no_vault").into(), ready().into()]);
    let mut unsaved = ready();
    unsaved["recovery_kit_saved"] = json!(false);
    api.on(
        "POST",
        "/vault",
        one(json!({"vault": unsaved, "recovery_code": "ABCD-EFGH-JKLM", "recovery_qr": {"size": 1, "rows": ["1"]}})),
    );
    api.on("POST", "/vault/recovery-code/confirm", one(ready()));
    api.on("GET", "/backup/sources", one(json!({"items": []})));
    api.on(
        "GET",
        "/backup/suggestions",
        one(json!({"items": [
            {"path": "/home/ana/Imágenes", "label": "Imágenes", "kind": "pictures"},
            {"path": "/home/ana/Descargas", "label": "Descargas", "kind": "downloads"},
        ]})),
    );
    api.on(
        "POST",
        "/backup/sources",
        vec![FakeApi::func(|request| {
            let mut created = request.json();
            created["id"] = json!("src_1");
            created.into()
        })],
    );
    // create? (Enter = yes) · last group: wrong, then right · back up Imágenes: s · Descargas: n
    let (code, stdout, stderr) = run_tty(&["setup"], &api, "\nXXXX\njklm\ns\nn\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("ABCD-EFGH-JKLM"), "{stdout}");
    assert!(stdout.contains("no se volverá a mostrar"), "{stdout}");
    assert!(stderr.contains("No coincide"), "{stderr}");
    assert_eq!(
        api.calls("POST", "/vault/recovery-code/confirm")[0].json(),
        json!({"last_group": "JKLM"})
    );
    let created: Vec<Value> = api
        .calls("POST", "/backup/sources")
        .iter()
        .map(|request| request.json())
        .collect();
    assert_eq!(created, [json!({"path": "/home/ana/Imágenes", "label": "Imágenes"})]);
    assert!(stdout.contains("Tu nube Bento está lista"), "{stdout}");
}

#[tokio::test]
async fn setup_on_a_locked_device_joins_with_a_typed_code() {
    let api = FakeApi::start().await;
    status_api(&api);
    api.on(
        "GET",
        "/vault",
        vec![vault("locked").into(), vault("locked").into(), ready().into()],
    );
    let guest = json!({"role": "guest", "code": null, "link": null, "qr": null});
    api.on("POST", "/pairing/join", one(pairing("connected", guest.clone())));
    api.on("GET", "/pairing/pair_1", one(pairing("completed", guest)));
    api.on("GET", "/backup/sources", one(json!({"items": []})));
    api.on("GET", "/backup/suggestions", one(json!({"items": []})));
    let (code, stdout, stderr) = run_tty(&["setup"], &api, "4\n1\nK7Q2-MXR9-T4WA\n").await;
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("1) Tengo un código"), "{stdout}");
    assert_eq!(
        api.calls("POST", "/pairing/join")[0].json(),
        json!({"code": "K7Q2-MXR9-T4WA"})
    );
}

#[tokio::test]
async fn host_rejects_when_the_emojis_do_not_match() {
    let api = FakeApi::start().await;
    api.on("POST", "/pairing/host", one(pairing("waiting", json!({}))));
    api.on(
        "GET",
        "/pairing/pair_1",
        one(pairing(
            "awaiting_approval",
            json!({"peer": {"device_name": "Raro", "platform": "linux"}, "sas": ["🐙", "🌵", "🎈", "🚀"]}),
        )),
    );
    api.on(
        "POST",
        "/pairing/pair_1/reject",
        one(pairing(
            "rejected",
            json!({"error": {"code": "pairing_rejected", "message": "rejected"}}),
        )),
    );
    let (code, _stdout, stderr) = run_tty(&["pair", "--wait"], &api, "n\n").await;
    assert_eq!(code, 4, "{stderr}");
    assert!(stderr.contains("¿Coinciden los emojis?"), "{stderr}");
    assert!(api.calls("POST", "/pairing/pair_1/approve").is_empty());
}

#[tokio::test]
async fn trash_empty_asks_on_a_terminal() {
    let api = FakeApi::start().await;
    api.on("POST", "/trash/empty", one(json!({"purged": 3, "deferred": []})));
    let (declined, _, _) = run_tty(&["trash", "empty"], &api, "\n").await;
    assert_eq!(declined, 1);
    assert!(api.calls("POST", "/trash/empty").is_empty());
    let (accepted, stdout, stderr) = run_tty(&["trash", "empty"], &api, "s\n").await;
    assert_eq!(accepted, 0, "{stderr}");
    assert!(stdout.contains("Eliminados para siempre: 3"), "{stdout}");
}
