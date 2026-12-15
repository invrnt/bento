//! Dedicated MTProto upload connections tuned for high-throughput encrypted blobs.
//!
//! `grammers-mtsender`'s default `SenderPool` compresses every outgoing request over 512 bytes with gzip and wraps
//! packets with CRC32 (`transport::Full`). For 512 KiB `upload.saveBigFilePart` calls carrying AES-256-GCM
//! ciphertext, gzip burns CPU and stalls the I/O loop only to discard the incompressible output, and each call
//! clones the 512 KiB body inside the retry loop.
//!
//! [`FastUploadSender`] speaks MTProto 2.0 directly over `grammers_mtproto::connection::State` with:
//! - `compression_threshold(None)` (zero wasted DEFLATE on ciphertext),
//! - `transport::Full` (same framing as the main client),
//! - `TCP_NODELAY`,
//! - zero-clone request handoff, pipelined writes/reads, and a bounded per-part / stall timeout so a dead socket
//!   never freezes an upload.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use grammers_mtproto::connection::State;
use grammers_mtproto::{MAX_REQUEST_SIZE, MsgId, mtp, transport};
use grammers_mtsender::{InvocationError, RpcError};
use grammers_tl_types::{self as tl, Deserializable, Serializable};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, warn};
use zeroize::Zeroizing;

use super::errors::MtprotoError;
use super::upload::{PartRequest, PartSender};

// grammers-mtproto 0.12 Abridged treats a negative first payload word in short replies as a
// transport status, even when the word belongs to the encrypted envelope's auth_key_id.
type UploadTransport = transport::Full;

/// Connect + `initConnection` timeout for a dedicated upload socket.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one `saveFilePart`/`saveBigFilePart` call waits before failing over to another connection.
pub const PART_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
/// If a socket has in-flight requests and neither reads nor writes a single byte for this long, reset it.
pub const SOCKET_STALL_TIMEOUT: Duration = Duration::from_secs(45);
const PING_DELAY: Duration = Duration::from_secs(45);
const NO_PING_DISCONNECT: i32 = 75;

/// Endpoint and `initConnection` metadata for a dedicated upload connection on the account's home DC.
#[derive(Clone)]
pub struct FastUploadConfig {
    pub address: SocketAddr,
    pub auth_key: Zeroizing<[u8; 256]>,
    pub api_id: i32,
    pub device_model: String,
    pub system_version: String,
    pub app_version: String,
}

impl std::fmt::Debug for FastUploadConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FastUploadConfig")
            .field("address", &self.address)
            .field("api_id", &self.api_id)
            .field("auth_key", &"<redacted>")
            .finish()
    }
}

struct RpcCall {
    body: Vec<u8>,
    tx: oneshot::Sender<Result<Vec<u8>, MtprotoError>>,
}

struct Inner {
    tx: mpsc::UnboundedSender<RpcCall>,
    alive: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        self.task.abort();
    }
}

/// One lazy, self-reconnecting, pipelined upload-only MTProto connection. Cheap to clone; [`Self::disconnect`]
/// closes the socket and stops its background task.
#[derive(Clone)]
pub struct FastUploadSender {
    inner: Arc<Inner>,
    request_timeout: Duration,
}

impl FastUploadSender {
    /// Create a lazy upload connection. Nothing touches the network until the first [`PartSender::send_part`].
    /// Must be called inside a tokio runtime.
    pub fn new(config: FastUploadConfig) -> Self {
        Self::with_timeouts(config, CONNECT_TIMEOUT, PART_REQUEST_TIMEOUT, SOCKET_STALL_TIMEOUT)
    }

    pub fn with_timeouts(
        config: FastUploadConfig,
        connect_timeout: Duration,
        request_timeout: Duration,
        stall_timeout: Duration,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(run_connection(
            config,
            rx,
            Arc::clone(&alive),
            connect_timeout,
            stall_timeout,
        ));
        Self {
            inner: Arc::new(Inner { tx, alive, task }),
            request_timeout,
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn is_alive(&self) -> bool {
        self.inner.alive.load(Ordering::SeqCst) && !self.inner.task.is_finished()
    }

    pub fn disconnect(&self) {
        self.inner.alive.store(false, Ordering::SeqCst);
        self.inner.task.abort();
    }

    async fn invoke_raw(&self, body: Vec<u8>) -> Result<Vec<u8>, MtprotoError> {
        if body.len() > MAX_REQUEST_SIZE {
            return Err(MtprotoError::Io(io::Error::other("upload request body is too large")));
        }
        if !self.is_alive() {
            return Err(MtprotoError::Invocation(InvocationError::Dropped(
                "upload connection closed",
            )));
        }
        let (tx, rx) = oneshot::channel();
        self.inner
            .tx
            .send(RpcCall { body, tx })
            .map_err(|_| MtprotoError::Invocation(InvocationError::Dropped("upload connection closed")))?;
        match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(MtprotoError::Invocation(InvocationError::Dropped(
                "upload connection reset",
            ))),
            Err(_) => Err(MtprotoError::Timeout),
        }
    }
}

#[async_trait]
impl PartSender for FastUploadSender {
    async fn send_part(&self, request: PartRequest) -> Result<bool, MtprotoError> {
        let body = match request {
            PartRequest::Small {
                file_id,
                file_part,
                bytes,
            } => tl::functions::upload::SaveFilePart {
                file_id,
                file_part,
                bytes,
            }
            .to_bytes(),
            PartRequest::Big {
                file_id,
                file_part,
                file_total_parts,
                bytes,
            } => tl::functions::upload::SaveBigFilePart {
                file_id,
                file_part,
                file_total_parts,
                bytes,
            }
            .to_bytes(),
        };
        let response = self.invoke_raw(body).await?;
        bool::from_bytes(&response)
            .map_err(|error| MtprotoError::Io(io::Error::new(io::ErrorKind::InvalidData, error.to_string())))
    }
}

#[derive(Clone, Copy, Debug)]
struct MsgIdPair {
    msg_id: MsgId,
    container_msg_id: MsgId,
}

impl MsgIdPair {
    fn new(msg_id: MsgId) -> Self {
        Self {
            msg_id,
            container_msg_id: msg_id,
        }
    }
}

enum ReqState {
    NotSerialized,
    Serialized(MsgIdPair),
    Sent(MsgIdPair),
}

struct InFlight {
    body: Vec<u8>,
    state: ReqState,
    tx: oneshot::Sender<Result<Vec<u8>, MtprotoError>>,
}

impl InFlight {
    fn new(call: RpcCall) -> Self {
        Self {
            body: call.body,
            state: ReqState::NotSerialized,
            tx: call.tx,
        }
    }
}

fn init_connection_bytes(config: &FastUploadConfig) -> Vec<u8> {
    tl::functions::InvokeWithLayer {
        layer: tl::LAYER,
        query: tl::functions::InitConnection {
            api_id: config.api_id,
            device_model: config.device_model.clone(),
            system_version: config.system_version.clone(),
            app_version: config.app_version.clone(),
            system_lang_code: "en".into(),
            lang_pack: String::new(),
            lang_code: "en".into(),
            proxy: None,
            params: None,
            query: tl::functions::help::GetConfig {},
        },
    }
    .to_bytes()
}

fn next_ping_id() -> i64 {
    static LAST_ID: AtomicI64 = AtomicI64::new(0);
    let current = LAST_ID.fetch_add(1, Ordering::SeqCst);
    if current != 0 {
        return current;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(1);
    let _ = LAST_ID.compare_exchange(1, now, Ordering::SeqCst, Ordering::SeqCst);
    LAST_ID.fetch_add(1, Ordering::SeqCst)
}

async fn run_connection(
    config: FastUploadConfig,
    mut rx: mpsc::UnboundedReceiver<RpcCall>,
    alive: Arc<AtomicBool>,
    connect_timeout: Duration,
    stall_timeout: Duration,
) {
    'outer: while let Some(first) = rx.recv().await {
        let mut pending = vec![first];
        while let Ok(more) = rx.try_recv() {
            pending.push(more);
        }
        pending.retain(|call| !call.tx.is_closed());
        if pending.is_empty() {
            continue;
        }

        let mut stream = match tokio::time::timeout(connect_timeout, TcpStream::connect(config.address)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                stream
            }
            Ok(Err(error)) => {
                fail_calls(pending, io_kind_error(&error));
                continue;
            }
            Err(_) => {
                fail_calls(pending, MtprotoError::Timeout);
                continue;
            }
        };

        let mut state = State::new(
            UploadTransport::new(),
            mtp::Encrypted::build()
                .compression_threshold(None)
                .finish(*config.auth_key),
        );

        if let Err(error) =
            run_handshake(&mut stream, &mut state, init_connection_bytes(&config), connect_timeout).await
        {
            debug!("Fast upload connection handshake failed: {error}");
            fail_calls(pending, error);
            continue;
        }

        let mut requests: Vec<InFlight> = pending.into_iter().map(InFlight::new).collect();
        let mut next_ping = Instant::now() + PING_DELAY;
        let mut last_activity = Instant::now();

        loop {
            requests.retain(|req| !matches!(req.state, ReqState::NotSerialized) || !req.tx.is_closed());
            try_fill_write(&mut state, &mut requests);
            let stall_deadline = if requests.is_empty() {
                None
            } else {
                Some(last_activity + stall_timeout)
            };

            let step = {
                let (mut reader, mut writer) = stream.split();
                let (read_buf, write_buf) = state.io_buffers();
                let has_write = !write_buf.is_empty();
                let stall = async {
                    match stall_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    result = writer.write(write_buf), if has_write => {
                        match result {
                            Ok(0) => Step::Error(io_reset("wrote 0 bytes")),
                            Ok(written) => Step::Written(written),
                            Err(error) => Step::Error(MtprotoError::Io(error)),
                        }
                    }
                    result = reader.read(read_buf) => {
                        match result {
                            Ok(read) => Step::Read(read),
                            Err(error) => Step::Error(MtprotoError::Io(error)),
                        }
                    }
                    incoming = rx.recv() => {
                        match incoming {
                            Some(call) => Step::Incoming(call),
                            None => Step::Closed,
                        }
                    }
                    () = tokio::time::sleep_until(next_ping) => Step::Ping,
                    () = stall => Step::Error(MtprotoError::Timeout),
                }
            };

            match step {
                Step::Written(n) => {
                    last_activity = Instant::now();
                    on_net_write(&mut state, &mut requests, n);
                }
                Step::Read(n) => {
                    last_activity = Instant::now();
                    if let Err(error) = on_net_read(&mut state, &mut requests, n) {
                        fail_in_flight(requests, error);
                        break;
                    }
                }
                Step::Incoming(call) => {
                    if requests.is_empty() {
                        last_activity = Instant::now();
                    }
                    if !call.tx.is_closed() {
                        requests.push(InFlight::new(call));
                    }
                    while let Ok(more) = rx.try_recv() {
                        if !more.tx.is_closed() {
                            requests.push(InFlight::new(more));
                        }
                    }
                }
                Step::Ping => {
                    enqueue_ping(&mut requests);
                    next_ping = Instant::now() + PING_DELAY;
                }
                Step::Closed => {
                    let _ = stream.shutdown().await;
                    break 'outer;
                }
                Step::Error(error) => {
                    warn!("Fast upload connection reset ({} in flight): {error}", requests.len());
                    fail_in_flight(requests, error);
                    let _ = stream.shutdown().await;
                    break;
                }
            }
        }
    }
    alive.store(false, Ordering::SeqCst);
}

enum Step {
    Written(usize),
    Read(usize),
    Incoming(RpcCall),
    Ping,
    Closed,
    Error(MtprotoError),
}

/// Complete `InvokeWithLayer(InitConnection(help::GetConfig))` before sending file parts.
async fn run_handshake(
    stream: &mut TcpStream,
    state: &mut State<UploadTransport, mtp::Encrypted>,
    init_body: Vec<u8>,
    timeout: Duration,
) -> Result<(), MtprotoError> {
    let (tx, mut rx) = oneshot::channel();
    let mut requests = vec![InFlight::new(RpcCall { body: init_body, tx })];
    let deadline = Instant::now() + timeout;
    loop {
        try_fill_write(state, &mut requests);
        let step = {
            let (mut reader, mut writer) = stream.split();
            let (read_buf, write_buf) = state.io_buffers();
            let has_write = !write_buf.is_empty();
            tokio::select! {
                result = writer.write(write_buf), if has_write => {
                    match result {
                        Ok(0) => Err(io_reset("wrote 0 bytes")),
                        Ok(n) => Ok(HandshakeIo::Written(n)),
                        Err(error) => Err(MtprotoError::Io(error)),
                    }
                }
                result = reader.read(read_buf) => {
                    match result {
                        Ok(n) => Ok(HandshakeIo::Read(n)),
                        Err(error) => Err(MtprotoError::Io(error)),
                    }
                }
                () = tokio::time::sleep_until(deadline) => Err(MtprotoError::Timeout),
            }
        }?;
        match step {
            HandshakeIo::Written(n) => on_net_write(state, &mut requests, n),
            HandshakeIo::Read(n) => on_net_read(state, &mut requests, n)?,
        }
        match rx.try_recv() {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(error)) => return Err(error),
            Err(oneshot::error::TryRecvError::Empty) => {}
            Err(oneshot::error::TryRecvError::Closed) => {
                return Err(io_reset("handshake channel closed"));
            }
        }
    }
}

enum HandshakeIo {
    Written(usize),
    Read(usize),
}

fn try_fill_write(state: &mut State<UploadTransport, mtp::Encrypted>, requests: &mut [InFlight]) {
    if !state.can_buffer_requests() {
        return;
    }
    for req in requests
        .iter_mut()
        .filter(|req| matches!(req.state, ReqState::NotSerialized))
    {
        if let Some(msg_id) = state.buffer_request(&req.body) {
            req.state = ReqState::Serialized(MsgIdPair::new(msg_id));
        } else {
            break;
        }
    }
    if let Some(container_msg_id) = state.pack_outgoing_buffer() {
        for req in requests.iter_mut() {
            if let ReqState::Serialized(ref mut pair) = req.state {
                pair.container_msg_id = container_msg_id;
            }
        }
    }
}

fn on_net_write(state: &mut State<UploadTransport, mtp::Encrypted>, requests: &mut [InFlight], n: usize) {
    if state.handle_net_write(n) {
        for req in requests.iter_mut() {
            if let ReqState::Serialized(pair) = req.state {
                req.state = ReqState::Sent(pair);
            }
        }
    }
}

fn on_net_read(
    state: &mut State<UploadTransport, mtp::Encrypted>,
    requests: &mut Vec<InFlight>,
    n: usize,
) -> Result<(), MtprotoError> {
    state.handle_net_read(n).map_err(MtprotoError::Io)?;
    while let Some(unpacked) = state.unpack_next() {
        let items = unpacked.map_err(|error| MtprotoError::Io(io::Error::other(error.to_string())))?;
        for item in items {
            match item {
                mtp::Deserialization::RpcResult(result) => {
                    if let Some(req) = pop_sent(requests, result.msg_id) {
                        let _ = req.tx.send(Ok(result.body));
                    }
                }
                mtp::Deserialization::RpcError(error) => {
                    if let Some(req) = pop_sent(requests, error.msg_id) {
                        let mut rpc = RpcError::from(error.error);
                        if req.body.len() >= 4 {
                            let id = u32::from_le_bytes([req.body[0], req.body[1], req.body[2], req.body[3]]);
                            rpc = rpc.with_caused_by(id);
                        }
                        let _ = req.tx.send(Err(MtprotoError::Invocation(InvocationError::Rpc(rpc))));
                    }
                }
                mtp::Deserialization::BadMessage(bad) => {
                    for i in (0..requests.len()).rev() {
                        match requests[i].state {
                            ReqState::Sent(pair)
                                if pair.msg_id == bad.msg_id || pair.container_msg_id == bad.msg_id =>
                            {
                                if bad.retryable() {
                                    requests[i].state = ReqState::NotSerialized;
                                } else {
                                    let req = requests.swap_remove(i);
                                    let _ = req.tx.send(Err(io_reset(bad.description())));
                                }
                            }
                            ReqState::Serialized(pair)
                                if pair.msg_id == bad.msg_id || pair.container_msg_id == bad.msg_id =>
                            {
                                let req = requests.swap_remove(i);
                                let _ = req.tx.send(Err(io_reset(bad.description())));
                            }
                            _ => {}
                        }
                    }
                }
                mtp::Deserialization::Failure(failure) => {
                    if let Some(req) = pop_sent(requests, failure.msg_id) {
                        let _ = req.tx.send(Err(io_reset(&failure.error.to_string())));
                    }
                }
                mtp::Deserialization::OwnUpdate { .. } | mtp::Deserialization::Update(_) => {}
            }
        }
    }
    Ok(())
}

fn pop_sent(requests: &mut Vec<InFlight>, msg_id: MsgId) -> Option<InFlight> {
    let index = requests
        .iter()
        .position(|req| matches!(req.state, ReqState::Sent(pair) if pair.msg_id == msg_id))?;
    Some(requests.swap_remove(index))
}

fn enqueue_ping(requests: &mut Vec<InFlight>) {
    let (tx, _rx) = oneshot::channel();
    requests.push(InFlight::new(RpcCall {
        body: tl::functions::PingDelayDisconnect {
            ping_id: next_ping_id(),
            disconnect_delay: NO_PING_DISCONNECT,
        }
        .to_bytes(),
        tx,
    }));
}

fn io_reset(message: &str) -> MtprotoError {
    MtprotoError::Io(io::Error::new(io::ErrorKind::ConnectionReset, message.to_string()))
}

fn io_kind_error(error: &io::Error) -> MtprotoError {
    MtprotoError::Io(io::Error::new(error.kind(), error.to_string()))
}

fn fail_calls(calls: Vec<RpcCall>, error: MtprotoError) {
    let message = error.to_string();
    let timeout = matches!(error, MtprotoError::Timeout);
    for call in calls {
        let err = if timeout {
            MtprotoError::Timeout
        } else {
            io_reset(&message)
        };
        let _ = call.tx.send(Err(err));
    }
}

fn fail_in_flight(requests: Vec<InFlight>, error: MtprotoError) {
    let message = error.to_string();
    let timeout = matches!(error, MtprotoError::Timeout);
    for req in requests {
        let err = if timeout {
            MtprotoError::Timeout
        } else {
            io_reset(&message)
        };
        let _ = req.tx.send(Err(err));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use tokio::net::TcpListener;

    #[test]
    fn short_handshake_reply_can_start_with_a_negative_word() {
        use grammers_mtproto::{DequeBuffer, transport::Transport};

        let mut payload = [0x42_u8; 88];
        payload[3] = 0x80;
        let mut frame = DequeBuffer::with_capacity(128, 8);
        frame.extend_back(&payload);
        transport::Full::new().pack(&mut frame);
        let mut bytes = frame.as_ref().to_vec();
        let mut reader = UploadTransport::new();
        let packet = reader.unpack(&mut bytes).unwrap();
        assert_eq!(&bytes[packet.data_range], &payload);
    }

    fn test_config(address: SocketAddr) -> FastUploadConfig {
        FastUploadConfig {
            address,
            auth_key: Zeroizing::new([42u8; 256]),
            api_id: 12345,
            device_model: "Bento test".into(),
            system_version: "Linux".into(),
            app_version: "0.4.3".into(),
        }
    }

    #[tokio::test]
    async fn sender_is_lazy_and_disconnect_stops_it() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1);
        let sender = FastUploadSender::new(test_config(addr));
        assert!(sender.is_alive());
        sender.disconnect();
        tokio::task::yield_now().await;
        assert!(!sender.is_alive());

        let err = sender
            .send_part(PartRequest::Small {
                file_id: 1,
                file_part: 0,
                bytes: vec![1, 2, 3],
            })
            .await
            .unwrap_err();
        assert!(err.is_connection());
    }

    #[tokio::test]
    async fn stalled_socket_times_out_cleanly_instead_of_hanging() {
        // Accepts TCP and never replies: handshake must time out within connect_timeout.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let sender = FastUploadSender::with_timeouts(
            test_config(addr),
            Duration::from_millis(80),
            Duration::from_millis(200),
            Duration::from_millis(80),
        );
        let err = sender
            .send_part(PartRequest::Big {
                file_id: 7,
                file_part: 0,
                file_total_parts: 1,
                bytes: vec![0u8; 1024],
            })
            .await
            .unwrap_err();
        assert!(matches!(err, MtprotoError::Timeout));
        // Still alive for future attempts after a transient timeout.
        assert!(sender.is_alive());
        sender.disconnect();
        accept.abort();
    }

    #[tokio::test]
    async fn closed_peer_fails_fast_as_connection_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
        });

        let sender = FastUploadSender::with_timeouts(
            test_config(addr),
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(2),
        );
        let err = sender
            .send_part(PartRequest::Small {
                file_id: 9,
                file_part: 0,
                bytes: vec![1, 2, 3, 4],
            })
            .await
            .unwrap_err();
        assert!(err.is_connection() || matches!(err, MtprotoError::Io(_)));
        sender.disconnect();
        let _ = accept.await;
    }

    #[test]
    fn fast_upload_config_redacts_auth_key() {
        let cfg = test_config(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443));
        let debug = format!("{cfg:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("42, 42"));
    }
}
