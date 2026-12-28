//! WebSocket client for the pairing relay (`PairingRelayPort` / `PairingChannelPort`).
//!
//! The relay only addresses a room by its nameplate and forwards opaque binary frames; SPAKE2,
//! key confirmation and AES-GCM run end to end in `application::pairing`. Nothing here logs frame
//! contents or nameplates.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::{CapacityError, Error as WsError};
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, USER_AGENT};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingRole, RoomMode};
use bento_ports::pairing::{PairingChannelPort, PairingRelayPort};

use crate::pairing::frames::{
    CLOSE_COMMAND, CLOSE_EXPIRED, MAX_FRAME_BYTES, MAX_FRAMES_PER_SIDE, RelayEvent, RelayFrameType, health_url,
    is_relay_error_code, normalize_relay_url, pairing_error_code, parse_control_frame, room_url,
};

const LOGGER: &str = "bento.pairing.relay";
pub const CLOSE_MESSAGE_TOO_BIG: u16 = 1009;
pub const DEFAULT_CLOSE_TIMEOUT: f64 = 2.0;
pub const DEFAULT_OPEN_TIMEOUT: f64 = 10.0;
pub const DEFAULT_HEALTH_TIMEOUT: f64 = 5.0;
const HEALTH_BODY_LIMIT: usize = 4096;

type Connection = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Sink = SplitSink<Connection, Message>;
type Source = SplitStream<Connection>;

fn message_for(code: &str) -> &'static str {
    match code {
        "pairing_peer_left" => "The other device left the pairing",
        "pairing_timeout" => "The other device did not answer in time",
        "pairing_expired" => "The pairing room expired",
        "pairing_nameplate_taken" => "The pairing room is already in use",
        "pairing_room_not_found" => "No device is waiting for this code",
        "pairing_room_full" => "This pairing code was already used",
        "pairing_rate_limited" => "Too many pairing attempts; wait a minute",
        "pairing_protocol" => "The pairing relay rejected the connection",
        "pairing_relay_unavailable" => "The pairing relay is unreachable",
        _ => "Pairing failed",
    }
}

/// `PairingError(code, message)` with the user-facing message of `code`.
pub fn relay_error(code: &str) -> DomainError {
    DomainError {
        code: code.to_string(),
        message: message_for(code).to_string(),
        details: Map::new(),
    }
}

fn unavailable(message: String, reason: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("reason".to_string(), Value::from(reason));
    DomainError {
        code: "pairing_relay_unavailable".to_string(),
        message,
        details,
    }
}

fn validation_failed(message: &str) -> DomainError {
    DomainError {
        code: "validation_failed".to_string(),
        message: message.to_string(),
        details: Map::new(),
    }
}

fn seconds(value: f64) -> Duration {
    Duration::from_secs_f64(if value.is_finite() { value.max(0.0) } else { 0.0 })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InboxItem {
    Frame(Vec<u8>),
    Ended(String),
}

/// What waiters watch: whether the peer joined and, once the room is over, its end code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RoomStatus {
    peer_joined: bool,
    ended: Option<String>,
}

#[derive(Debug, Default)]
struct ChannelState {
    sent_frames: usize,
    closed: bool,
    /// The `Ended` marker was already handed to a `receive` caller; later calls fail the same way.
    ended_delivered: Option<String>,
    expires_at: Option<DateTime<Utc>>,
}

/// Shared between the channel handle and its reader task.
struct Shared {
    status: watch::Sender<RoomStatus>,
    welcome: watch::Sender<Option<Result<RelayEvent, DomainError>>>,
    inbox: mpsc::UnboundedSender<InboxItem>,
}

impl Shared {
    fn peer_joined(&self) -> bool {
        self.status.borrow().peer_joined
    }

    fn ended(&self) -> Option<String> {
        self.status.borrow().ended.clone()
    }

    /// Record the end of the room once: queue the marker after every frame already received and fail a
    /// pending `welcome`.
    fn end(&self, code: &str) {
        let mut first = false;
        self.status.send_modify(|status| {
            if status.ended.is_none() {
                status.ended = Some(code.to_string());
                first = true;
            }
        });
        if !first {
            return;
        }
        let _ = self.inbox.send(InboxItem::Ended(code.to_string()));
        self.welcome.send_if_modified(|welcome| {
            if welcome.is_none() {
                *welcome = Some(Err(relay_error(code)));
                true
            } else {
                false
            }
        });
    }

    /// Apply one control frame; returns the end code when the room is over.
    fn on_control(&self, event: RelayEvent) -> Option<String> {
        match event.r#type {
            RelayFrameType::Welcome => {
                self.welcome.send_if_modified(|welcome| {
                    if welcome.is_none() {
                        *welcome = Some(Ok(event));
                        true
                    } else {
                        false
                    }
                });
                None
            }
            RelayFrameType::PeerJoined => {
                self.status.send_modify(|status| status.peer_joined = true);
                None
            }
            RelayFrameType::PeerLeft => Some("pairing_peer_left".to_string()),
            RelayFrameType::Error => {
                let error = relay_error(pairing_error_code(event.code.as_deref()));
                let code = error.code.clone();
                self.welcome.send_if_modified(|welcome| {
                    if welcome.is_none() {
                        *welcome = Some(Err(error));
                        true
                    } else {
                        false
                    }
                });
                Some(code)
            }
            RelayFrameType::Closed => {
                if event.reason.as_deref() == Some("expired") {
                    Some("pairing_expired".to_string())
                } else {
                    Some("pairing_peer_left".to_string())
                }
            }
        }
    }
}

/// One open room. A reader task demultiplexes control frames from binary peer frames.
///
/// Binary frames already received are always delivered before the end of the room is reported,
/// so a final `done` message is not lost when the peer closes right after sending it.
pub struct WebSocketPairingChannel {
    shared: Arc<Shared>,
    /// `None` once the room is over: dropping both halves closes the socket.
    sink: Arc<tokio::sync::Mutex<Option<Sink>>>,
    inbox: tokio::sync::Mutex<mpsc::UnboundedReceiver<InboxItem>>,
    state: Mutex<ChannelState>,
    reader: Mutex<Option<JoinHandle<()>>>,
    close_timeout: f64,
}

impl fmt::Debug for WebSocketPairingChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "WebSocketPairingChannel(peer_joined={}, ended={})",
            self.shared.peer_joined(),
            self.shared.ended().is_some()
        )
    }
}

impl WebSocketPairingChannel {
    /// Takes over an open connection and starts its reader task (requires a tokio runtime).
    pub fn new(connection: Connection, close_timeout: f64) -> Self {
        let (sink, source) = connection.split();
        let (status, _) = watch::channel(RoomStatus::default());
        let (welcome, _) = watch::channel(None);
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            status,
            welcome,
            inbox: inbox_tx,
        });
        let sink = Arc::new(tokio::sync::Mutex::new(Some(sink)));
        let reader = tokio::spawn(read(Arc::clone(&shared), source, Arc::clone(&sink), close_timeout));
        Self {
            shared,
            sink,
            inbox: tokio::sync::Mutex::new(inbox_rx),
            state: Mutex::new(ChannelState::default()),
            reader: Mutex::new(Some(reader)),
            close_timeout,
        }
    }

    /// The room's expiry from the relay's `welcome` (set once `welcome` succeeded).
    pub fn expires_at(&self) -> Option<DateTime<Utc>> {
        self.state.lock().expires_at
    }

    /// Wait for the relay's `welcome`; fails with the mapped `PairingError` for an `error` frame.
    pub async fn welcome(&self, timeout_seconds: f64) -> Result<RelayEvent, DomainError> {
        let mut receiver = self.shared.welcome.subscribe();
        let waited = tokio::time::timeout(seconds(timeout_seconds), async {
            match receiver.wait_for(|welcome| welcome.is_some()).await {
                Ok(value) => value.clone(),
                Err(_) => None,
            }
        })
        .await;
        let outcome = match waited {
            Ok(Some(outcome)) => outcome,
            _ => return Err(relay_error("pairing_relay_unavailable")),
        };
        let event = outcome?;
        self.state.lock().expires_at = event.expires_at;
        Ok(event)
    }

    pub async fn wait_for_peer(&self, timeout_seconds: f64) -> Result<bool, DomainError> {
        if self.shared.peer_joined() {
            return Ok(true);
        }
        if let Some(code) = self.shared.ended() {
            return Err(relay_error(&code));
        }
        let mut receiver = self.shared.status.subscribe();
        let _ = tokio::time::timeout(seconds(timeout_seconds), async {
            let _ = receiver
                .wait_for(|status| status.peer_joined || status.ended.is_some())
                .await;
        })
        .await;
        if self.shared.peer_joined() {
            return Ok(true);
        }
        if let Some(code) = self.shared.ended() {
            return Err(relay_error(&code));
        }
        Ok(false)
    }

    pub async fn send(&self, frame: &[u8]) -> Result<(), DomainError> {
        if frame.is_empty() || frame.len() > MAX_FRAME_BYTES {
            return Err(validation_failed("Pairing frames must be between 1 byte and 64 KiB"));
        }
        {
            let mut state = self.state.lock();
            let ended = self.shared.ended();
            if ended.is_some() || state.closed {
                return Err(relay_error(ended.as_deref().unwrap_or("pairing_peer_left")));
            }
            if !self.shared.peer_joined() {
                return Err(relay_error("pairing_protocol"));
            }
            if state.sent_frames >= MAX_FRAMES_PER_SIDE {
                return Err(relay_error("pairing_protocol"));
            }
            state.sent_frames += 1;
        }
        let sent = match self.sink.lock().await.as_mut() {
            Some(sink) => sink.send(Message::binary(frame.to_vec())).await.is_ok(),
            None => false,
        };
        if !sent {
            self.reader_settled().await;
            let ended = self.shared.ended();
            return Err(relay_error(ended.as_deref().unwrap_or("pairing_peer_left")));
        }
        Ok(())
    }

    pub async fn receive(&self, timeout_seconds: f64) -> Result<Vec<u8>, DomainError> {
        if let Some(code) = self.state.lock().ended_delivered.clone() {
            return Err(relay_error(&code));
        }
        let mut inbox = self.inbox.lock().await;
        if let Some(code) = self.state.lock().ended_delivered.clone() {
            return Err(relay_error(&code));
        }
        let item = match tokio::time::timeout(seconds(timeout_seconds), inbox.recv()).await {
            Err(_) => return Err(relay_error("pairing_timeout")),
            Ok(Some(item)) => item,
            Ok(None) => InboxItem::Ended(self.shared.ended().unwrap_or_else(|| "pairing_peer_left".to_string())),
        };
        match item {
            InboxItem::Frame(frame) => Ok(frame),
            InboxItem::Ended(code) => {
                self.state.lock().ended_delivered = Some(code.clone());
                Err(relay_error(&code))
            }
        }
    }

    /// Burn the room (`{"type":"close"}`) and close the socket. Idempotent.
    pub async fn close(&self) {
        {
            let mut state = self.state.lock();
            if state.closed {
                return;
            }
            state.closed = true;
        }
        let timeout = seconds(self.close_timeout);
        if self.shared.ended().is_none() {
            let _ = tokio::time::timeout(timeout, async {
                if let Some(sink) = self.sink.lock().await.as_mut() {
                    let _ = sink.send(Message::text(CLOSE_COMMAND)).await;
                }
            })
            .await;
        }
        let _ = tokio::time::timeout(timeout, async {
            if let Some(sink) = self.sink.lock().await.as_mut() {
                let _ = sink.close().await;
            }
        })
        .await;
        let reader = self.reader.lock().take();
        if let Some(reader) = reader {
            reader.abort();
            let _ = reader.await;
        }
        // The reader's half is gone with its task; dropping this one releases the socket.
        drop(self.sink.lock().await.take());
        self.shared.end("pairing_peer_left");
    }

    async fn reader_settled(&self) {
        let mut receiver = self.shared.status.subscribe();
        let _ = tokio::time::timeout(seconds(self.close_timeout), async {
            let _ = receiver.wait_for(|status| status.ended.is_some()).await;
        })
        .await;
    }
}

impl Drop for WebSocketPairingChannel {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.lock().take() {
            reader.abort();
        }
    }
}

/// The reader task: forwards binary frames to the inbox, applies control frames, and records how the room ended.
async fn read(
    shared: Arc<Shared>,
    mut source: Source,
    sink: Arc<tokio::sync::Mutex<Option<Sink>>>,
    close_timeout: f64,
) {
    let mut code = "pairing_relay_unavailable".to_string();
    let mut received_frames = 0usize;
    loop {
        let Some(next) = source.next().await else {
            break;
        };
        match next {
            Ok(Message::Binary(data)) => {
                // The relay forwards at most 128 frames per side; anything else is a misbehaving relay.
                if !shared.peer_joined() || received_frames >= MAX_FRAMES_PER_SIDE || data.len() > MAX_FRAME_BYTES {
                    code = "pairing_protocol".to_string();
                    break;
                }
                received_frames += 1;
                let _ = shared.inbox.send(InboxItem::Frame(data.to_vec()));
            }
            Ok(Message::Text(text)) => {
                let event = match parse_control_frame(text.as_str()) {
                    Ok(event) => event,
                    Err(_) => {
                        code = "pairing_protocol".to_string();
                        break;
                    }
                };
                if let Some(result) = shared.on_control(event) {
                    code = result;
                    break;
                }
            }
            Ok(Message::Close(frame)) => {
                if let Some(frame) = frame {
                    let close_code = u16::from(frame.code);
                    let reason = frame.reason.as_str();
                    if close_code == CLOSE_EXPIRED {
                        code = "pairing_expired".to_string();
                    } else if close_code != 1000 && close_code != 1001 && is_relay_error_code(reason) {
                        code = pairing_error_code(Some(reason)).to_string();
                    }
                }
                break;
            }
            Ok(_) => continue,
            Err(WsError::Capacity(CapacityError::MessageTooLong { .. })) => {
                code = "pairing_protocol".to_string();
                break;
            }
            Err(WsError::ConnectionClosed) | Err(WsError::AlreadyClosed) => break,
            Err(error) => {
                tracing::debug!(target: LOGGER, kind = %error_kind(&error), "pairing relay reader stopped");
                break;
            }
        }
    }
    shared.end(&code);
    let _ = tokio::time::timeout(seconds(close_timeout), async {
        if let Some(sink) = sink.lock().await.as_mut() {
            let _ = sink.close().await;
        }
    })
    .await;
    drop(source);
    drop(sink.lock().await.take());
}

fn error_kind(error: &WsError) -> &'static str {
    match error {
        WsError::Io(_) => "io",
        WsError::Tls(_) => "tls",
        WsError::Protocol(_) => "protocol",
        WsError::Utf8(_) => "utf8",
        _ => "other",
    }
}

#[async_trait]
impl PairingChannelPort for WebSocketPairingChannel {
    async fn wait_for_peer(&self, timeout_seconds: f64) -> Result<bool, DomainError> {
        WebSocketPairingChannel::wait_for_peer(self, timeout_seconds).await
    }

    async fn send(&self, frame: &[u8]) -> Result<(), DomainError> {
        WebSocketPairingChannel::send(self, frame).await
    }

    async fn receive(&self, timeout_seconds: f64) -> Result<Vec<u8>, DomainError> {
        WebSocketPairingChannel::receive(self, timeout_seconds).await
    }

    async fn close(&self) -> Result<(), DomainError> {
        WebSocketPairingChannel::close(self).await;
        Ok(())
    }
}

/// Keyword arguments of `WebSocketPairingRelay(...)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebSocketPairingRelayOptions {
    pub open_timeout: f64,
    pub health_timeout: f64,
}

impl Default for WebSocketPairingRelayOptions {
    fn default() -> Self {
        Self {
            open_timeout: DEFAULT_OPEN_TIMEOUT,
            health_timeout: DEFAULT_HEALTH_TIMEOUT,
        }
    }
}

/// `PairingRelayPort` for `settings.relay_url` (`wss://…`); an empty URL means the relay is disabled.
pub struct WebSocketPairingRelay {
    relay_url: String,
    invalid_reason: Option<String>,
    open_timeout: f64,
    health_timeout: f64,
}

impl fmt::Debug for WebSocketPairingRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WebSocketPairingRelay(configured={})", self.configured())
    }
}

impl WebSocketPairingRelay {
    pub fn new(relay_url: &str, options: WebSocketPairingRelayOptions) -> Self {
        let (relay_url, invalid_reason) = match normalize_relay_url(relay_url) {
            Ok(url) => (url, None),
            Err(error) => {
                tracing::warn!(target: LOGGER, "pairing relay disabled: {}", error.message);
                (String::new(), Some(error.message))
            }
        };
        Self {
            relay_url,
            invalid_reason,
            open_timeout: options.open_timeout,
            health_timeout: options.health_timeout,
        }
    }

    pub fn configured(&self) -> bool {
        !self.relay_url.is_empty()
    }

    pub async fn available(&self) -> bool {
        if self.relay_url.is_empty() {
            return false;
        }
        health_ok(&health_url(&self.relay_url), self.health_timeout).await
    }

    pub async fn open_room(
        &self,
        nameplate: &str,
        role: PairingRole,
        mode: Option<RoomMode>,
    ) -> Result<WebSocketPairingChannel, DomainError> {
        if let Some(reason) = &self.invalid_reason {
            return Err(unavailable(
                format!("The pairing relay is misconfigured: {reason}"),
                "relay_url_invalid",
            ));
        }
        if self.relay_url.is_empty() {
            return Err(unavailable(
                "The pairing relay is disabled".to_string(),
                "relay_not_configured",
            ));
        }
        let uri = room_url(&self.relay_url, nameplate, role, mode)
            .map_err(|_| validation_failed("Invalid pairing nameplate"))?;
        let mut request = uri
            .into_client_request()
            .map_err(|_| relay_error("pairing_relay_unavailable"))?;
        request
            .headers_mut()
            .insert(USER_AGENT, HeaderValue::from_static("Bento"));
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME_BYTES))
            .max_frame_size(Some(MAX_FRAME_BYTES));
        let connected = tokio::time::timeout(
            seconds(self.open_timeout),
            connect_async_with_config(request, Some(config), false),
        )
        .await;
        let connection = match connected {
            Err(_) => return Err(relay_error("pairing_relay_unavailable")),
            Ok(Err(WsError::Http(response))) => {
                let status = response.status().as_u16();
                tracing::info!(target: LOGGER, status, "pairing relay refused the connection");
                return Err(relay_error(if status == 429 {
                    "pairing_rate_limited"
                } else {
                    "pairing_relay_unavailable"
                }));
            }
            Ok(Err(_)) => return Err(relay_error("pairing_relay_unavailable")),
            Ok(Ok((connection, _response))) => connection,
        };
        let channel = WebSocketPairingChannel::new(connection, DEFAULT_CLOSE_TIMEOUT);
        if let Err(error) = channel.welcome(self.open_timeout).await {
            channel.close().await;
            return Err(error);
        }
        Ok(channel)
    }
}

async fn health_ok(url: &str, timeout: f64) -> bool {
    let client = match crate::http_client::client_builder()
        .timeout(seconds(timeout))
        .user_agent("Bento")
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };
    let mut response = match client.get(url).send().await {
        Ok(response) => response,
        Err(_) => return false,
    };
    if response.status().as_u16() != 200 {
        return false;
    }
    let mut body = Vec::new();
    while body.len() < HEALTH_BODY_LIMIT {
        match response.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => return false,
        }
    }
    body.truncate(HEALTH_BODY_LIMIT);
    match serde_json::from_slice::<Value>(&body) {
        Ok(Value::Object(payload)) => payload.get("ok") == Some(&Value::Bool(true)),
        _ => false,
    }
}

#[async_trait]
impl PairingRelayPort for WebSocketPairingRelay {
    async fn available(&self) -> Result<bool, DomainError> {
        Ok(WebSocketPairingRelay::available(self).await)
    }

    async fn open_room(
        &self,
        nameplate: &str,
        role: PairingRole,
        mode: Option<RoomMode>,
    ) -> Result<Box<dyn PairingChannelPort>, DomainError> {
        let channel = WebSocketPairingRelay::open_room(self, nameplate, role, mode).await?;
        Ok(Box::new(channel))
    }
}

#[cfg(test)]
mod tests {
    //! The client against a minimal in-process relay double that follows the relay contract.

    use std::collections::HashMap;

    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    use super::*;

    type Outbox = mpsc::UnboundedSender<Message>;

    #[derive(Default)]
    struct Room {
        opener_role: Option<String>,
        opener: Option<Outbox>,
        joiner: Option<Outbox>,
        burned: bool,
    }

    #[derive(Default)]
    struct RelayState {
        rooms: HashMap<String, Room>,
        text_frames_seen: Vec<String>,
        events: Vec<(String, String)>,
        connections: usize,
        options: DoubleOptions,
    }

    /// Relay behaviours the contract tests switch on .
    #[derive(Clone)]
    struct DoubleOptions {
        /// `false` behaves like a relay older than `mode` (ignores the parameter).
        supports_mode: bool,
        /// Rooms expire this long after they open (`closed`/`expired` + close code 4000 to both sides).
        ttl: Option<Duration>,
        /// Room connections accepted before answering HTTP 429.
        rate_limit: Option<usize>,
    }

    impl Default for DoubleOptions {
        fn default() -> Self {
            Self {
                supports_mode: true,
                ttl: None,
                rate_limit: None,
            }
        }
    }

    struct RelayDouble {
        url: String,
        state: Arc<Mutex<RelayState>>,
        server: JoinHandle<()>,
    }

    impl RelayDouble {
        async fn start() -> Self {
            Self::start_with(DoubleOptions::default()).await
        }

        async fn start_with(options: DoubleOptions) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", listener.local_addr().unwrap());
            let state = Arc::new(Mutex::new(RelayState {
                options,
                ..RelayState::default()
            }));
            let server_state = Arc::clone(&state);
            let server = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, Arc::clone(&server_state)));
                }
            });
            Self { url, state, server }
        }
    }

    impl Drop for RelayDouble {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    fn json_text(value: Value) -> Message {
        Message::text(value.to_string())
    }

    /// Answers `GET /v1/health` like the relay (`{"ok":true}`); false when the request is a WebSocket upgrade.
    async fn served_health(stream: &mut TcpStream) -> bool {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut head = [0u8; 16];
        let Ok(read) = stream.peek(&mut head).await else {
            return false;
        };
        if !head[..read].starts_with(b"GET /v1/health") {
            return false;
        }
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(count) => request.extend_from_slice(&chunk[..count]),
            }
        }
        let body = r#"{"ok":true}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        true
    }

    fn expire_room(state: &Arc<Mutex<RelayState>>, nameplate: &str) {
        let mut relay = state.lock();
        relay.events.push(("room_expired".to_string(), nameplate.to_string()));
        let Some(room) = relay.rooms.get_mut(nameplate) else {
            return;
        };
        room.burned = true;
        for outbox in [room.opener.take(), room.joiner.take()].into_iter().flatten() {
            let _ = outbox.send(json_text(serde_json::json!({"type": "closed", "reason": "expired"})));
            let _ = outbox.send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4000),
                reason: "expired".into(),
            })));
        }
    }

    async fn serve(mut stream: TcpStream, state: Arc<Mutex<RelayState>>) {
        if served_health(&mut stream).await {
            return;
        }
        let path = Arc::new(Mutex::new(String::new()));
        let seen = Arc::clone(&path);
        let limiter = Arc::clone(&state);
        let callback = move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            *seen.lock() = request.uri().to_string();
            let mut relay = limiter.lock();
            relay.connections += 1;
            if relay.options.rate_limit.is_some_and(|limit| relay.connections > limit) {
                let mut refused = ErrorResponse::new(Some(r#"{"type":"error","code":"rate_limited"}"#.to_string()));
                *refused.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::TOO_MANY_REQUESTS;
                return Err(refused);
            }
            Ok(response)
        };
        let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
            return;
        };
        let uri = path.lock().clone();
        let (nameplate, query) = uri.trim_start_matches("/v1/rooms/").split_once('?').unwrap_or(("", ""));
        let nameplate = nameplate.to_string();
        let params: HashMap<&str, &str> = query.split('&').filter_map(|pair| pair.split_once('=')).collect();
        let role = params.get("role").copied().unwrap_or("").to_string();
        let default_mode = if role == "host" { "open" } else { "join" };
        let supports_mode = state.lock().options.supports_mode;
        let mode = if supports_mode {
            params.get("mode").copied().unwrap_or(default_mode)
        } else {
            default_mode
        }
        .to_string();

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
        let fail = |outbox: &Outbox, code: &str| {
            let _ = outbox.send(json_text(serde_json::json!({"type": "error", "code": code})));
            let _ = outbox.send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4001),
                reason: code.into(),
            })));
        };
        let expires = "2030-01-01T00:00:00.000Z";
        let opener = mode == "open";
        let rejected: Option<&str> = {
            let mut relay = state.lock();
            let room = relay.rooms.entry(nameplate.clone()).or_default();
            let welcome = json_text(serde_json::json!({"type": "welcome", "role": role, "expires_at": expires}));
            if opener {
                if room.opener_role.is_some() {
                    Some("nameplate_taken")
                } else {
                    room.opener_role = Some(role.clone());
                    room.opener = Some(outbox.clone());
                    let _ = outbox.send(welcome);
                    if let Some(ttl) = relay.options.ttl {
                        let expiring = Arc::clone(&state);
                        let name = nameplate.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(ttl).await;
                            expire_room(&expiring, &name);
                        });
                    }
                    None
                }
            } else {
                let open = room
                    .opener_role
                    .as_deref()
                    .is_some_and(|opener_role| opener_role != role);
                if room.burned || room.joiner.is_some() {
                    Some("room_full")
                } else if !open {
                    Some("room_not_found")
                } else {
                    room.joiner = Some(outbox.clone());
                    let _ = outbox.send(welcome);
                    let _ = outbox.send(json_text(serde_json::json!({"type": "peer_joined"})));
                    if let Some(other) = &room.opener {
                        let _ = other.send(json_text(serde_json::json!({"type": "peer_joined"})));
                    }
                    None
                }
            }
        };
        if let Some(code) = rejected {
            fail(&outbox, code);
            drop(outbox);
            let _ = writer.await;
            return;
        }
        let peer = |relay: &RelayState| -> Option<Outbox> {
            let room = relay.rooms.get(&nameplate)?;
            if opener {
                room.joiner.clone()
            } else {
                room.opener.clone()
            }
        };
        let burn = |relay: &mut RelayState| {
            if let Some(room) = relay.rooms.get_mut(&nameplate) {
                let joined = room.joiner.is_some();
                if joined {
                    room.burned = true;
                }
                let other = if opener { room.joiner.take() } else { room.opener.take() };
                if opener {
                    room.opener = None;
                } else {
                    room.joiner = None;
                }
                if let Some(other) = other {
                    let _ = other.send(json_text(serde_json::json!({"type": "peer_left"})));
                }
            }
        };
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Binary(data) => {
                    let relay = state.lock();
                    match peer(&relay) {
                        Some(other) => {
                            // `0xFE` stands for a frame over the relay limit (the client refuses to send one): the
                            // relay answers `message_too_large` and burns the room.
                            if data.as_ref() == [0xFE] {
                                drop(relay);
                                let mut relay = state.lock();
                                relay
                                    .events
                                    .push(("frame_rejected".to_string(), "message_too_large".to_string()));
                                burn(&mut relay);
                                fail(&outbox, "message_too_large");
                                break;
                            }
                            // `0xFF` asks this double to misbehave: forward a frame over the relay limit.
                            let forwarded = if data.as_ref() == [0xFF] {
                                Message::binary(vec![b'x'; MAX_FRAME_BYTES + 1])
                            } else {
                                Message::Binary(data)
                            };
                            let _ = other.send(forwarded);
                        }
                        None => {
                            fail(&outbox, "protocol");
                            break;
                        }
                    }
                }
                Message::Text(text) => {
                    let mut relay = state.lock();
                    relay.text_frames_seen.push(text.as_str().to_string());
                    if text.as_str() == CLOSE_COMMAND {
                        burn(&mut relay);
                        let _ = outbox.send(Message::Close(None));
                        break;
                    }
                    fail(&outbox, "protocol");
                    break;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        burn(&mut state.lock());
        drop(outbox);
        let _ = writer.await;
    }

    fn relay(url: &str) -> WebSocketPairingRelay {
        WebSocketPairingRelay::new(
            url,
            WebSocketPairingRelayOptions {
                open_timeout: 5.0,
                health_timeout: 1.0,
            },
        )
    }

    #[tokio::test]
    async fn host_and_guest_exchange_binary_frames_both_ways() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        let host = client.open_room("K7Q2", PairingRole::Host, None).await.unwrap();
        assert!(host.expires_at().is_some());
        assert!(!host.wait_for_peer(0.05).await.unwrap());
        let guest = client.open_room("K7Q2", PairingRole::Guest, None).await.unwrap();
        assert!(guest.wait_for_peer(1.0).await.unwrap());
        assert!(host.wait_for_peer(1.0).await.unwrap());

        host.send(b"\x01hello").await.unwrap();
        assert_eq!(guest.receive(1.0).await.unwrap(), b"\x01hello");
        let mut big = vec![2u8];
        for _ in 0..4 {
            big.extend(0u8..=255);
        }
        guest.send(&big).await.unwrap();
        assert_eq!(host.receive(1.0).await.unwrap(), big);
        assert_eq!(host.receive(0.05).await.unwrap_err().code, "pairing_timeout");

        guest.send(b"\x03last").await.unwrap();
        guest.close().await;
        assert_eq!(
            host.receive(1.0).await.unwrap(),
            b"\x03last",
            "frames sent before the peer left come first"
        );
        assert_eq!(host.receive(1.0).await.unwrap_err().code, "pairing_peer_left");
        assert!(host.receive(0.01).await.is_err());
        assert!(double.state.lock().rooms["K7Q2"].burned);
        assert_eq!(double.state.lock().text_frames_seen, vec![CLOSE_COMMAND.to_string()]);
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn reverse_mode_guest_opens_and_host_joins() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        let missing = client
            .open_room("RV01", PairingRole::Host, Some(RoomMode::Join))
            .await
            .unwrap_err();
        assert_eq!(missing.code, "pairing_room_not_found");
        let guest = client
            .open_room("RV01", PairingRole::Guest, Some(RoomMode::Open))
            .await
            .unwrap();
        assert!(!guest.wait_for_peer(0.05).await.unwrap());
        let same_role = client.open_room("RV01", PairingRole::Guest, None).await.unwrap_err();
        assert_eq!(
            same_role.code, "pairing_room_not_found",
            "a guest cannot join a guest-opened room"
        );
        let host = client
            .open_room("RV01", PairingRole::Host, Some(RoomMode::Join))
            .await
            .unwrap();
        assert!(guest.wait_for_peer(1.0).await.unwrap() && host.wait_for_peer(1.0).await.unwrap());
        host.send(b"\x01hi").await.unwrap();
        assert_eq!(guest.receive(1.0).await.unwrap(), b"\x01hi");
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn room_errors_map_to_pairing_codes() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        assert_eq!(
            client
                .open_room("ABCD", PairingRole::Guest, None)
                .await
                .unwrap_err()
                .code,
            "pairing_room_not_found"
        );
        let host = client.open_room("ABCD", PairingRole::Host, None).await.unwrap();
        assert_eq!(
            client
                .open_room("ABCD", PairingRole::Host, None)
                .await
                .unwrap_err()
                .code,
            "pairing_nameplate_taken"
        );
        let guest = client.open_room("ABCD", PairingRole::Guest, None).await.unwrap();
        assert_eq!(
            client
                .open_room("ABCD", PairingRole::Guest, None)
                .await
                .unwrap_err()
                .code,
            "pairing_room_full"
        );
        guest.close().await;
        host.close().await;
        assert_eq!(
            client
                .open_room("ABCD", PairingRole::Guest, None)
                .await
                .unwrap_err()
                .code,
            "pairing_room_full",
            "a used room is burned"
        );
        assert_eq!(
            client
                .open_room("ABCD", PairingRole::Host, None)
                .await
                .unwrap_err()
                .code,
            "pairing_nameplate_taken",
            "a used nameplate is not reopened"
        );
    }

    #[tokio::test]
    async fn old_relay_ignores_mode() {
        let double = RelayDouble::start_with(DoubleOptions {
            supports_mode: false,
            ..DoubleOptions::default()
        })
        .await;
        let client = relay(&double.url);
        let outdated = client
            .open_room("RV02", PairingRole::Guest, Some(RoomMode::Open))
            .await
            .unwrap_err();
        assert_eq!(outdated.code, "pairing_room_not_found");
    }

    #[tokio::test]
    async fn room_expiry_ends_both_sides() {
        let double = RelayDouble::start_with(DoubleOptions {
            ttl: Some(Duration::from_millis(300)),
            ..DoubleOptions::default()
        })
        .await;
        let client = relay(&double.url);
        let host = client.open_room("EXP1", PairingRole::Host, None).await.unwrap();
        let guest = client.open_room("EXP1", PairingRole::Guest, None).await.unwrap();
        for channel in [&host, &guest] {
            assert_eq!(channel.receive(2.0).await.unwrap_err().code, "pairing_expired");
        }
        let lonely = client.open_room("EXP2", PairingRole::Host, None).await.unwrap();
        assert_eq!(lonely.wait_for_peer(2.0).await.unwrap_err().code, "pairing_expired");
        assert!(
            double
                .state
                .lock()
                .events
                .contains(&("room_expired".to_string(), "EXP1".to_string()))
        );
        host.close().await;
        guest.close().await;
        lonely.close().await;
    }

    #[tokio::test]
    async fn oversized_frame_from_the_peer_ends_the_room() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        let host = client.open_room("BG01", PairingRole::Host, None).await.unwrap();
        let guest = client.open_room("BG01", PairingRole::Guest, None).await.unwrap();
        host.wait_for_peer(1.0).await.unwrap();
        // The client never sends an oversized frame; `0xFE` makes the double treat this one as such.
        host.send(&[0xFE]).await.unwrap();
        assert_eq!(host.receive(2.0).await.unwrap_err().code, "pairing_protocol");
        assert_eq!(guest.receive(2.0).await.unwrap_err().code, "pairing_peer_left");
        assert!(
            double
                .state
                .lock()
                .events
                .contains(&("frame_rejected".to_string(), "message_too_large".to_string()))
        );
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn rate_limited_relay_maps_to_pairing_rate_limited() {
        let double = RelayDouble::start_with(DoubleOptions {
            rate_limit: Some(1),
            ..DoubleOptions::default()
        })
        .await;
        let client = relay(&double.url);
        let first = client.open_room("RT01", PairingRole::Host, None).await.unwrap();
        let limited = client.open_room("RT02", PairingRole::Host, None).await.unwrap_err();
        assert_eq!(limited.code, "pairing_rate_limited");
        first.close().await;
    }

    #[tokio::test]
    async fn a_healthy_relay_is_available() {
        let double = RelayDouble::start().await;
        assert!(relay(&double.url).available().await);
    }

    #[tokio::test]
    async fn frame_limits_are_enforced_before_sending() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        let host = client.open_room("MX01", PairingRole::Host, None).await.unwrap();
        assert_eq!(host.send(b"\x01too early").await.unwrap_err().code, "pairing_protocol");
        let guest = client.open_room("MX01", PairingRole::Guest, None).await.unwrap();
        host.wait_for_peer(1.0).await.unwrap();
        assert_eq!(
            host.send(&vec![b'x'; MAX_FRAME_BYTES + 1]).await.unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(host.send(b"").await.unwrap_err().code, "validation_failed");
        host.send(&vec![b'x'; MAX_FRAME_BYTES]).await.unwrap();
        assert_eq!(guest.receive(1.0).await.unwrap().len(), MAX_FRAME_BYTES);
        for index in 0..MAX_FRAMES_PER_SIDE - 1 {
            host.send(&[(index % 256) as u8]).await.unwrap();
        }
        assert_eq!(host.send(b"one too many").await.unwrap_err().code, "pairing_protocol");
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn a_relay_that_forwards_oversized_frames_is_a_protocol_error() {
        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        let host = client.open_room("WX01", PairingRole::Host, None).await.unwrap();
        let guest = client.open_room("WX01", PairingRole::Guest, None).await.unwrap();
        guest.wait_for_peer(1.0).await.unwrap();
        guest.send(&[0xFF]).await.unwrap();
        assert_eq!(host.receive(2.0).await.unwrap_err().code, "pairing_protocol");
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn unreachable_relay_and_configuration() {
        let unreachable = relay("ws://127.0.0.1:9");
        let down = unreachable
            .open_room("RT03", PairingRole::Host, None)
            .await
            .unwrap_err();
        assert_eq!(down.code, "pairing_relay_unavailable");
        assert!(!unreachable.available().await);

        let disabled = relay("");
        assert!(!disabled.available().await);
        let off = disabled.open_room("K7Q2", PairingRole::Host, None).await.unwrap_err();
        assert_eq!(off.code, "pairing_relay_unavailable");
        assert_eq!(off.details.get("reason"), Some(&Value::from("relay_not_configured")));
        let insecure = relay("ws://relay.example.com");
        let rejected = insecure.open_room("K7Q2", PairingRole::Host, None).await.unwrap_err();
        assert_eq!(rejected.details.get("reason"), Some(&Value::from("relay_url_invalid")));

        let double = RelayDouble::start().await;
        let client = relay(&double.url);
        assert_eq!(
            client
                .open_room("k7q2", PairingRole::Host, None)
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
    }
}
