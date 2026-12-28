//! State shared by every pairing flow: dependencies, the session table and state machine, and device checks.
//! The relay and fallback flows share one `PairingCore` struct whose
//! `impl` blocks are split across `core.rs`, `relay_flow.rs` and `fallback_flow.rs`; `PairingService` wraps it.

use std::collections::{BTreeSet, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::time::Instant;

use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingCode, PairingRole, PairingSession, PairingState, PairingTransport, can_transition};
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::REMOVED_DEVICES;
use bento_domain::vault::{VaultState, VaultStatus};
use bento_ports::device::NotifierPort;
use bento_ports::pairing::{DeviceRepositoryPort, PairingRelayPort};
use bento_ports::security::{PairingCryptoFactoryPort, VaultCryptoPort};
use bento_ports::sync::SyncStateRepositoryPort;
use bento_ports::telegram::{TelegramAccountPort, VaultTransportPort};
use bento_ports::vault::{VaultContext, VaultSessionPort};

use super::codec::{error_message, pairing_error, pairing_error_with};
use super::phone::{PhoneDeps, PhoneState};
use super::session::{
    Abort, CommitmentVerifier, Event, FallbackIndex, FlowError, FlowResult, LocalDeviceInfo, LocalDeviceSource,
    NewSession, PairingTimeouts, PairingView, Session, sas_state, utcnow,
};

const LOG_TARGET: &str = "bento.pairing";

/// Wall clock used for `expires_at` and request ages (tests pin it).
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// A flow coroutine handed to `start` (`Coroutine[Any, Any, None]`).
pub(crate) type Flow = BoxFuture<'static, FlowResult>;

/// Constructor arguments of `PairingService`.
#[derive(Clone)]
pub struct PairingDeps {
    pub relay: Arc<dyn PairingRelayPort>,
    pub crypto: Arc<dyn PairingCryptoFactoryPort>,
    pub vault_crypto: Arc<dyn VaultCryptoPort>,
    pub vault: Arc<dyn VaultSessionPort>,
    pub account: Arc<dyn TelegramAccountPort>,
    pub transport: Arc<dyn VaultTransportPort>,
    pub devices: Arc<dyn DeviceRepositoryPort>,
    pub verify_commitment: CommitmentVerifier,
    pub local_device: LocalDeviceSource,
    pub sync_state: Option<Arc<dyn SyncStateRepositoryPort>>,
    pub timeouts: Option<PairingTimeouts>,
    pub clock: Option<Clock>,
    pub notifier: Option<Arc<dyn NotifierPort>>,
    /// Phone sign-in through relay mailboxes; `None` turns it off.
    pub phone: Option<PhoneDeps>,
}

/// Base of `PairingService`; the relay and fallback flows are further `impl` blocks over it.
pub struct PairingCore {
    pub(crate) relay: Arc<dyn PairingRelayPort>,
    pub(crate) notifier: Option<Arc<dyn NotifierPort>>,
    pub(crate) crypto: Arc<dyn PairingCryptoFactoryPort>,
    pub(crate) vault_crypto: Arc<dyn VaultCryptoPort>,
    pub(crate) vault: Arc<dyn VaultSessionPort>,
    pub(crate) account: Arc<dyn TelegramAccountPort>,
    pub(crate) transport: Arc<dyn VaultTransportPort>,
    pub(crate) devices: Arc<dyn DeviceRepositoryPort>,
    pub(crate) verify_commitment: CommitmentVerifier,
    pub(crate) local_device: LocalDeviceSource,
    pub(crate) sync_state: Option<Arc<dyn SyncStateRepositoryPort>>,
    pub(crate) timeouts: PairingTimeouts,
    pub(crate) clock: Clock,
    pub(crate) sessions: Mutex<HashMap<String, Arc<Session>>>,
    pub(crate) index: Mutex<FallbackIndex>,
    /// `_FallbackIndex.lock`: serialises scans of the Sync channel.
    pub(crate) index_lock: tokio::sync::Mutex<()>,
    pub(crate) closed: AtomicBool,
    pub(crate) phone: Option<PhoneDeps>,
    pub(crate) phone_state: Mutex<PhoneState>,
    /// Serialises mailbox fetches and registrations.
    pub(crate) phone_lock: tokio::sync::Mutex<()>,
    weak_self: Weak<PairingCore>,
}

impl std::fmt::Debug for PairingCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PairingService(sessions={})", self.sessions.lock().len())
    }
}

/// Seconds (possibly negative or huge) as a `Duration` for timeouts.
pub(crate) fn seconds(value: f64) -> Duration {
    if value.is_finite() && value > 0.0 {
        Duration::from_secs_f64(value.min(1.0e9))
    } else {
        Duration::ZERO
    }
}

impl PairingCore {
    pub fn new(deps: PairingDeps) -> Arc<Self> {
        Arc::new_cyclic(|weak| Self {
            relay: deps.relay,
            notifier: deps.notifier,
            crypto: deps.crypto,
            vault_crypto: deps.vault_crypto,
            vault: deps.vault,
            account: deps.account,
            transport: deps.transport,
            devices: deps.devices,
            verify_commitment: deps.verify_commitment,
            local_device: deps.local_device,
            sync_state: deps.sync_state,
            timeouts: deps.timeouts.unwrap_or_default(),
            clock: deps.clock.unwrap_or_else(|| Arc::new(utcnow)),
            sessions: Mutex::new(HashMap::new()),
            index: Mutex::new(FallbackIndex::default()),
            index_lock: tokio::sync::Mutex::new(()),
            closed: AtomicBool::new(false),
            phone: deps.phone,
            phone_state: Mutex::new(PhoneState::default()),
            phone_lock: tokio::sync::Mutex::new(()),
            weak_self: weak.clone(),
        })
    }

    /// A strong handle on this core for background tasks (the service always holds one).
    pub(crate) fn arc(&self) -> Arc<Self> {
        self.weak_self.upgrade().expect("PairingCore is always owned by an Arc")
    }

    pub(crate) fn clock_now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    // Grants ------------------------------------------------------------------------------------

    pub(crate) fn open_grant(
        &self,
        identity: &DeviceIdentity,
        sealed: &[u8],
        vault_id: &str,
        aad: &str,
    ) -> Result<VaultKeyring, Abort> {
        let invalid = || Abort::with(PairingState::Failed, "pairing_grant_invalid");
        let plaintext = self
            .vault_crypto
            .open_sealed(identity, sealed, aad.as_bytes())
            .map_err(|_| invalid())?;
        let keyring = self
            .vault_crypto
            .keyring_from_bytes(&plaintext)
            .map_err(|_| invalid())?;
        if keyring.vault_id != vault_id {
            return Err(invalid());
        }
        Ok(keyring)
    }

    // Shared helpers ---------------------------------------------------------------------------

    /// A guest may not impersonate this device or an active device with another key, nor reuse a removed id.
    pub(crate) async fn check_new_device(
        &self,
        device_id: &str,
        public_key: &[u8],
        context: &VaultContext,
    ) -> Result<(), DomainError> {
        if device_id == context.device.device_id {
            return Err(pairing_error("pairing_protocol"));
        }
        let existing = self.devices.get(device_id).await?;
        if let Some(device) = &existing {
            if device.active() && device.public_key != b64url_encode(public_key) {
                return Err(pairing_error("pairing_protocol"));
            }
        }
        self.refuse_removed_device(device_id, existing.as_ref()).await
    }

    /// Removal is final for a device id: re-adding it would revive the grants and access other devices
    /// already refuse. The guest has to join with a new identity, i.e. a new id.
    pub(crate) async fn refuse_removed_device(
        &self,
        device_id: &str,
        existing: Option<&Device>,
    ) -> Result<(), DomainError> {
        if existing.is_some_and(|device| !device.active()) {
            return Err(pairing_error("pairing_device_removed"));
        }
        if self.remembered_removed_device_ids().await?.contains(device_id) {
            return Err(pairing_error("pairing_device_removed"));
        }
        Ok(())
    }

    /// Ids listed as removed by accepted keys messages (`sync_state`), even without a registry row.
    pub(crate) async fn remembered_removed_device_ids(&self) -> Result<BTreeSet<String>, DomainError> {
        let Some(sync_state) = &self.sync_state else {
            return Ok(BTreeSet::new());
        };
        let raw = sync_state.get_value(REMOVED_DEVICES).await?;
        let Some(raw) = raw.filter(|text| !text.is_empty()) else {
            return Ok(BTreeSet::new());
        };
        let stored: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(value) => value,
            Err(_) => return Ok(BTreeSet::new()),
        };
        Ok(match stored {
            serde_json::Value::Array(items) => items
                .into_iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect(),
            _ => BTreeSet::new(),
        })
    }

    pub(crate) async fn record_device(
        &self,
        device_id: &str,
        name: &str,
        platform: DevicePlatform,
        public_key: &[u8],
        authorization_hash: Option<i64>,
    ) -> Result<(), DomainError> {
        let existing = self.devices.get(device_id).await?;
        // Never clears `removed_at`: checked before every grant, and again here.
        self.refuse_removed_device(device_id, existing.as_ref()).await?;
        let now = self.clock_now();
        let telegram_auth_hash =
            authorization_hash.or_else(|| existing.as_ref().and_then(|device| device.telegram_auth_hash));
        let device = Device {
            id: device_id.to_owned(),
            name: name.to_owned(),
            platform,
            public_key: b64url_encode(public_key),
            added_at: now,
            telegram_auth_hash,
            last_seen_at: Some(now),
            removed_at: None,
            current: false,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        };
        self.devices.save(&device).await
    }

    pub(crate) async fn require_not_paired(&self) -> Result<VaultStatus, DomainError> {
        let status = self.vault.status().await?;
        if matches!(status.state, VaultState::Ready | VaultState::Bootstrapping) {
            return Err(pairing_error_with(
                "pairing_already_paired",
                "This device already has access to the vault",
            ));
        }
        Ok(status)
    }

    pub(crate) async fn local_info(&self) -> Result<LocalDeviceInfo, DomainError> {
        let info = match &self.local_device {
            LocalDeviceSource::Fixed(info) => info.clone(),
            LocalDeviceSource::Provider(provider) => provider().await,
        };
        for device in self.devices.list(false).await? {
            if device.current {
                return Ok(LocalDeviceInfo {
                    name: device.name,
                    platform: device.platform,
                    app_version: info.app_version,
                });
            }
        }
        Ok(info)
    }

    pub(crate) fn new_session(
        &self,
        role: PairingRole,
        transport: PairingTransport,
        ttl_seconds: f64,
        code: Option<PairingCode>,
        request_id: Option<String>,
        shows_code: bool,
    ) -> Arc<Session> {
        let ttl = chrono::Duration::milliseconds((ttl_seconds * 1000.0).round() as i64);
        let session = Arc::new(Session::new(NewSession {
            id: format!("pair_{}", uuid::Uuid::new_v4().simple()),
            role,
            transport,
            expires_at: self.clock_now() + ttl,
            deadline: Self::now() + seconds(ttl_seconds),
            code,
            request_id,
            shows_code,
        }));
        self.sessions.lock().insert(session.id.clone(), Arc::clone(&session));
        session
    }

    /// Run `flow` as the session's background task.
    pub(crate) fn start(&self, session: &Arc<Session>, flow: Flow) {
        session.data.lock().has_task = true;
        let core = self.arc();
        let session = Arc::clone(session);
        let role = session.role;
        tokio::spawn(async move {
            core.run(&session, flow).await;
            session.task_done.send_replace(true);
            tracing::trace!(target: LOG_TARGET, "pairing-{} task ended", role.as_str());
        });
    }

    /// Run a flow; cleanup (channel close, Sync message deletion) happens before the final state is shown.
    async fn run(&self, session: &Arc<Session>, flow: Flow) {
        let outcome: Option<(PairingState, Option<String>, Option<String>)> = tokio::select! {
            biased;
            _ = session.cancel.cancelled() => Some((PairingState::Cancelled, None, None)),
            result = AssertUnwindSafe(flow).catch_unwind() => match result {
                Ok(Ok(())) => None,
                Ok(Err(FlowError::Abort(abort))) => Some((abort.state, abort.code, None)),
                Ok(Err(FlowError::Domain(error))) => {
                    let expired = error.code == "pairing_expired" || error.code == "pairing_request_expired";
                    let state = if expired { PairingState::Expired } else { PairingState::Failed };
                    Some((state, Some(error.code), Some(error.message)))
                }
                Err(_) => {
                    tracing::error!(target: LOG_TARGET, "pairing {} failed unexpectedly", session.id);
                    Some((PairingState::Failed, Some("pairing_internal".to_owned()), None))
                }
            },
        };
        self.cleanup(session).await;
        match outcome {
            Some((state, code, message)) => self.finish(session, state, code.as_deref(), message.as_deref()),
            None => {
                if !session.is_terminal() {
                    self.finish(session, PairingState::Failed, Some("pairing_internal"), None);
                }
            }
        }
    }

    pub(crate) async fn cleanup(&self, session: &Arc<Session>) {
        let (pump, channel) = {
            let mut data = session.data.lock();
            (data.pump.take(), data.channel.clone())
        };
        if let Some(pump) = pump {
            pump.abort();
        }
        if let Some(channel) = channel {
            let _ = tokio::time::timeout(seconds(self.timeouts.cleanup), channel.close()).await;
        }
        self.delete_fallback_messages(session).await;
        session.data.lock().cleaned = true;
    }

    /// The guest removes its pairing messages (and, once paired, the whole exchange) from the Sync channel.
    pub(crate) async fn delete_fallback_messages(&self, session: &Arc<Session>) {
        let (layout, ids) = {
            let mut data = session.data.lock();
            let Some(layout) = data.cleanup_layout.clone() else {
                return;
            };
            if data.cleanup_ids.is_empty() {
                return;
            }
            let ids: Vec<i64> = std::mem::take(&mut data.cleanup_ids).into_iter().collect();
            (layout, ids)
        };
        let result = tokio::time::timeout(
            seconds(self.timeouts.cleanup),
            self.transport.delete_sync_messages(&layout, &ids),
        )
        .await;
        if !matches!(result, Ok(Ok(()))) {
            // Best-effort cleanup of Sync messages.
            tracing::warn!(target: LOG_TARGET, "pairing {} could not delete its Sync messages", session.id);
        }
    }

    pub(crate) fn set(&self, session: &Session, state: PairingState, sas: Option<Vec<String>>) -> Result<(), Abort> {
        {
            let mut data = session.data.lock();
            if data.state.terminal() {
                return Err(Abort::new(data.state, data.error_code.as_deref()));
            }
            if !can_transition(data.state, state) {
                tracing::error!(
                    target: LOG_TARGET,
                    "pairing {}: invalid transition {} -> {}",
                    session.id,
                    data.state.as_str(),
                    state.as_str()
                );
                return Err(Abort::with(PairingState::Failed, "pairing_internal"));
            }
            tracing::info!(target: LOG_TARGET, "pairing {}: {} -> {}", session.id, data.state.as_str(), state.as_str());
            data.state = state;
            if let Some(sas) = sas {
                data.sas = Some(sas);
            }
        }
        self.notify(session);
        Ok(())
    }

    pub(crate) fn finish(&self, session: &Session, state: PairingState, code: Option<&str>, message: Option<&str>) {
        {
            let mut data = session.data.lock();
            if data.state.terminal() {
                return;
            }
            let (state, code) = if can_transition(data.state, state) {
                (state, code.map(str::to_owned))
            } else {
                (
                    PairingState::Failed,
                    Some(code.unwrap_or("pairing_internal").to_owned()),
                )
            };
            let suffix = code.as_deref().map(|code| format!(" ({code})")).unwrap_or_default();
            tracing::info!(
                target: LOG_TARGET,
                "pairing {}: {} -> {}{}",
                session.id,
                data.state.as_str(),
                state.as_str(),
                suffix
            );
            data.state = state;
            if state != PairingState::Completed {
                if let Some(code) = code {
                    data.error_message = Some(
                        message
                            .map(str::to_owned)
                            .unwrap_or_else(|| error_message(&code).unwrap_or("Pairing failed").to_owned()),
                    );
                    data.error_code = Some(code);
                }
            }
            data.telegram_login_url = None;
            data.finished_at = Some(Self::now());
        }
        self.notify(session);
    }

    pub(crate) fn notify(&self, session: &Session) {
        session
            .changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub(crate) async fn wait_for_change(&self, session: &Session, timeout: f64) {
        let mut changed = session.changed.subscribe();
        let _ = tokio::time::timeout(seconds(timeout), changed.changed()).await;
    }

    /// The next event of the session's queue before `deadline` (None on timeout).
    pub(crate) async fn next(&self, session: &Session, deadline: Instant) -> Option<Event> {
        if deadline <= Self::now() {
            return None;
        }
        let mut events = session.events_rx.lock().await;
        tokio::time::timeout_at(deadline, events.recv()).await.ok().flatten()
    }

    pub(crate) fn view(&self, session: &Session) -> PairingView {
        let data = session.data.lock();
        let terminal = data.state.terminal();
        let show_code = session.shows_code && !terminal;
        let login_url = if data.state == PairingState::NeedsTelegramLogin {
            data.telegram_login_url.clone()
        } else {
            None
        };
        PairingView {
            session: PairingSession {
                id: session.id.clone(),
                role: session.role,
                transport: session.transport,
                state: data.state,
                expires_at: session.expires_at,
                code: if show_code { session.code.clone() } else { None },
                peer: data.peer.clone(),
                sas: if sas_state(data.state) { data.sas.clone() } else { None },
                needs_telegram_qr: login_url.is_some(),
                error_code: data.error_code.clone(),
                vault: data.vault.clone(),
                // The host never shows the number: the person reads it on the new device and types it here.
                sas_number: if sas_state(data.state) && session.role == PairingRole::Guest {
                    data.sas_number
                } else {
                    None
                },
                number_entry: sas_state(data.state) && session.role == PairingRole::Host && data.number_entry,
                host_approved: data.host_approved && !terminal,
                via_phone: data.expected_phone.is_some(),
            },
            telegram_login_url: login_url,
            error_message: data.error_message.clone(),
        }
    }

    pub(crate) fn require_session(&self, pairing_id: &str) -> Result<Arc<Session>, DomainError> {
        self.prune();
        self.sessions
            .lock()
            .get(pairing_id)
            .cloned()
            .ok_or_else(|| pairing_error_with("pairing_not_found", "Pairing not found"))
    }

    pub(crate) fn request_session(&self, request_id: &str) -> Result<Arc<Session>, DomainError> {
        self.index
            .lock()
            .subscribers
            .get(request_id)
            .cloned()
            .ok_or_else(|| pairing_error_with("pairing_not_found", "Review this request first"))
    }

    pub(crate) fn cancel_active(&self, role: PairingRole, transport: Option<PairingTransport>) {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().values().cloned().collect();
        for session in sessions {
            if session.role != role || transport.is_some_and(|transport| session.transport != transport) {
                continue;
            }
            let state = session.state();
            if state.terminal() || !can_transition(state, PairingState::Cancelled) {
                continue;
            }
            if session.transport == PairingTransport::Telegram && session.role == PairingRole::Host {
                continue;
            }
            self.finish(&session, PairingState::Cancelled, None, None);
            if session.data.lock().has_task {
                session.cancel.cancel();
            }
        }
    }

    pub(crate) fn prune(&self) {
        let now = Self::now();
        let retention = seconds(self.timeouts.terminal_retention);
        let removed: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock();
            let expired: Vec<String> = sessions
                .iter()
                .filter(|(_, session)| {
                    session
                        .data
                        .lock()
                        .finished_at
                        .is_some_and(|finished| now.duration_since(finished) > retention)
                })
                .map(|(id, _)| id.clone())
                .collect();
            expired.iter().filter_map(|id| sessions.remove(id)).collect()
        };
        let cutoff = self.clock_now() - chrono::Duration::milliseconds((self.timeouts.request_ttl * 1000.0) as i64);
        let mut index = self.index.lock();
        for session in removed {
            if let Some(request_id) = &session.request_id {
                if index
                    .subscribers
                    .get(request_id)
                    .is_some_and(|subscriber| Arc::ptr_eq(subscriber, &session))
                {
                    index.subscribers.remove(request_id);
                }
            }
        }
        let stale: Vec<String> = index
            .requests
            .iter()
            .filter(|(request_id, request)| request.created_at < cutoff && !index.subscribers.contains_key(*request_id))
            .map(|(request_id, _)| request_id.clone())
            .collect();
        for request_id in stale {
            index.requests.remove(&request_id);
            index.answered.remove(&request_id);
            index.revealed.remove(&request_id);
        }
    }

    pub(crate) fn remaining(&self, session: &Session) -> f64 {
        session.deadline.saturating_duration_since(Self::now()).as_secs_f64()
    }

    pub(crate) fn step_remaining(&self, session: &Session) -> f64 {
        self.timeouts.step.min(self.remaining(session))
    }

    pub(crate) fn step_deadline(&self, session: &Session) -> Instant {
        session.deadline.min(Self::now() + seconds(self.timeouts.step))
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Monotonic clock (`asyncio.get_running_loop().time()`).
    pub(crate) fn now() -> Instant {
        Instant::now()
    }
}
