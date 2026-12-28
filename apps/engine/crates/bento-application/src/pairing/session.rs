//! Service-facing views and settings, plus the in-process session record and its control-flow events.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use bento_domain::account::LoginStep;
use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::pairing::{
    PairingCode, PairingPeer, PairingRole, PairingSession, PairingState, PairingTransport, PairingVaultInfo,
};
use bento_domain::vault::VaultLayout;
use bento_ports::pairing::PairingChannelPort;

use super::codec::{DEVICE_REMOVED_REASON, FALLBACK_REQUEST_TTL_SECONDS, NUMBER_MISMATCH_REASON, PAIRING_TTL_SECONDS};
use super::fallback_messages::{FallbackMessage, FallbackRequest};
use super::messages::PeerMessage;

/// Host-side check of a revealed guest ephemeral key (`adapters.security.verify_commitment`).
///
/// Arguments: `commitment`, `eph_pub`, `device_public_key`, `request_id`.
pub type CommitmentVerifier = Arc<dyn Fn(&str, &[u8], &[u8], &str) -> bool + Send + Sync>;

/// How this device introduces itself to a host before it has a device row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDeviceInfo {
    pub name: String,
    pub platform: DevicePlatform,
    pub app_version: String,
}

/// An async provider of `LocalDeviceInfo`.
pub type LocalDeviceProvider = Arc<dyn Fn() -> BoxFuture<'static, LocalDeviceInfo> + Send + Sync>;

/// `local_device: Callable[[], Awaitable[LocalDeviceInfo]] | LocalDeviceInfo`.
#[derive(Clone)]
pub enum LocalDeviceSource {
    Fixed(LocalDeviceInfo),
    Provider(LocalDeviceProvider),
}

impl From<LocalDeviceInfo> for LocalDeviceSource {
    fn from(info: LocalDeviceInfo) -> Self {
        Self::Fixed(info)
    }
}

impl fmt::Debug for LocalDeviceSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed(info) => f.debug_tuple("Fixed").field(info).finish(),
            Self::Provider(_) => f.write_str("Provider(..)"),
        }
    }
}

/// Seconds. Defaults follow the protocol; tests shrink them.
#[derive(Debug, Clone, PartialEq)]
pub struct PairingTimeouts {
    pub session_ttl: f64,
    pub step: f64,
    pub login_token_wait: f64,
    pub login_accept_attempts: i64,
    pub login_poll_interval: f64,
    pub authorization_grace: f64,
    pub terminal_retention: f64,
    pub request_ttl: f64,
    pub fallback_poll_interval: f64,
    pub review_wait: f64,
    pub nameplate_attempts: i64,
    pub cleanup: f64,
}

impl Default for PairingTimeouts {
    fn default() -> Self {
        Self {
            session_ttl: PAIRING_TTL_SECONDS,
            step: 30.0,
            login_token_wait: 30.0,
            login_accept_attempts: 3,
            login_poll_interval: 2.0,
            authorization_grace: 30.0,
            terminal_retention: 600.0,
            request_ttl: FALLBACK_REQUEST_TTL_SECONDS,
            fallback_poll_interval: 2.0,
            review_wait: 10.0,
            nameplate_attempts: 5,
            cleanup: 5.0,
        }
    }
}

/// A pairing session as shown to the local UI. `telegram_login_url` is this device's own QR login link.
#[derive(Debug, Clone, PartialEq)]
pub struct PairingView {
    pub session: PairingSession,
    pub telegram_login_url: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairingRequestView {
    pub id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub created_at: DateTime<Utc>,
}

/// `_Command.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Approve,
    Reject,
    Confirm,
    /// The person picked a number the exchange did not derive: refuse, and tell the guest why.
    Mismatch,
}

/// `_Event = _Command | _Peer | _Closed | _Fallback`.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    Command(CommandKind),
    Peer(PeerMessage),
    Closed(String),
    Fallback(FallbackMessage),
}

/// Internal control-flow signal: end the flow in `state` with an optional error code.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Abort {
    pub state: PairingState,
    pub code: Option<String>,
}

impl Abort {
    pub fn new(state: PairingState, code: Option<&str>) -> Self {
        Self {
            state,
            code: code.map(str::to_owned),
        }
    }

    pub fn with(state: PairingState, code: &str) -> Self {
        Self::new(state, Some(code))
    }
}

/// How a flow ends early: an `_Abort`, or a domain error (`PairingError` and every other `DomainError`).
#[derive(Debug, Clone)]
pub(crate) enum FlowError {
    Abort(Abort),
    Domain(DomainError),
}

impl From<Abort> for FlowError {
    fn from(abort: Abort) -> Self {
        Self::Abort(abort)
    }
}

impl From<DomainError> for FlowError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

pub(crate) type FlowResult<T = ()> = Result<T, FlowError>;

/// How a guest ends when the other device refuses it.
pub(crate) fn rejection(reason: Option<&str>) -> Abort {
    if reason == Some(DEVICE_REMOVED_REASON) {
        return Abort::with(PairingState::Failed, "pairing_device_removed");
    }
    if reason == Some(NUMBER_MISMATCH_REASON) {
        return Abort::with(PairingState::Failed, "pairing_number_mismatch");
    }
    Abort::new(PairingState::Rejected, None)
}

/// The mutable part of a session record (the fields that change while the flow runs).
pub(crate) struct SessionData {
    pub state: PairingState,
    pub peer: Option<PairingPeer>,
    pub sas: Option<Vec<String>>,
    pub telegram_login_url: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub vault: Option<PairingVaultInfo>,
    /// Number confirmation: the derived number and, on the host, whether approving needs it typed and the number
    /// the person typed.
    pub sas_number: Option<u8>,
    pub number_entry: bool,
    pub picked_number: Option<u8>,
    /// Host: this session reviews a phone sign-in request (a wrong number pauses those requests).
    pub from_phone_request: bool,
    /// Host of a phone request: the name and platform sealed in the mailbox request, sent before any number existed.
    /// The guest must join under them, so the name on the review screen cannot carry the number.
    pub expected_peer: Option<PairingPeer>,
    pub host_approved: bool,
    /// Relay sessions confirmed with the number instead of emojis (phone sign-in on both sides).
    pub confirm_number: bool,
    /// Phone sign-in guest: the number the person typed (digits). The Telegram account the host signs this device
    /// in to must have it, or nothing is installed.
    pub expected_phone: Option<String>,
    pub confirmed: bool,
    pub has_task: bool,
    pub pump: Option<JoinHandle<()>>,
    pub channel: Option<Arc<dyn PairingChannelPort>>,
    pub cleanup_layout: Option<VaultLayout>,
    pub cleanup_ids: BTreeSet<i64>,
    pub finished_at: Option<Instant>,
    pub cleaned: bool,
}

/// One pairing session of this process (`_Session`). Shared between the service and its background task.
pub(crate) struct Session {
    pub id: String,
    pub role: PairingRole,
    pub transport: PairingTransport,
    pub expires_at: DateTime<Utc>,
    pub deadline: Instant,
    pub code: Option<PairingCode>,
    pub request_id: Option<String>,
    /// This device displays `code` (it generated it); a host that scanned the code never echoes it.
    pub shows_code: bool,
    pub data: Mutex<SessionData>,
    pub events_tx: mpsc::UnboundedSender<Event>,
    pub events_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<Event>>,
    /// Bumped on every state change.
    pub changed: watch::Sender<u64>,
    /// `task.cancel()`.
    pub cancel: CancellationToken,
    /// True once the background task returned (after cleanup).
    pub task_done: watch::Sender<bool>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let data = self.data.lock();
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("role", &self.role)
            .field("transport", &self.transport)
            .field("state", &data.state)
            .field("error_code", &data.error_code)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

pub(crate) struct NewSession {
    pub id: String,
    pub role: PairingRole,
    pub transport: PairingTransport,
    pub expires_at: DateTime<Utc>,
    pub deadline: Instant,
    pub code: Option<PairingCode>,
    pub request_id: Option<String>,
    pub shows_code: bool,
}

impl Session {
    pub fn new(spec: NewSession) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (changed, _) = watch::channel(0u64);
        let (task_done, _) = watch::channel(false);
        Self {
            id: spec.id,
            role: spec.role,
            transport: spec.transport,
            expires_at: spec.expires_at,
            deadline: spec.deadline,
            code: spec.code,
            request_id: spec.request_id,
            shows_code: spec.shows_code,
            data: Mutex::new(SessionData {
                state: PairingState::Waiting,
                peer: None,
                sas: None,
                telegram_login_url: None,
                error_code: None,
                error_message: None,
                vault: None,
                sas_number: None,
                number_entry: false,
                picked_number: None,
                from_phone_request: false,
                expected_peer: None,
                host_approved: false,
                confirm_number: false,
                expected_phone: None,
                confirmed: false,
                has_task: false,
                pump: None,
                channel: None,
                cleanup_layout: None,
                cleanup_ids: BTreeSet::new(),
                finished_at: None,
                cleaned: false,
            }),
            events_tx,
            events_rx: tokio::sync::Mutex::new(events_rx),
            changed,
            cancel: CancellationToken::new(),
            task_done,
        }
    }

    pub fn state(&self) -> PairingState {
        self.data.lock().state
    }

    pub fn is_terminal(&self) -> bool {
        self.state().terminal()
    }

    /// `session.events.put_nowait(event)`; the receiver lives as long as the session.
    pub fn push(&self, event: Event) {
        let _ = self.events_tx.send(event);
    }
}

/// Login steps the guest never replaces with a fresh QR login.
pub(crate) fn login_in_flight(step: LoginStep) -> bool {
    matches!(step, LoginStep::CodeRequired | LoginStep::PasswordRequired)
}

#[derive(Default)]
pub(crate) struct GuestLogin {
    pub authorized: bool,
    pub sent_token: Option<Vec<u8>>,
    pub want_token: bool,
    pub login_failed: bool,
    pub grace_deadline: Option<Instant>,
}

impl fmt::Debug for GuestLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestLogin")
            .field("authorized", &self.authorized)
            .field("want_token", &self.want_token)
            .field("login_failed", &self.login_failed)
            .finish_non_exhaustive()
    }
}

/// Host-side cursor over pairing messages in the Sync channel, shared by listing and reviews.
///
/// The lock that serialises scans lives next to this record in `PairingCore`.
#[derive(Default)]
pub(crate) struct FallbackIndex {
    pub vault_id: Option<String>,
    pub cursor: Option<i64>,
    /// Ordered by insertion is not needed: listings sort by message id.
    pub requests: HashMap<String, FallbackRequest>,
    pub answered: HashSet<String>,
    /// Requests whose guest already revealed its key, i.e. accepted some device's offer.
    pub revealed: HashSet<String>,
    pub subscribers: HashMap<String, Arc<Session>>,
}

impl FallbackIndex {
    pub fn reset(&mut self, vault_id: &str) {
        self.vault_id = Some(vault_id.to_owned());
        self.cursor = None;
        self.requests.clear();
        self.answered.clear();
        self.revealed.clear();
    }
}

pub(crate) fn utcnow() -> DateTime<Utc> {
    Utc::now()
}

/// States in which the SAS emojis are shown.
pub(crate) fn sas_state(state: PairingState) -> bool {
    matches!(
        state,
        PairingState::AwaitingApproval
            | PairingState::Approving
            | PairingState::NeedsTelegramLogin
            | PairingState::Bootstrapping
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejections_map_the_removed_reason() {
        assert_eq!(
            rejection(Some(DEVICE_REMOVED_REASON)),
            Abort::with(PairingState::Failed, "pairing_device_removed")
        );
        assert_eq!(
            rejection(Some(NUMBER_MISMATCH_REASON)),
            Abort::with(PairingState::Failed, "pairing_number_mismatch")
        );
        assert_eq!(rejection(Some("other")), Abort::new(PairingState::Rejected, None));
        assert_eq!(rejection(None), Abort::new(PairingState::Rejected, None));
    }

    #[test]
    fn default_timeouts_follow_the_protocol() {
        let timeouts = PairingTimeouts::default();
        assert_eq!(timeouts.session_ttl, 600.0);
        assert_eq!(timeouts.request_ttl, 900.0);
        assert_eq!(timeouts.nameplate_attempts, 5);
    }

    #[test]
    fn sas_is_shown_only_while_approving() {
        assert!(sas_state(PairingState::AwaitingApproval));
        assert!(sas_state(PairingState::Bootstrapping));
        assert!(!sas_state(PairingState::Connected));
        assert!(!sas_state(PairingState::Completed));
    }
}
