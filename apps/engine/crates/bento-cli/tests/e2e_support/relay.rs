//! In-process pairing relay double (`docs/api/pairing-relay-contract.md`) for
//! the multi-process journeys.
//!
//! The opener first (`mode=open`, default for the host), `nameplate_taken` while a room lives or is burned,
//! `room_not_found` / `room_full` for joiners (`mode=join`, default for the guest), burning on the close command or
//! a disconnect, error frames followed by close `4001`, 64 KiB / 128 frame limits. Binds 127.0.0.1 only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_FRAMES_PER_SIDE: usize = 128;
const TTL_SECONDS: i64 = 600;

type Outbox = mpsc::UnboundedSender<Message>;

#[derive(Default)]
struct Room {
    opener: String,
    sockets: HashMap<String, Outbox>,
    burned: bool,
    guest_joined: bool,
    frames: HashMap<String, usize>,
}

#[derive(Default)]
pub struct RelayState {
    rooms: HashMap<String, Room>,
    pub events: Vec<(String, String)>,
}

type Shared = Arc<Mutex<RelayState>>;

pub struct RelayDouble {
    pub url: String,
    pub state: Shared,
    server: JoinHandle<()>,
}

impl RelayDouble {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let state: Shared = Arc::default();
        let app = Router::new()
            .route(
                "/v1/health",
                get(|| async { axum::Json(json!({"ok": true, "version": "0.0.0-double"})) }),
            )
            .route("/v1/rooms/{nameplate}", get(room))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { url, state, server }
    }
}

impl Drop for RelayDouble {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn error_response(status: StatusCode, code: &str) -> Response {
    (status, axum::Json(json!({"type": "error", "code": code}))).into_response()
}

fn valid_nameplate(nameplate: &str) -> bool {
    nameplate.len() == 4
        && nameplate
            .chars()
            .all(|c| c.is_ascii_digit() || (c.is_ascii_uppercase() && !matches!(c, 'I' | 'L' | 'O' | 'U')))
}

async fn room(
    Path(nameplate): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    State(state): State<Shared>,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    if !valid_nameplate(&nameplate) {
        return error_response(StatusCode::NOT_FOUND, "not_found");
    }
    let role = query.get("role").cloned().unwrap_or_default();
    if role != "host" && role != "guest" {
        return error_response(StatusCode::BAD_REQUEST, "invalid_role");
    }
    let default_mode = if role == "host" { "open" } else { "join" };
    let mode = query.get("mode").cloned().unwrap_or_else(|| default_mode.to_string());
    if mode != "open" && mode != "join" {
        return error_response(StatusCode::BAD_REQUEST, "invalid_mode");
    }
    let Ok(upgrade) = upgrade else {
        return error_response(StatusCode::UPGRADE_REQUIRED, "upgrade_required");
    };
    upgrade
        .on_upgrade(move |socket| serve_socket(socket, nameplate, role, mode, state))
        .into_response()
}

fn text(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

fn close(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.to_string().into(),
    }))
}

fn welcome(role: &str) -> Message {
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(TTL_SECONDS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    text(json!({"type": "welcome", "role": role, "expires_at": expires}))
}

fn fail(outbox: &Outbox, code: &str) {
    let _ = outbox.send(text(json!({"type": "error", "code": code})));
    let _ = outbox.send(close(4001, code));
}

/// Burn the room: `peer_left` to everyone but the initiator, then `closed` and a normal close to all.
fn burn(relay: &mut RelayState, nameplate: &str, initiator: Option<&str>) {
    let Some(room) = relay.rooms.get_mut(nameplate) else {
        return;
    };
    if room.burned {
        return;
    }
    room.burned = true;
    for (role, outbox) in room.sockets.drain() {
        if Some(role.as_str()) != initiator {
            let _ = outbox.send(text(json!({"type": "peer_left"})));
        }
        let _ = outbox.send(text(json!({"type": "closed", "reason": "burned"})));
        let _ = outbox.send(close(1000, "burned"));
    }
    relay
        .events
        .push(("room_burned".into(), initiator.unwrap_or("disconnect").into()));
}

fn admit(relay: &mut RelayState, nameplate: &str, role: &str, mode: &str, outbox: &Outbox) -> Option<&'static str> {
    if mode == "open" {
        if relay.rooms.contains_key(nameplate) {
            return Some("nameplate_taken");
        }
        let mut room = Room {
            opener: role.to_string(),
            ..Room::default()
        };
        room.sockets.insert(role.to_string(), outbox.clone());
        relay.rooms.insert(nameplate.to_string(), room);
        relay.events.push(("room_opened".into(), nameplate.into()));
        let _ = outbox.send(welcome(role));
        return None;
    }
    let Some(room) = relay.rooms.get_mut(nameplate) else {
        return Some("room_not_found");
    };
    if room.opener == role {
        return Some("room_not_found");
    }
    if room.burned {
        return Some(if room.guest_joined {
            "room_full"
        } else {
            "room_not_found"
        });
    }
    if room.guest_joined {
        return Some("room_full");
    }
    let Some(opener) = room.sockets.get(&room.opener).cloned() else {
        burn(relay, nameplate, None);
        return Some("room_not_found");
    };
    room.guest_joined = true;
    room.sockets.insert(role.to_string(), outbox.clone());
    let _ = outbox.send(welcome(role));
    let _ = outbox.send(text(json!({"type": "peer_joined"})));
    let _ = opener.send(text(json!({"type": "peer_joined"})));
    relay.events.push(("peer_joined".into(), nameplate.into()));
    None
}

async fn serve_socket(socket: WebSocket, nameplate: String, role: String, mode: String, state: Shared) {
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
    let rejected = admit(&mut state.lock().unwrap(), &nameplate, &role, &mode, &outbox);
    if let Some(code) = rejected {
        state.lock().unwrap().events.push(("rejected".into(), code.into()));
        fail(&outbox, code);
        drop(outbox);
        let _ = writer.await;
        return;
    }
    let peer_role = if role == "host" { "guest" } else { "host" };
    while let Some(Ok(message)) = source.next().await {
        let mut relay = state.lock().unwrap();
        let Some(room) = relay.rooms.get_mut(&nameplate) else {
            break;
        };
        if room.burned {
            break;
        }
        match message {
            Message::Binary(data) => {
                let frames = room.frames.entry(role.clone()).or_default();
                let peer = room.sockets.get(peer_role).cloned();
                if data.len() > MAX_FRAME_BYTES {
                    fail(&outbox, "message_too_large");
                    burn(&mut relay, &nameplate, Some(&role));
                    break;
                }
                match peer {
                    Some(peer) if *frames < MAX_FRAMES_PER_SIDE => {
                        *frames += 1;
                        let _ = peer.send(Message::Binary(data));
                    }
                    _ => {
                        fail(&outbox, "protocol");
                        burn(&mut relay, &nameplate, Some(&role));
                        break;
                    }
                }
            }
            Message::Text(body) => {
                let command: Option<Value> = serde_json::from_str(body.as_str()).ok();
                if command == Some(json!({"type": "close"})) {
                    burn(&mut relay, &nameplate, Some(&role));
                } else {
                    fail(&outbox, "protocol");
                    burn(&mut relay, &nameplate, Some(&role));
                }
                break;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    {
        let mut relay = state.lock().unwrap();
        let mine = relay
            .rooms
            .get(&nameplate)
            .is_some_and(|room| !room.burned && room.sockets.get(&role).is_some_and(|tx| tx.same_channel(&outbox)));
        if mine {
            burn(&mut relay, &nameplate, None);
        }
    }
    drop(outbox);
    let _ = writer.await;
}
