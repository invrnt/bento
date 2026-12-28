//! The Telegram-first API (all but the 2FA login, in `api_telegram_2fa.rs`),
//! devices and space scoping APIs.

mod common;

use std::path::Path;

use base64::Engine as _;
use chrono::{TimeZone, Utc};
use serde_json::{Value, json};

use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FAKE_USER};
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_application::devices::telegram_device_model;
use bento_application::vault::DeviceIdentityStore;
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::security::DeviceIdentity;
use bento_http::qr::recovery_qr_matrix;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::settings::Settings;
use bento_ports::key_store::{DEVICE_IDENTITY, TELEGRAM_SESSION, VAULT_KEYRING};
use bento_ports::pairing::DeviceRepositoryPort;
use common::{App, Resp, exec_sql, fake_settings, migrated_local_settings, serial, sign_in};

const CARLOS: i64 = 777000002;

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// An app over `<root>/<name>` on the fake cloud `<root>/cloud` (or `backend`), migrated.
fn named_settings(root: &Path, name: &str, backend: &str) -> Settings {
    let settings = Settings {
        storage_backend: backend.to_string(),
        ..fake_settings(&root.join(name), &root.join("cloud"))
    };
    common::migrate(&settings);
    settings
}

/// A client that keeps every response body, to prove secrets never leave the backend.
struct Recorder {
    app: App,
    bodies: std::sync::Mutex<Vec<Vec<u8>>>,
}

impl Recorder {
    fn new(settings: Settings) -> Self {
        Self {
            app: App::new(settings),
            bodies: std::sync::Mutex::new(Vec::new()),
        }
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let response = self.app.request(method, &format!("/api{path}"), body).await;
        self.bodies.lock().unwrap().push(response.body.to_vec());
        response
    }

    async fn get(&self, path: &str) -> Resp {
        self.request("GET", path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Resp {
        self.request("POST", path, Some(body)).await
    }

    async fn secrets(&self) -> Vec<Vec<u8>> {
        let store = wiring::key_store(&self.app.settings).unwrap();
        let mut values = Vec::new();
        for name in [TELEGRAM_SESSION, VAULT_KEYRING, DEVICE_IDENTITY] {
            values.push(store.get(name).await.unwrap());
        }
        let mut found = Vec::new();
        for value in values.iter().flatten() {
            found.push(value.clone());
            let text = String::from_utf8_lossy(value).replace('"', " ");
            found.extend(
                text.split_whitespace()
                    .filter(|part| part.len() > 20)
                    .map(|part| part.as_bytes().to_vec()),
            );
        }
        if let Some(keyring) = &values[1] {
            let keyring = wiring::vault_crypto().keyring_from_bytes(keyring).unwrap();
            found.extend(keyring.keys.values().map(|key| b64url(key).into_bytes()));
        }
        found
    }

    async fn assert_no_secrets(&self) {
        let secrets = self.secrets().await;
        assert!(!secrets.is_empty());
        for body in self.bodies.lock().unwrap().iter() {
            for secret in &secrets {
                assert!(!contains(body, secret), "a secret reached a response");
            }
            assert!(!contains(body, b"qr_token"));
            assert!(!contains(&body.to_ascii_lowercase(), b"session"));
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

async fn sign_in_with_phone(api: &Recorder) {
    let phone = api
        .post("/account/login/phone", json!({"phone": "+57 300 000 0001"}))
        .await
        .expect(200);
    assert_eq!(phone["step"], "code_required");
    let code = api
        .post("/account/login/code", json!({"code": FAKE_LOGIN_CODE}))
        .await
        .expect(200);
    assert_eq!(code["step"], "authorized");
}

// Telegram first API --------------------------------------------------------------------------------------------------

#[tokio::test]
async fn account_qr_login_avatar_and_logout() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let api = Recorder::new(named_settings(dir.path(), "desk", "fake"));

    let signed_out = api.get("/account").await.expect(200);
    assert_eq!(
        signed_out,
        json!({
            "step": "signed_out",
            "account": null,
            "qr_url": null,
            "qr": null,
            "qr_expires_at": null,
            "password_hint": null,
            "error": null,
            "code_length": null,
            "code_delivery": null,
        })
    );
    assert_eq!(api.get("/account/avatar").await.code(), 404);

    let pending = api.post("/account/login/qr", json!({})).await.expect(200);
    assert_eq!(pending["step"], "qr_pending");
    assert!(pending["qr_url"].as_str().unwrap().starts_with("tg://login?token="));
    let rows = pending["qr"]["rows"].as_array().unwrap();
    assert_eq!(pending["qr"]["size"], rows.len());
    assert!(
        rows.iter()
            .all(|row| row.as_str().unwrap().chars().all(|bit| bit == '0' || bit == '1'))
    );
    assert!(pending["qr_expires_at"].is_string());
    let approved = api
        .post("/dev/fake-telegram/approve-login", json!({}))
        .await
        .expect(200);
    assert_eq!(approved, json!({"approved": 1}));

    let authorized = api.get("/account").await.expect(200);
    assert_eq!(authorized["step"], "authorized");
    assert_eq!(authorized["qr"], Value::Null);
    assert_eq!(
        authorized["account"],
        json!({
            "user_id": FAKE_USER.user_id,
            "display_name": "Ana Demo",
            "username": "anademo",
            "phone_masked": FAKE_USER.phone_masked,
            "premium": false,
        })
    );
    let avatar = api.get("/account/avatar").await;
    assert_eq!(avatar.code(), 200);
    assert_eq!(avatar.header("content-type").as_deref(), Some("image/jpeg"));
    api.assert_no_secrets().await;

    assert_eq!(
        api.post("/account/logout", json!({})).await.expect(200)["step"],
        "signed_out"
    );
    assert_eq!(api.get("/account").await.expect(200)["step"], "signed_out");
}

#[tokio::test]
async fn vault_create_recovery_kit_and_unlock_on_a_second_device() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let desk = Recorder::new(named_settings(dir.path(), "desk", "fake"));
    assert_eq!(desk.get("/vault").await.expect(200)["state"], "signed_out");
    assert_eq!(desk.post("/vault", json!({})).await.code(), 409); // not signed in
    sign_in_with_phone(&desk).await;
    assert_eq!(desk.get("/vault").await.expect(200)["state"], "no_vault");

    let created = desk.request("POST", "/vault", None).await;
    let body = created.expect(200);
    assert_eq!(created.header("cache-control").as_deref(), Some("no-store"));
    let code = body["recovery_code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 44);
    assert_eq!(
        body["recovery_qr"]["size"],
        body["recovery_qr"]["rows"].as_array().unwrap().len()
    );
    assert_eq!(body["vault"]["state"], "ready");
    assert_eq!(body["vault"]["devices_count"], 1);
    assert_eq!(body["vault"]["recovery_kit_saved"], false);
    assert_eq!(body["vault"]["usage"], json!({"files": 0, "bytes": 0}));
    let creation = &body["vault"]["creation"];
    assert_eq!(creation["state"], "done");
    assert_eq!(creation["error_code"], Value::Null);
    let steps: Vec<(String, String)> = creation["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (
                step["step"].as_str().unwrap().into(),
                step["state"].as_str().unwrap().into(),
            )
        })
        .collect();
    let expected: Vec<(String, String)> = ["files", "sync", "inbox", "header", "device"]
        .iter()
        .map(|step| (step.to_string(), "done".to_string()))
        .collect();
    assert_eq!(steps, expected);
    assert_eq!(desk.get("/vault").await.expect(200)["creation"]["state"], "done");
    desk.post("/vault", json!({}))
        .await
        .expect_error(409, "vault_already_exists");
    let status = desk.get("/vault").await.expect(200);
    assert!(!contains(desk.bodies.lock().unwrap().last().unwrap(), code.as_bytes()));
    assert_eq!(status["vault_id"], body["vault"]["vault_id"]);
    assert!(status["created_at"].is_string());

    // The last group alone is not a code; a valid code of another kit does not match.
    desk.post(
        "/vault/recovery-code/confirm",
        json!({"recovery_code": &code[code.len() - 4..]}),
    )
    .await
    .expect_error(400, "recovery_code_invalid");
    let other = bento_adapters::security::vault_crypto::VaultCrypto::default().generate_recovery_code();
    desk.post("/vault/recovery-code/confirm", json!({"recovery_code": other}))
        .await
        .expect_error(400, "recovery_code_mismatch");
    let confirmed = desk
        .post(
            "/vault/recovery-code/confirm",
            json!({"recovery_code": code.to_lowercase().replace('-', " ")}),
        )
        .await
        .expect(200);
    assert_eq!(confirmed["recovery_kit_saved"], true);
    let verify = |value: &str| desk.post("/vault/recovery-code/verify", json!({"recovery_code": value}));
    assert_eq!(verify(&code).await.expect(200), json!({"valid": true}));
    let rotated = desk.post("/vault/recovery-code", json!({})).await.expect(200);
    let new_code = rotated["recovery_code"].as_str().unwrap().to_string();
    assert_ne!(new_code, code);
    assert!(!rotated["recovery_qr"]["rows"].as_array().unwrap().is_empty());
    assert_eq!(verify(&code).await.expect(200), json!({"valid": false}));
    assert_eq!(verify("garbage").await.expect(200), json!({"valid": false}));
    desk.assert_no_secrets().await;

    let laptop = Recorder::new(named_settings(dir.path(), "laptop", "fake"));
    sign_in_with_phone(&laptop).await;
    let locked = laptop.get("/vault").await.expect(200);
    assert_eq!(locked["state"], "locked");
    assert_eq!(locked["vault_id"], status["vault_id"]);
    laptop
        .post("/vault/unlock", json!({"recovery_code": code}))
        .await
        .expect_error(400, "recovery_code_invalid");
    let unlocked = laptop
        .post("/vault/unlock", json!({"recovery_code": new_code}))
        .await
        .expect(200);
    assert_eq!(unlocked["state"], "bootstrapping");
    laptop.assert_no_secrets().await;
}

#[tokio::test]
async fn local_mode_and_missing_credentials() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let local = Recorder::new(named_settings(dir.path(), "local", "local"));
    assert_eq!(local.get("/vault").await.expect(200)["state"], "local_only");
    assert_eq!(local.get("/telegram/chats").await.error_code(), "storage_unavailable");

    // The real Telegram backend without build credentials (`Settings::default()` reads no environment).
    let no_build = Recorder::new(named_settings(dir.path(), "nobuild", "telegram"));
    no_build
        .post("/account/login/qr", json!({}))
        .await
        .expect_error(503, "telegram_not_available");
    assert_eq!(no_build.get("/account").await.error_code(), "telegram_not_available");
    assert_eq!(no_build.get("/vault").await.expect(200)["state"], "signed_out");
    // The library keeps working locally.
    no_build.app.upload("nota.txt", b"hola", "text/plain").await;
}

#[tokio::test]
async fn chats_import_and_share() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let api = Recorder::new(named_settings(dir.path(), "desk", "fake"));
    sign_in_with_phone(&api).await;
    api.post("/vault", json!({})).await.expect(200);

    let chats = common::items(&api.get("/telegram/chats").await.expect(200));
    assert_eq!(
        chats[0],
        json!({"id": FAKE_USER.user_id, "title": "Saved Messages", "kind": "saved"})
    );
    assert!(
        !chats
            .iter()
            .any(|chat| chat["title"].as_str().unwrap().starts_with("Bento"))
    );
    let carl = api
        .app
        .call("GET", "/api/telegram/chats")
        .query(&[("query", "carl")])
        .send()
        .await
        .expect(200);
    let titles: Vec<&str> = carl["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chat| chat["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Carlos Ruiz"]);

    let user = FAKE_USER.user_id.to_string();
    let media = api
        .app
        .call("GET", "/api/telegram/import/media")
        .query(&[("chat_id", &user)])
        .send()
        .await
        .expect(200);
    let names: Vec<&str> = media["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["filename"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["atardecer.jpg", "recibo-cafe.pdf"]);
    assert_eq!(media["next_cursor"], Value::Null);
    assert_eq!(
        common::keys(&media["items"][0]),
        ["date", "filename", "kind", "message_id", "size_bytes"]
    );
    let bad_kind = api
        .app
        .call("GET", "/api/telegram/import/media")
        .query(&[("chat_id", &user), ("kind", "sticker")])
        .send()
        .await;
    assert_eq!(bad_kind.code(), 400);
    let queued = api
        .post("/telegram/import", json!({"chat_id": FAKE_USER.user_id, "all": true}))
        .await
        .expect(200);
    assert_eq!(queued["queued"], 2);
    assert!(queued["job_id"].as_str().is_some_and(|id| !id.is_empty()));
    let selected = api
        .post(
            "/telegram/import",
            json!({"chat_id": FAKE_USER.user_id, "message_ids": [media["items"][1]["message_id"]]}),
        )
        .await
        .expect(200);
    assert_eq!(selected["queued"], 1);
    assert_eq!(
        api.post("/telegram/import", json!({"chat_id": FAKE_USER.user_id}))
            .await
            .code(),
        400
    );

    let upload = api.app.upload("informe.txt", b"informe anual", "text/plain").await;
    let shared = api
        .post(
            &format!("/assets/{}/share/telegram", upload["id"].as_str().unwrap()),
            json!({"chat_id": CARLOS, "caption": "Hola"}),
        )
        .await
        .expect(200);
    assert_eq!(shared, json!({"sent": true, "reused": false}));
    let again = api
        .post(
            &format!("/assets/{}/share/telegram", upload["id"].as_str().unwrap()),
            json!({"chat_id": CARLOS, "caption": "Hola", "version": "original"}),
        )
        .await
        .expect(200);
    assert_eq!(again, json!({"sent": true, "reused": true}));
    let unknown = api
        .post(
            &format!("/assets/{}/share/telegram", upload["id"].as_str().unwrap()),
            json!({"chat_id": CARLOS, "version": "light"}),
        )
        .await;
    assert_eq!(unknown.code(), 422);
    let missing = api
        .post("/assets/asset_missing/share/telegram", json!({"chat_id": CARLOS}))
        .await;
    assert_eq!(missing.code(), 404);
    let (_, messages) = FakeTelegramCloud::new(dir.path().join("cloud"))
        .read_chat(CARLOS, None)
        .unwrap();
    let message = messages.last().unwrap();
    assert_eq!(message.media.as_ref().unwrap().filename, "informe.txt");
    assert_eq!(message.text.as_deref(), Some("Hola"));
    api.assert_no_secrets().await;
}

// Devices API ---------------------------------------------------------------------------------------------------------

const DEVICE_KEYS: [&str; 10] = [
    "added_at",
    "current",
    "first_seen_at",
    "id",
    "introduced_by",
    "last_seen_at",
    "name",
    "needs_review",
    "platform",
    "removed_at",
];

/// `^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){8}$`
fn is_recovery_code(code: &str) -> bool {
    let groups: Vec<&str> = code.split('-').collect();
    groups.len() == 9
        && groups.iter().all(|group| {
            group.len() == 4
                && group
                    .chars()
                    .all(|c| c.is_ascii_digit() || (c.is_ascii_uppercase() && !matches!(c, 'I' | 'L' | 'O' | 'U')))
        })
}

async fn identity(settings: &Settings) -> DeviceIdentity {
    DeviceIdentityStore::new(wiring::key_store(settings).unwrap(), wiring::vault_crypto())
        .get()
        .await
        .unwrap()
}

/// A device row that reached the host through sync, written to the app's database.
async fn save_device(data_dir: &Path, device: &Device) {
    SQLiteDeviceRepository::new(common::catalog(data_dir))
        .save(device)
        .await
        .unwrap();
}

struct DevicesSetup {
    host: App,
    host_id: String,
    laptop: App,
    laptop_id: String,
    recovery_code: String,
}

/// The host app creates the vault; the laptop is another signed-in device of the account, known to the host.
async fn devices_setup(root: &Path) -> DevicesSetup {
    let cloud = root.join("cloud");
    let host = App::new(common::real_settings(&root.join("app"), &cloud));
    sign_in(&host).await;
    let created = host.post("/api/vault").await.expect(200);
    let recovery_code = created["recovery_code"].as_str().unwrap().to_string();
    let host_id = identity(&host.settings).await.device_id;

    let laptop = App::new(common::real_settings(&root.join("laptop"), &cloud));
    sign_in(&laptop).await;
    let laptop_identity = identity(&laptop.settings).await;
    let mut device = Device::new(
        laptop_identity.device_id.clone(),
        "laptop · Linux",
        DevicePlatform::Linux,
        b64url(&laptop_identity.public_key),
        Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
    );
    device.current = false;
    save_device(&root.join("app"), &device).await;
    DevicesSetup {
        host,
        host_id,
        laptop,
        laptop_id: laptop_identity.device_id,
        recovery_code,
    }
}

fn ids(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn list_and_rename_devices() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let setup = devices_setup(dir.path()).await;
    let client = &setup.host;
    let listed = client.get("/api/devices").await;
    let items = common::items(&listed.expect(200));
    assert_eq!(ids(&items), [setup.laptop_id.clone(), setup.host_id.clone()]);
    for item in &items {
        assert_eq!(common::keys(item), DEVICE_KEYS);
        assert_eq!(item["needs_review"], false);
        assert_eq!(item["introduced_by"], Value::Null);
    }
    let current: Vec<&Value> = items.iter().filter(|item| item["current"] == true).collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["id"], json!(setup.host_id));
    assert!(current[0]["last_seen_at"].is_string());
    assert_eq!(items[0]["removed_at"], Value::Null);
    assert_eq!(items[0]["platform"], "linux");

    let url = format!("/api/devices/{}", setup.laptop_id);
    let renamed = client.patch_json(&url, json!({"name": "  Portátil  de Ana "})).await;
    assert_eq!(renamed.expect(200)["name"], "Portátil de Ana");
    let long = "x".repeat(65);
    for name in ["   ", "\u{0007}bell", long.as_str()] {
        client
            .patch_json(&url, json!({"name": name}))
            .await
            .expect_error(400, "validation_failed");
    }
    assert_eq!(client.patch_json(&url, json!({})).await.code(), 422);
    client
        .patch_json("/api/devices/dev_missing", json!({"name": "x"}))
        .await
        .expect_error(404, "device_not_found");
    let text = listed.text() + &renamed.text();
    assert!(!text.contains(&setup.recovery_code) && !text.contains("public_key"));
}

#[tokio::test]
async fn remove_device_returns_a_new_recovery_kit_once() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let setup = devices_setup(dir.path()).await;
    let client = &setup.host;
    client
        .delete(&format!("/api/devices/{}", setup.host_id))
        .await
        .expect_error(409, "device_is_current");
    assert_eq!(client.delete("/api/devices/dev_missing").await.code(), 404);

    let body = client
        .delete(&format!("/api/devices/{}", setup.laptop_id))
        .await
        .expect(200);
    assert_eq!(
        common::keys(&body),
        [
            "device",
            "recovery_code",
            "recovery_qr",
            "removed_device_ids",
            "telegram_session_closed"
        ]
    );
    assert_eq!(body["removed_device_ids"], json!([setup.laptop_id]));
    assert_eq!(body["device"]["id"], json!(setup.laptop_id));
    assert!(body["device"]["removed_at"].is_string());
    assert_eq!(body["telegram_session_closed"], true);
    let code = body["recovery_code"].as_str().unwrap();
    assert!(is_recovery_code(code), "{code}");
    assert_ne!(code, setup.recovery_code);
    assert_eq!(
        body["recovery_qr"],
        serde_json::to_value(recovery_qr_matrix(code)).unwrap()
    );

    let active = common::items(&client.get("/api/devices").await.expect(200));
    assert_eq!(ids(&active), [setup.host_id.clone()]);
    let everything = common::items(
        &client
            .call("GET", "/api/devices")
            .query(&[("include_removed", "true")])
            .send()
            .await
            .expect(200),
    );
    let mut all = ids(&everything);
    all.sort();
    let mut expected = vec![setup.host_id.clone(), setup.laptop_id.clone()];
    expected.sort();
    assert_eq!(all, expected);
    assert!(!client.get("/api/devices").await.text().contains(code));
    client
        .patch_json(&format!("/api/devices/{}", setup.laptop_id), json!({"name": "x"}))
        .await
        .expect_error(409, "device_removed");

    // The laptop's Telegram session was closed by the host.
    assert_ne!(setup.laptop.get("/api/account").await.json()["step"], "authorized");
    let raw = wiring::key_store(&client.settings)
        .unwrap()
        .get(VAULT_KEYRING)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        wiring::vault_crypto().keyring_from_bytes(&raw).unwrap().current_epoch,
        2
    );
    assert!(telegram_device_model(&setup.laptop_id).starts_with("Bento ("));
}

#[tokio::test]
async fn removal_preview_exclusions_and_acknowledging_new_devices() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let setup = devices_setup(dir.path()).await;
    let stranger_settings = common::real_settings(&dir.path().join("stranger"), &dir.path().join("cloud"));
    let stranger = identity(&stranger_settings).await;
    let seen = Utc.with_ymd_and_hms(2026, 10, 2, 0, 0, 0).unwrap();
    let mut device = Device::new(
        stranger.device_id.clone(),
        "Tablet",
        DevicePlatform::Linux,
        b64url(&stranger.public_key),
        seen,
    );
    // A row that reached the host through another device's sync data.
    device.introduced_by = Some(setup.laptop_id.clone());
    device.first_seen_at = Some(seen);
    save_device(&dir.path().join("app"), &device).await;
    let client = &setup.host;

    let listed = common::items(&client.get("/api/devices").await.expect(200));
    let row = listed
        .iter()
        .find(|item| item["id"] == json!(stranger.device_id))
        .unwrap();
    assert_eq!(row["needs_review"], true);
    assert_eq!(row["introduced_by"], json!(setup.laptop_id));
    assert!(row["first_seen_at"].as_str().unwrap().starts_with("2026-10-02"));

    let preview = client
        .get(&format!("/api/devices/{}/removal-preview", setup.laptop_id))
        .await
        .expect(200);
    let recipients = ids(preview["recipients"].as_array().unwrap());
    assert_eq!(recipients[0], setup.host_id);
    let mut sorted = recipients.clone();
    sorted.sort();
    let mut expected = vec![setup.host_id.clone(), stranger.device_id.clone()];
    expected.sort();
    assert_eq!(sorted, expected);
    let own = client
        .get(&format!("/api/devices/{}/removal-preview", setup.host_id))
        .await;
    assert_eq!(own.error_code(), "device_is_current");
    assert_eq!(client.get("/api/devices/dev_missing/removal-preview").await.code(), 404);

    let url = format!("/api/devices/{}", setup.laptop_id);
    client
        .request("DELETE", &url, Some(json!({"exclude_device_ids": [setup.host_id]})))
        .await
        .expect_error(400, "device_exclusion_invalid");
    let removed = client
        .request(
            "DELETE",
            &url,
            Some(json!({"exclude_device_ids": [stranger.device_id]})),
        )
        .await
        .expect(200);
    assert_eq!(
        removed["removed_device_ids"],
        json!([setup.laptop_id, stranger.device_id])
    );

    let everything = common::items(
        &client
            .call("GET", "/api/devices")
            .query(&[("include_removed", "true")])
            .send()
            .await
            .expect(200),
    );
    let row = everything
        .iter()
        .find(|item| item["id"] == json!(stranger.device_id))
        .unwrap();
    assert!(row["removed_at"].is_string());
    assert_eq!(row["needs_review"], false);

    let acknowledged = client
        .post(&format!("/api/devices/{}/acknowledge", stranger.device_id))
        .await
        .expect(200);
    assert_eq!(acknowledged["id"], json!(stranger.device_id));
    assert_eq!(client.post("/api/devices/dev_missing/acknowledge").await.code(), 404);
}

// Space scoping API ---------------------------------------------------------------------------------------------------

const LISTING_ROUTES: [(&str, &[(&str, &str)]); 10] = [
    ("/api/drive/items", &[]),
    ("/api/drive/tree", &[]),
    ("/api/drive/quick-access", &[]),
    ("/api/photos/timeline", &[]),
    ("/api/photos/timeline/index", &[]),
    ("/api/photos/memories", &[("today", "2026-12-08")]),
    ("/api/photos/albums", &[]),
    ("/api/trash", &[]),
    ("/api/search", &[("q", "factura")]),
    ("/api/activity", &[]),
];
const ALL_SPACES_ROUTES: [&str; 2] = ["/api/search", "/api/activity"];

fn library(root: &Path) -> App {
    App::new(migrated_local_settings(&root.join("data")))
}

async fn listing(app: &App, path: &str, params: &[(&str, &str)], space: Option<&str>) -> Resp {
    let mut params = params.to_vec();
    if let Some(space) = space {
        params.push(("space", space));
    }
    app.call("GET", path).query(&params).send().await
}

#[tokio::test]
async fn listing_routes_accept_the_personal_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    for (path, params) in LISTING_ROUTES {
        assert_eq!(listing(&app, path, params, None).await.code(), 200, "{path}");
        assert_eq!(
            listing(&app, path, params, Some("personal")).await.code(),
            200,
            "{path}"
        );
    }
}

#[tokio::test]
async fn listing_routes_reject_an_unknown_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    for (path, params) in LISTING_ROUTES {
        let response = listing(&app, path, params, Some("spc_x")).await;
        assert_eq!(response.code(), 404, "{path}");
        let error = &response.json()["error"];
        assert_eq!(error["code"], "space_not_found", "{path}");
        assert_eq!(error["details"], json!({"space_id": "spc_x"}), "{path}");
        assert!(error["request_id"].as_str().is_some_and(|id| !id.is_empty()), "{path}");
    }
}

#[tokio::test]
async fn only_search_and_activity_accept_all_spaces() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    for (path, params) in LISTING_ROUTES {
        let response = listing(&app, path, params, Some("all")).await;
        if ALL_SPACES_ROUTES.contains(&path) {
            assert_eq!(response.code(), 200, "{path}");
            // With only the personal space mounted, `all` is the personal space.
            assert_eq!(
                response.json(),
                listing(&app, path, params, None).await.json(),
                "{path}"
            );
        } else {
            response.expect_error(404, "space_not_found");
        }
    }
}

#[tokio::test]
async fn creating_routes_reject_an_unknown_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    let upload = app
        .call("POST", "/api/assets/upload")
        .multipart(&[
            common::Part::file("file", "nota.txt", "text/plain", b"hola"),
            common::Part::text("space_id", "spc_x"),
        ])
        .send()
        .await;
    let responses = [
        ("upload", upload),
        (
            "folder",
            app.post_json("/api/drive/folders", json!({"name": "Docs", "space_id": "spc_x"}))
                .await,
        ),
        (
            "album",
            app.post_json("/api/photos/albums", json!({"title": "Viaje", "space_id": "spc_x"}))
                .await,
        ),
        (
            "android_import",
            app.post_json(
                "/api/android/imports",
                json!({"items": [{"fd_handle": 1}], "space_id": "spc_x"}),
            )
            .await,
        ),
        (
            "telegram_import",
            app.post_json(
                "/api/telegram/import",
                json!({"chat_id": 1, "all": true, "space_id": "spc_x"}),
            )
            .await,
        ),
        (
            "backup_source",
            app.post_json(
                "/api/backup/sources",
                json!({"path": std::env::temp_dir(), "space_id": "spc_x"}),
            )
            .await,
        ),
    ];
    for (name, response) in responses {
        assert_eq!(response.code(), 404, "{name}: {}", response.text());
        assert_eq!(response.error_code(), "space_not_found", "{name}");
    }
    assert_eq!(app.get("/api/drive/items").await.expect(200)["items"], json!([])); // nothing was created
    assert_eq!(app.get("/api/photos/albums").await.expect(200)["items"], json!([]));
}

#[tokio::test]
async fn dtos_carry_the_personal_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    let folder = app
        .post_json("/api/drive/folders", json!({"name": "Docs", "space_id": "personal"}))
        .await
        .expect(200);
    assert_eq!(folder["space_id"], "personal");
    let folder_id = folder["id"].as_str().unwrap();
    let child = app
        .post_json(
            "/api/drive/folders",
            json!({"name": "2026", "parent_id": folder_id, "space_id": "personal"}),
        )
        .await
        .expect(200);
    assert_eq!(child["space_id"], "personal");
    let upload = app
        .call("POST", "/api/assets/upload")
        .multipart(&[
            common::Part::file("file", "factura.txt", "text/plain", b"factura de luz"),
            common::Part::text("folder_id", folder_id),
            common::Part::text("space_id", "personal"),
        ])
        .send()
        .await
        .expect(200);
    assert_eq!(upload["space_id"], "personal");
    let asset_id = upload["id"].as_str().unwrap();
    assert_eq!(
        app.get(&format!("/api/assets/{asset_id}")).await.expect(200)["space_id"],
        "personal"
    );

    let album = app
        .post_json("/api/photos/albums", json!({"title": "Viaje", "space_id": "personal"}))
        .await
        .expect(200);
    assert_eq!(album["space_id"], "personal");
    assert_eq!(
        app.get("/api/photos/albums").await.expect(200)["items"][0]["space_id"],
        "personal"
    );

    let items = app
        .call("GET", "/api/drive/items")
        .query(&[("folder_id", folder_id), ("space", "personal")])
        .send()
        .await
        .expect(200);
    for item in items["items"].as_array().unwrap() {
        match item["type"].as_str().unwrap() {
            "folder" => assert_eq!(item["folder"]["space_id"], "personal"),
            "asset" => assert_eq!(item["asset"]["space_id"], "personal"),
            other => panic!("unexpected item type {other}"),
        }
    }
    assert_eq!(items["items"].as_array().unwrap().len(), 2);

    let source_dir = dir.path().join("Imágenes");
    std::fs::create_dir(&source_dir).unwrap();
    let source = app
        .post_json(
            "/api/backup/sources",
            json!({"path": source_dir.to_string_lossy(), "space_id": "personal"}),
        )
        .await
        .expect(200);
    assert_eq!(source["space_id"], "personal");
    let source_url = format!("/api/backup/sources/{}", source["id"].as_str().unwrap());
    app.patch_json(&source_url, json!({"enabled": false, "space_id": "spc_x"}))
        .await
        .expect_error(404, "space_not_found");
    let patched = app
        .patch_json(&source_url, json!({"enabled": false, "space_id": "personal"}))
        .await
        .expect(200);
    assert_eq!(patched["space_id"], "personal");
    assert_eq!(
        app.get("/api/backup/sources").await.expect(200)["items"][0]["space_id"],
        "personal"
    );
}

#[tokio::test]
async fn a_parent_in_another_space_is_a_space_mismatch() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    let parent = app
        .post_json("/api/drive/folders", json!({"name": "Familia"}))
        .await
        .expect(200);
    let parent_id = parent["id"].as_str().unwrap();
    // As if it lived in a shared space.
    exec_sql(
        &dir.path().join("data"),
        &format!("UPDATE folders SET space_id = 'spc_family' WHERE id = '{parent_id}';"),
    );

    let folder = app
        .post_json(
            "/api/drive/folders",
            json!({"name": "Fotos", "parent_id": parent_id, "space_id": "personal"}),
        )
        .await;
    let body = folder.expect_error(400, "space_mismatch");
    assert_eq!(
        body["error"]["details"],
        json!({"space_id": "personal", "parent_space_id": "spc_family"})
    );

    let upload = app
        .call("POST", "/api/assets/upload")
        .multipart(&[
            common::Part::file("file", "nota.txt", "text/plain", b"hola"),
            common::Part::text("folder_id", parent_id),
            common::Part::text("space_id", "personal"),
        ])
        .send()
        .await;
    upload.expect_error(400, "space_mismatch");
}

#[tokio::test]
async fn sync_status_lists_the_personal_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = library(dir.path());
    let body = app.get("/api/sync/status").await.expect(200);
    assert_eq!(
        body["spaces"],
        json!([{
            "space_id": "personal",
            "state": body["state"],
            "pending_ops": body["pending_ops"],
            "last_pull_at": body["last_pull_at"],
            "bootstrap": body["bootstrap"],
            "error": body["error"],
        }])
    );
}
