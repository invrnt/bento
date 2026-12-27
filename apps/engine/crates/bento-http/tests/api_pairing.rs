//! The pairing HTTP endpoints across two in-process apps (host and
//! guest) on one fake Telegram cloud and an in-process relay double.
//!
//! A composition-root wiring test is left out: it checked internal app state
//! (`pairing_components`) that the app does not expose.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use bento_adapters::security::VaultCrypto;
use bento_application::vault::DeviceIdentityStore;
use bento_domain::vault::VaultHeader;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::runtime::get_telegram_runtime;
use bento_infrastructure::settings::Settings;
use bento_ports::key_store::VAULT_KEYRING;
use common::{App, Resp, create_vault, fake_settings, local_settings, serial, sign_in};

const SITE: &str = "https://bento.example";

// Relay double ---------------------------------------------------------------------------------------------------

type Outbox = mpsc::UnboundedSender<Message>;

struct Room {
    opener: String,
    sockets: HashMap<String, Outbox>,
    burned: bool,
    guest_joined: bool,
}

type Rooms = Arc<Mutex<HashMap<String, Room>>>;

/// In-process relay following `docs/api/pairing-relay-contract.md`, with `GET /v1/health` on
/// the same port. `supports_mode: false` behaves like a relay older than the `mode` parameter (ignores it).
struct RelayDouble {
    url: String,
    server: JoinHandle<()>,
}

impl RelayDouble {
    async fn start(supports_mode: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let rooms: Rooms = Arc::new(Mutex::new(HashMap::new()));
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(relay_connection(stream, Arc::clone(&rooms), supports_mode));
            }
        });
        Self { url, server }
    }
}

impl Drop for RelayDouble {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn control(value: Value) -> Message {
    Message::text(value.to_string())
}

fn close_frame(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_owned().into(),
    }))
}

/// Marks the room burned and tells every socket (but the initiator) that the peer left.
fn burn(room: &mut Room, initiator: Option<&str>) {
    if room.burned {
        return;
    }
    room.burned = true;
    for (role, outbox) in room.sockets.drain() {
        if Some(role.as_str()) != initiator {
            let _ = outbox.send(control(json!({"type": "peer_left"})));
        }
        let _ = outbox.send(control(json!({"type": "closed", "reason": "burned"})));
        let _ = outbox.send(close_frame(1000, "burned"));
    }
}

async fn relay_connection(stream: TcpStream, rooms: Rooms, supports_mode: bool) {
    use tokio::io::AsyncWriteExt as _;

    let mut head = [0u8; 512];
    let Ok(read) = stream.peek(&mut head).await else {
        return;
    };
    if head[..read].starts_with(b"GET /v1/health") {
        let body = r#"{"ok":true,"version":"0.0.0-double"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = stream;
        let mut sink = [0u8; 2048];
        let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut sink).await;
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        return;
    }

    let path = Arc::new(Mutex::new(String::new()));
    let seen = Arc::clone(&path);
    let callback = move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        *seen.lock().unwrap() = request.uri().to_string();
        Ok(response)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
        return;
    };
    let uri = path.lock().unwrap().clone();
    let (nameplate, query) = uri.trim_start_matches("/v1/rooms/").split_once('?').unwrap_or(("", ""));
    let nameplate = nameplate.to_owned();
    let params: HashMap<&str, &str> = query.split('&').filter_map(|pair| pair.split_once('=')).collect();
    let role = params.get("role").copied().unwrap_or("").to_owned();
    let default_mode = if role == "host" { "open" } else { "join" };
    let mode = if supports_mode {
        params.get("mode").copied().unwrap_or(default_mode)
    } else {
        default_mode
    }
    .to_owned();

    let (mut sink, mut source) = socket.split();
    let (outbox, mut outbox_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = outbox_rx.recv().await {
            let closing = matches!(message, Message::Close(_));
            if sink.send(message).await.is_err() || closing {
                break;
            }
        }
    });
    let welcome = control(json!({"type": "welcome", "role": role, "expires_at": "2030-01-01T00:00:00.000Z"}));
    let rejected: Option<&str> = {
        let mut rooms = rooms.lock().unwrap();
        if mode == "open" {
            if rooms.contains_key(&nameplate) {
                Some("nameplate_taken")
            } else {
                let _ = outbox.send(welcome);
                rooms.insert(
                    nameplate.clone(),
                    Room {
                        opener: role.clone(),
                        sockets: HashMap::from([(role.clone(), outbox.clone())]),
                        burned: false,
                        guest_joined: false,
                    },
                );
                None
            }
        } else {
            match rooms.get_mut(&nameplate) {
                None => Some("room_not_found"),
                Some(room) if room.opener == role => Some("room_not_found"),
                Some(room) if room.burned => Some(if room.guest_joined {
                    "room_full"
                } else {
                    "room_not_found"
                }),
                Some(room) if room.guest_joined => Some("room_full"),
                Some(room) => match room.sockets.get(&room.opener).cloned() {
                    None => {
                        burn(room, None);
                        Some("room_not_found")
                    }
                    Some(opener) => {
                        room.guest_joined = true;
                        room.sockets.insert(role.clone(), outbox.clone());
                        let _ = outbox.send(welcome);
                        let _ = outbox.send(control(json!({"type": "peer_joined"})));
                        let _ = opener.send(control(json!({"type": "peer_joined"})));
                        None
                    }
                },
            }
        }
    };
    if let Some(code) = rejected {
        let _ = outbox.send(control(json!({"type": "error", "code": code})));
        let _ = outbox.send(close_frame(4001, code));
        drop(outbox);
        let _ = writer.await;
        return;
    }

    let peer_role = if role == "host" { "guest" } else { "host" };
    while let Some(Ok(message)) = source.next().await {
        let mut rooms = rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(&nameplate) else {
            break;
        };
        if room.burned {
            break;
        }
        match message {
            Message::Binary(data) => match room.sockets.get(peer_role) {
                Some(peer) => {
                    let _ = peer.send(Message::Binary(data));
                }
                None => {
                    let _ = outbox.send(control(json!({"type": "error", "code": "protocol"})));
                    let _ = outbox.send(close_frame(4001, "protocol"));
                    burn(room, Some(&role));
                    break;
                }
            },
            Message::Text(text) => {
                if serde_json::from_str::<Value>(text.as_str()).ok() != Some(json!({"type": "close"})) {
                    let _ = outbox.send(control(json!({"type": "error", "code": "protocol"})));
                    let _ = outbox.send(close_frame(4001, "protocol"));
                }
                burn(room, Some(&role));
                break;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    {
        let mut rooms = rooms.lock().unwrap();
        if let Some(room) = rooms.get_mut(&nameplate)
            && room
                .sockets
                .get(&role)
                .is_some_and(|socket| socket.same_channel(&outbox))
        {
            burn(room, None);
        }
    }
    drop(outbox);
    let _ = writer.await;
}

// Apps -----------------------------------------------------------------------------------------------------------

/// A migrated fake-backend app over `<root>/<name>`, sharing `<root>/cloud`.
fn pairing_settings(root: &Path, name: &str, relay_url: &str, site_url: &str, device_name: Option<&str>) -> Settings {
    let base = fake_settings(&root.join(name), &root.join("cloud"));
    let settings = Settings {
        relay_url: relay_url.to_string(),
        public_site_url: site_url.to_string(),
        device_name: device_name.map(str::to_string).unwrap_or(base.device_name.clone()),
        ..base
    };
    common::migrate(&settings);
    settings
}

/// A fresh app over `<root>/<name>`, optionally signed in over HTTP. Apps built here are used
/// one after another, each from fresh process caches.
async fn real_client(root: &Path, name: &str, relay_url: &str, site_url: &str, signed_in: bool) -> App {
    common::fresh_runtime();
    let app = App::new(pairing_settings(root, name, relay_url, site_url, None));
    if signed_in {
        sign_in(&app).await;
    }
    app
}

/// The host signed in with a vault of its own, the guest new to it, both served side by side.
async fn pair_apps(root: &Path, relay_url: &str, guest_signed_in: bool) -> (App, App) {
    let host = App::new(pairing_settings(
        root,
        "host-app",
        relay_url,
        SITE,
        Some("host · Linux"),
    ));
    sign_in(&host).await;
    create_vault(&host).await;
    let guest = App::new(pairing_settings(
        root,
        "guest-app",
        relay_url,
        SITE,
        Some("guest · Linux"),
    ));
    if guest_signed_in {
        sign_in(&guest).await;
    }
    (host, guest)
}

/// Keeps every response body so the test can assert that no secret ever leaves the API.
struct Recorder<'a> {
    app: &'a App,
    bodies: Mutex<Vec<String>>,
}

const TERMINAL: [&str; 5] = ["completed", "rejected", "failed", "expired", "cancelled"];

impl<'a> Recorder<'a> {
    fn new(app: &'a App) -> Self {
        Self {
            app,
            bodies: Mutex::new(Vec::new()),
        }
    }

    async fn call_with(&self, method: &str, path: &str, body: Option<Value>, status: u16) -> Value {
        let response = self.app.request(method, path, body).await;
        self.bodies.lock().unwrap().push(response.text());
        assert_eq!(response.code(), status, "{method} {path}: {}", response.text());
        response.json()
    }

    async fn call(&self, method: &str, path: &str) -> Value {
        self.call_with(method, path, None, 200).await
    }

    async fn until(&self, pairing_id: &str, states: &[&str]) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let body = self.call("GET", &format!("/api/pairing/{pairing_id}")).await;
            let state = body["state"].as_str().unwrap_or_default().to_string();
            if states.contains(&state.as_str()) {
                return body;
            }
            assert!(!TERMINAL.contains(&state.as_str()), "{body}");
            assert!(
                Instant::now() < deadline,
                "timed out waiting for pairing {pairing_id} in {states:?}: {body}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The vault keys in an app's key store.
async fn vault_keys(settings: &Settings) -> BTreeMap<i64, Vec<u8>> {
    let raw = wiring::key_store(settings).unwrap().get(VAULT_KEYRING).await.unwrap();
    let raw = raw.expect("a vault keyring");
    wiring::vault_crypto().keyring_from_bytes(&raw).unwrap().keys
}

/// Each app's device private key and vault keys, as they would appear in a body (base64url or hex).
async fn secrets(settings: &[&Settings]) -> Vec<String> {
    let mut values = Vec::new();
    for item in settings {
        let store = wiring::key_store(item).unwrap();
        let identity = DeviceIdentityStore::new(store.clone(), wiring::vault_crypto())
            .get()
            .await
            .unwrap();
        let mut raw: Vec<Vec<u8>> = vec![identity.private_key.clone()];
        if store.get(VAULT_KEYRING).await.unwrap().is_some() {
            raw.extend(vault_keys(item).await.into_values());
        }
        for secret in raw {
            values.push(b64url(&secret));
            values.push(hex::encode(&secret));
        }
    }
    values
}

fn assert_no_secrets(bodies: &[String], secrets: &[String]) {
    let text = bodies.join("\n");
    assert!(!secrets.is_empty());
    for secret in secrets {
        assert!(!text.contains(secret.as_str()), "a secret reached a response");
    }
    assert!(!text.contains("tg://login"));
    assert!(!text.contains("login_token") && !text.contains("sealed_keyring") && !text.contains("private"));
}

/// The guest is signed in to the host's account and holds the host's vault keys.
async fn assert_joined(host: &Recorder<'_>, guest: &Recorder<'_>) {
    assert_eq!(guest.call("GET", "/api/account").await["step"], "authorized");
    let host_vault = host.call("GET", "/api/vault").await;
    let guest_vault = guest.call("GET", "/api/vault").await;
    assert!(
        ["bootstrapping", "ready"].contains(&guest_vault["state"].as_str().unwrap_or_default()),
        "{guest_vault}"
    );
    assert_eq!(guest_vault["vault_id"], host_vault["vault_id"]);
    assert_eq!(
        vault_keys(&guest.app.settings).await,
        vault_keys(&host.app.settings).await
    );
}

/// `[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}`
fn is_pairing_code(code: &str) -> bool {
    const ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let groups: Vec<&str> = code.split('-').collect();
    groups.len() == 3
        && groups
            .iter()
            .all(|group| group.len() == 4 && group.chars().all(|c| ALPHABET.contains(c)))
}

fn assert_qr(view: &Value) {
    let size = view["qr"]["size"].as_u64().unwrap();
    assert_eq!(size as usize, view["qr"]["rows"].as_array().unwrap().len());
    assert!(size > 20);
}

async fn device_names(host: &Recorder<'_>) -> BTreeSet<String> {
    common::items(&host.call("GET", "/api/devices").await)
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect()
}

fn names(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn assert_error(response: &Resp, status: u16, code: &str) {
    assert_eq!(response.code(), status, "{}", response.text());
    assert_eq!(response.error_code(), code, "{}", response.text());
}

// Tests ----------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_pairing_over_http() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start(true).await;
    let (host_app, guest_app) = pair_apps(dir.path(), &relay.url, false).await;
    let (hosting, joining) = (Recorder::new(&host_app), Recorder::new(&guest_app));

    let hosted = hosting.call("POST", "/api/pairing/host").await;
    assert_eq!(hosted["role"], "host");
    assert_eq!(hosted["transport"], "relay");
    assert_eq!(hosted["state"], "waiting");
    let code = hosted["code"].as_str().unwrap().to_string();
    assert!(is_pairing_code(&code), "{code}");
    // A configured public site makes the https App Link the pairing link (and QR payload).
    assert_eq!(hosted["link"], json!(format!("{SITE}/join#v=1&c={code}")));
    assert_eq!(hosted["web_link"], hosted["link"]);
    assert_qr(&hosted);
    assert!(hosted["sas"].is_null() && hosted["peer"].is_null() && hosted["error"].is_null());
    assert!(hosted["telegram_qr"].is_null() && hosted["expires_at"].as_str().is_some_and(|value| !value.is_empty()));
    let host_id = hosted["id"].as_str().unwrap().to_string();

    let joined = joining
        .call_with(
            "POST",
            "/api/pairing/join",
            Some(json!({"code": hosted["web_link"]})),
            200,
        )
        .await;
    assert_eq!(joined["role"], "guest");
    assert!(joined["code"].is_null() && joined["link"].is_null() && joined["qr"].is_null());
    let guest_id = joined["id"].as_str().unwrap().to_string();

    let host_waiting = hosting.until(&host_id, &["awaiting_approval"]).await;
    let guest_waiting = joining.until(&guest_id, &["awaiting_approval"]).await;
    assert_eq!(host_waiting["sas"], guest_waiting["sas"]);
    assert_eq!(host_waiting["sas"].as_array().unwrap().len(), 4);
    assert!(guest_waiting["vault"].is_null());
    let refused = joining
        .call_with("POST", &format!("/api/pairing/{guest_id}/confirm"), None, 409)
        .await;
    assert_eq!(
        refused["error"]["code"], "pairing_state_conflict",
        "relay guests are authenticated by the code"
    );
    assert_eq!(
        host_waiting["peer"],
        json!({"device_name": "guest · Linux", "platform": std::env::consts::OS})
    );
    assert_eq!(
        host_waiting["code"],
        json!(code),
        "the host keeps showing its live code"
    );

    let approving = hosting.call("POST", &format!("/api/pairing/{host_id}/approve")).await;
    assert_eq!(approving["state"], "approving");
    let completed = hosting.until(&host_id, &["completed"]).await;
    assert!(completed["code"].is_null() && completed["qr"].is_null() && completed["sas"].is_null());
    let guest_done = joining.until(&guest_id, &["completed"]).await;
    assert!(guest_done["error"].is_null());

    hosting
        .call_with("POST", &format!("/api/pairing/{host_id}/approve"), None, 409)
        .await;
    assert_eq!(
        hosting.call("DELETE", &format!("/api/pairing/{host_id}")).await["state"],
        "completed"
    );
    assert_eq!(device_names(&hosting).await, names(&["host · Linux", "guest · Linux"]));
    assert_joined(&hosting, &joining).await; // the host signed the guest in
    let bodies = [hosting.bodies(), joining.bodies()].concat();
    assert_no_secrets(&bodies, &secrets(&[&host_app.settings, &guest_app.settings]).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reverse_relay_pairing_over_http() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start(true).await;
    let (host_app, guest_app) = pair_apps(dir.path(), &relay.url, false).await;
    let (hosting, showing) = (Recorder::new(&host_app), Recorder::new(&guest_app));

    let shown = showing.call("POST", "/api/pairing/show-code").await;
    assert_eq!(shown["role"], "guest");
    assert_eq!(shown["transport"], "relay");
    assert_eq!(shown["state"], "waiting");
    let code = shown["code"].as_str().unwrap().to_string();
    assert!(is_pairing_code(&code), "{code}");
    // Never a join link, even with a public site configured: a phone's camera must not open it as a join.
    assert_eq!(shown["link"], json!(format!("bento://add?v=1&c={code}")));
    assert!(shown["web_link"].is_null());
    assert_qr(&shown);
    assert!(shown["expires_at"].as_str().is_some_and(|value| !value.is_empty()));
    let shown_id = shown["id"].as_str().unwrap().to_string();

    let added = hosting
        .call_with(
            "POST",
            "/api/pairing/add-device",
            Some(json!({"code": shown["link"]})),
            200,
        )
        .await;
    assert_eq!(added["role"], "host");
    assert!(added["code"].is_null() && added["link"].is_null() && added["qr"].is_null());
    let added_id = added["id"].as_str().unwrap().to_string();

    let host_waiting = hosting.until(&added_id, &["awaiting_approval"]).await;
    let guest_waiting = showing.until(&shown_id, &["awaiting_approval"]).await;
    assert_eq!(host_waiting["sas"], guest_waiting["sas"]);
    assert_eq!(host_waiting["sas"].as_array().unwrap().len(), 4);
    assert!(host_waiting["code"].is_null());
    assert_eq!(guest_waiting["code"], json!(code));
    hosting.call("POST", &format!("/api/pairing/{added_id}/approve")).await;
    assert!(hosting.until(&added_id, &["completed"]).await["error"].is_null());
    let done = showing.until(&shown_id, &["completed"]).await;
    assert!(done["code"].is_null() && done["link"].is_null() && done["qr"].is_null());
    assert_eq!(device_names(&hosting).await, names(&["host · Linux", "guest · Linux"]));
    assert_joined(&hosting, &showing).await;
    let bodies = [hosting.bodies(), showing.bodies()].concat();
    assert_no_secrets(&bodies, &secrets(&[&host_app.settings, &guest_app.settings]).await);

    let invalid = host_app
        .post_json("/api/pairing/add-device", json!({"code": "not-a-code"}))
        .await;
    assert_error(&invalid, 400, "pairing_code_invalid");
    let missing = host_app
        .post_json("/api/pairing/add-device", json!({"code": "ZZZZ-ZZZZ-ZZZZ"}))
        .await;
    assert_error(&missing, 404, "pairing_room_not_found");
    let paired = host_app.post("/api/pairing/show-code").await;
    assert_error(&paired, 409, "pairing_already_paired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn show_code_on_an_outdated_relay_answers_503() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let old_relay = RelayDouble::start(false).await;
    let host = real_client(dir.path(), "host-app", &old_relay.url, SITE, true).await;
    create_vault(&host).await;
    let client = real_client(dir.path(), "guest-app", &old_relay.url, SITE, false).await;
    let response = client.post("/api/pairing/show-code").await;
    assert_error(&response, 503, "pairing_relay_unavailable");
    assert_eq!(response.json()["error"]["details"], json!({"reason": "relay_outdated"}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_pairing_over_http() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (host_app, guest_app) = pair_apps(dir.path(), "", true).await;
    let (hosting, joining) = (Recorder::new(&host_app), Recorder::new(&guest_app));

    let requested = joining.call("POST", "/api/pairing/request").await;
    assert_eq!(requested["transport"], "telegram");
    assert_eq!(requested["role"], "guest");
    assert_eq!(requested["state"], "waiting");
    let requested_id = requested["id"].as_str().unwrap().to_string();

    let listed = common::items(&hosting.call("GET", "/api/pairing/requests").await);
    assert_eq!(listed.len(), 1, "{listed:?}");
    let item = &listed[0];
    assert_eq!(common::keys(item), ["created_at", "device_name", "id", "platform"]);
    assert_eq!(item["device_name"], "guest · Linux");
    assert_eq!(item["platform"], std::env::consts::OS);
    let item_id = item["id"].as_str().unwrap().to_string();

    let reviewed = hosting
        .call("POST", &format!("/api/pairing/requests/{item_id}/review"))
        .await;
    assert_eq!(reviewed["state"], "awaiting_approval");
    assert_eq!(reviewed["transport"], "telegram");
    assert!(reviewed["code"].is_null() && reviewed["qr"].is_null());
    let guest_view = joining.until(&requested_id, &["awaiting_approval"]).await;
    assert_eq!(guest_view["sas"], reviewed["sas"]);
    assert_eq!(reviewed["sas"].as_array().unwrap().len(), 4);
    assert!(reviewed["vault"].is_null());
    assert_eq!(guest_view["vault"]["devices_count"], 1);
    let created_at = guest_view["vault"]["created_at"].as_str().unwrap();
    assert!(
        chrono::DateTime::parse_from_rfc3339(created_at).is_ok(),
        "an aware timestamp: {created_at}"
    );
    let reviewed_id = reviewed["id"].as_str().unwrap().to_string();

    hosting
        .call_with("POST", &format!("/api/pairing/{reviewed_id}/confirm"), None, 409)
        .await;
    // Number confirmation: the guest shows the number, the host picks it among three.
    let number = guest_view["number"].as_u64().expect("the guest shows a number");
    assert_eq!(reviewed["number"], number);
    let choices = reviewed["number_choices"].as_array().unwrap();
    assert_eq!(choices.len(), 3);
    assert!(choices.contains(&json!(number)));
    assert!(guest_view["number_choices"].is_null());
    hosting
        .call_with("POST", &format!("/api/pairing/requests/{item_id}/approve"), None, 400)
        .await;
    hosting
        .call_with(
            "POST",
            &format!("/api/pairing/requests/{item_id}/approve"),
            Some(json!({"number": number})),
            200,
        )
        .await;
    hosting.until(&reviewed_id, &["completed"]).await;
    // The guest learns of the approval when the grant arrives, and still waits for its own confirmation.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let view = joining.call("GET", &format!("/api/pairing/{requested_id}")).await;
        assert_eq!(view["state"], "awaiting_approval");
        if view["host_approved"] == true {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the guest never saw the approval");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let confirmed = joining
        .call("POST", &format!("/api/pairing/{requested_id}/confirm"))
        .await;
    assert!(
        ["approving", "bootstrapping", "completed"].contains(&confirmed["state"].as_str().unwrap_or_default()),
        "{confirmed}"
    );
    joining.until(&requested_id, &["completed"]).await;
    joining
        .call_with("POST", &format!("/api/pairing/{requested_id}/confirm"), None, 409)
        .await;
    assert_eq!(hosting.call("GET", "/api/pairing/requests").await["items"], json!([]));
    hosting
        .call_with("POST", &format!("/api/pairing/requests/{item_id}/review"), None, 404)
        .await;
    assert_joined(&hosting, &joining).await;
    let bodies = [hosting.bodies(), joining.bodies()].concat();
    assert_no_secrets(&bodies, &secrets(&[&host_app.settings, &guest_app.settings]).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_errors() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start(true).await;
    let root = dir.path();

    let host = real_client(root, "host-app", &relay.url, SITE, true).await;
    assert_eq!(host.post("/api/vault").await.json()["vault"]["state"], "ready");
    drop(host);

    let guest = real_client(root, "guest-app", &relay.url, SITE, true).await;
    let invalid = guest
        .post_json("/api/pairing/join", json!({"code": "not-a-code"}))
        .await;
    assert_error(&invalid, 400, "pairing_code_invalid");
    assert!(
        invalid.json()["error"]["request_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert_eq!(guest.post_json("/api/pairing/join", json!({})).await.code(), 422);
    assert_eq!(
        guest
            .post_json("/api/pairing/join", json!({"code": "x".repeat(600)}))
            .await
            .code(),
        422
    );
    let missing_room = guest
        .post_json("/api/pairing/join", json!({"code": "ZZZZ-ZZZZ-ZZZZ"}))
        .await;
    assert_error(&missing_room, 404, "pairing_room_not_found");
    let locked = guest.post("/api/pairing/host").await;
    assert_error(&locked, 409, "vault_locked");
    assert_eq!(guest.get("/api/pairing/requests").await.error_code(), "vault_locked");
    drop(guest);

    let host = real_client(root, "host-app", &relay.url, SITE, false).await;
    for (method, path) in [
        ("GET", "/api/pairing/pair_missing"),
        ("POST", "/api/pairing/pair_missing/approve"),
        ("POST", "/api/pairing/pair_missing/confirm"),
        ("POST", "/api/pairing/pair_missing/reject"),
        ("DELETE", "/api/pairing/pair_missing"),
        ("POST", "/api/pairing/requests/missing/approve"),
    ] {
        let response = host.request(method, path, None).await;
        assert_eq!(response.code(), 404, "{method} {path}: {}", response.text());
        assert!(
            ["pairing_not_found", "pairing_request_not_found"].contains(&response.error_code().as_str()),
            "{method} {path}: {}",
            response.text()
        );
    }

    let paired = host.post("/api/pairing/request").await;
    assert_error(&paired, 409, "pairing_already_paired");

    let hosted = host.post("/api/pairing/host").await.expect(200);
    let id = hosted["id"].as_str().unwrap();
    let conflict = host.post(&format!("/api/pairing/{id}/approve")).await;
    assert_error(&conflict, 409, "pairing_state_conflict");
    let cancelled = host.delete(&format!("/api/pairing/{id}")).await.expect(200);
    assert_eq!(cancelled["state"], "cancelled");
    assert!(cancelled["code"].is_null() && cancelled["error"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unavailable_relay_answers_503() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let host = real_client(root, "host-app", "", "", true).await;
    assert_eq!(host.post("/api/vault").await.json()["vault"]["state"], "ready");
    assert_error(&host.post("/api/pairing/host").await, 503, "pairing_relay_unavailable");
    drop(host);

    let guest = real_client(root, "guest-app", "", SITE, false).await;
    let response = guest
        .post_json("/api/pairing/join", json!({"code": "K7Q2-MXR9-T4WA"}))
        .await;
    assert_error(&response, 503, "pairing_relay_unavailable");
    drop(guest);

    // Port 9 (discard) on loopback: nothing listens, the relay is unreachable without leaving the machine.
    let far = real_client(root, "far-app", "ws://127.0.0.1:9", SITE, true).await;
    let response = far
        .post_json("/api/pairing/join", json!({"code": "K7Q2-MXR9-T4WA"}))
        .await;
    assert_error(&response, 503, "pairing_relay_unavailable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_only_mode_has_no_pairing() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let client = App::new(local_settings(dir.path()));
    for (method, path) in [
        ("POST", "/api/pairing/host"),
        ("GET", "/api/pairing/requests"),
        ("GET", "/api/devices"),
    ] {
        let response = client.request(method, path, None).await;
        assert_error(&response, 503, "telegram_not_configured");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_with_several_vaults_is_a_conflict() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let host = real_client(root, "host-app", "", SITE, true).await;
    create_vault(&host).await;

    // A second vault with a pinned, signed header in the same account.
    let other = App::new(pairing_settings(root, "other-app", "", SITE, None));
    sign_in(&other).await;
    let runtime = get_telegram_runtime(&other.settings, wiring::key_store(&other.settings).unwrap())
        .unwrap()
        .expect("a fake runtime");
    let crypto = VaultCrypto::default();
    let vault_id = "vlt_second";
    let layout = runtime.transport.create_vault(vault_id, None).await.unwrap();
    let keyring = crypto.generate_keyring(vault_id).unwrap();
    let recovery_code = crypto.generate_recovery_code();
    let mut header = VaultHeader {
        vault_id: vault_id.to_owned(),
        created_at: Utc::now(),
        layout: layout.clone(),
        current_epoch: keyring.current_epoch,
        recovery: crypto.wrap_for_recovery(&keyring, &recovery_code).unwrap(),
        snapshot: None,
        mac: None,
    };
    header.mac = Some(crypto.header_mac(&keyring, &header.canonical_unsigned_bytes()).unwrap());
    runtime
        .transport
        .publish_header_text(&layout, &header.to_json())
        .await
        .unwrap();

    let guest = App::new(pairing_settings(root, "guest-app", "", SITE, None));
    sign_in(&guest).await;
    let response = guest.post("/api/pairing/request").await;
    assert_error(&response, 409, "pairing_vault_ambiguous");
}

/// The pairing link form depends on the site URL, through the endpoint: with
/// no public site the link is the `bento://join` form (the https form with a site is checked in
/// `relay_pairing_over_http`), and the QR encodes the form in use.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_link_form_depends_on_the_site_url() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start(true).await;
    let mut qrs = Vec::new();
    for (name, site) in [("plain-app", ""), ("site-app", "https://bento.example/")] {
        let host = real_client(&dir.path().join(name), "app", &relay.url, site, true).await; // a cloud per form
        create_vault(&host).await;
        let hosted = host.post("/api/pairing/host").await.expect(200);
        let code = hosted["code"].as_str().unwrap();
        if site.is_empty() {
            assert_eq!(hosted["link"], json!(format!("bento://join?v=1&c={code}")));
            assert!(hosted["web_link"].is_null());
        } else {
            assert_eq!(
                hosted["link"],
                json!(format!("https://bento.example/join#v=1&c={code}"))
            );
            assert_eq!(hosted["web_link"], hosted["link"]);
        }
        qrs.push(hosted["qr"].clone());
        host.delete(&format!("/api/pairing/{}", hosted["id"].as_str().unwrap()))
            .await
            .expect(200);
    }
    assert_ne!(qrs[0], qrs[1], "the QR encodes the link form in use");
}
