//! Phone sign-in through relay mailboxes (`docs/architecture/telegram-first.md` § Phone sign-in).
//!
//! Devices that already use Bento register in the relay mailbox of their account's phone number (a 16-bit bucket of
//! its hash, shared by many people), with an optional push address so the relay can wake them. A new device that is
//! not signed in to anything opens a reverse-flow room (`show_code`) and drops the room's code, sealed with a key
//! derived from the number the person typed, in that mailbox. Hosts that know the number open it, list it with the
//! Sync-channel requests and, on review, join the room (`add_device`) with number confirmation. The new device only
//! installs a vault once the Telegram account the host signed it in to has the number that was typed.
//!
//! Phone numbers, buckets, codes and registration secrets are never logged.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingCode, PairingPeer, PairingRole, PairingState, PairingTransport};
use bento_domain::sync_codec::b64url_encode;
use bento_ports::device::pairing_request;
use bento_ports::key_store::KeyStorePort;
use bento_ports::pairing::{PhoneMailboxPort, PushTarget};
use bento_ports::security::PhoneMailboxCryptoPort;

use super::codec::{domain_error, normalize_device_name, pairing_error, parse_platform, validation_failed};
use super::core::{PairingCore, seconds};
use super::service::PairingService;
use super::session::{PairingRequestView, PairingView};

#[allow(unused_imports)]
use bento_ports::telegram::TelegramAccountPort as _;
#[allow(unused_imports)]
use bento_ports::vault::VaultSessionPort as _;

const LOG_TARGET: &str = "bento.pairing";
/// Request ids of mailbox requests, to tell them apart from Sync-channel request ids (hex).
pub const PHONE_REQUEST_PREFIX: &str = "phone_";
const REGISTRATION_KEY: &str = "pairing.phone_mailbox";
const PAYLOAD_VERSION: i64 = 1;
/// Mailbox requests live 10 minutes on the relay; hosts forget them after the same time.
const PHONE_REQUEST_TTL_SECONDS: i64 = 600;
/// An open app lists requests every few seconds; the relay is asked at most this often.
const FETCH_INTERVAL_SECONDS: f64 = 15.0;
/// Registrations live 30 days on the relay; renew them daily while the app runs.
const RENEW_AFTER_HOURS: i64 = 24;
const MIN_PHONE_DIGITS: usize = 6;
const MAX_PHONE_DIGITS: usize = 15;
/// After a wrong number or "It wasn't me", this device ignores phone sign-in requests for this long: someone who only
/// knows the phone number cannot keep asking. The new device can still be added with its QR code.
pub const PHONE_PAUSE_SECONDS: f64 = 15.0 * 60.0;

/// What phone sign-in needs; `PairingDeps.phone = None` turns it off.
#[derive(Clone)]
pub struct PhoneDeps {
    pub mailbox: Arc<dyn PhoneMailboxPort>,
    pub crypto: Arc<dyn PhoneMailboxCryptoPort>,
    /// Keeps this device's registration (id, secret, push address) across restarts.
    pub key_store: Arc<dyn KeyStorePort>,
}

/// This device's registration in its account's mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredRegistration {
    pub bucket: String,
    pub device: String,
    pub secret: String,
    #[serde(default)]
    pub push: Option<PushTarget>,
    pub registered_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub(crate) struct PhoneRequest {
    pub code: PairingCode,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub created_at: DateTime<Utc>,
}

#[derive(Default)]
pub(crate) struct PhoneState {
    pub loaded: bool,
    pub registration: Option<StoredRegistration>,
    pub last_fetch: Option<Instant>,
    /// Open requests by request id (`phone_…`).
    pub requests: HashMap<String, PhoneRequest>,
    /// Reviewed, dismissed or unreadable mailbox requests, by request id.
    pub done: HashSet<String>,
    /// Phone sign-in requests are ignored until then (`PHONE_PAUSE_SECONDS`).
    pub paused_until: Option<Instant>,
}

/// `GET/PUT /pairing/phone/registration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneMailboxStatus {
    /// Registered in the mailbox of this account's phone number.
    pub registered: bool,
    /// The relay can wake this device with a push.
    pub push: bool,
}

pub fn is_phone_request(request_id: &str) -> bool {
    request_id.starts_with(PHONE_REQUEST_PREFIX)
}

/// Digits of a phone number as typed (`+57 300 123 4567`), or a validation error.
pub fn phone_digits(phone: &str) -> Result<String, DomainError> {
    if phone.chars().any(|c| !(c.is_ascii_digit() || " +-().".contains(c))) {
        return Err(validation_failed("Type the phone number of your Telegram account"));
    }
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if !(MIN_PHONE_DIGITS..=MAX_PHONE_DIGITS).contains(&digits.len()) {
        return Err(validation_failed("Type the phone number of your Telegram account"));
    }
    Ok(digits)
}

fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rng().fill(&mut buffer[..]);
    b64url_encode(&buffer)
}

fn phone_unavailable() -> DomainError {
    pairing_error("pairing_phone_unavailable")
}

fn relay_off() -> DomainError {
    let mut error = pairing_error("pairing_relay_unavailable");
    error
        .details
        .insert("reason".to_owned(), Value::from("relay_not_configured"));
    error
}

/// The sealed payload: what a host needs to join the new device's room and show who is asking.
fn request_payload(code: &PairingCode, device_name: &str, platform: DevicePlatform) -> Vec<u8> {
    json!({
        "v": PAYLOAD_VERSION,
        "code": code.format(),
        "device_name": device_name,
        "platform": platform.as_str(),
    })
    .to_string()
    .into_bytes()
}

fn parse_payload(plaintext: &[u8]) -> Option<(PairingCode, String, DevicePlatform)> {
    let value: Value = serde_json::from_slice(plaintext).ok()?;
    if value.get("v")?.as_i64()? != PAYLOAD_VERSION {
        return None;
    }
    let code = PairingCode::parse(value.get("code")?.as_str()?).ok()?;
    let device_name = normalize_device_name(value.get("device_name")?.as_str()?).ok()?;
    let platform = parse_platform(value.get("platform")?.as_str()?);
    Some((code, device_name, platform))
}

impl PairingCore {
    fn phone_deps(&self) -> Option<&PhoneDeps> {
        self.phone.as_ref()
    }

    async fn load_registration(&self, deps: &PhoneDeps) -> Option<StoredRegistration> {
        if self.phone_state.lock().loaded {
            return self.phone_state.lock().registration.clone();
        }
        let stored = match deps.key_store.get(REGISTRATION_KEY).await {
            Ok(Some(bytes)) => serde_json::from_slice::<StoredRegistration>(&bytes).ok(),
            _ => None,
        };
        let mut state = self.phone_state.lock();
        state.loaded = true;
        state.registration = stored.clone();
        stored
    }

    async fn save_registration(&self, deps: &PhoneDeps, registration: Option<StoredRegistration>) {
        let outcome = match &registration {
            Some(registration) => match serde_json::to_vec(registration) {
                Ok(bytes) => deps.key_store.put(REGISTRATION_KEY, &bytes).await,
                Err(_) => Ok(()),
            },
            None => deps.key_store.delete(REGISTRATION_KEY).await,
        };
        if let Err(error) = outcome {
            tracing::warn!(target: LOG_TARGET, "could not keep the phone mailbox registration: {}", error.code);
        }
        let mut state = self.phone_state.lock();
        state.loaded = true;
        state.registration = registration;
    }

    /// Register (or renew) this device in its account's mailbox. `push`: `Some(target)` replaces the push address,
    /// `None` keeps the stored one. Returns the bucket that was registered.
    pub(crate) async fn ensure_registered(
        &self,
        push: Option<Option<PushTarget>>,
        force: bool,
    ) -> Result<String, DomainError> {
        let deps = self.phone_deps().ok_or_else(relay_off)?;
        let phone = self.account.account_phone().await?.ok_or_else(phone_unavailable)?;
        let bucket = deps.crypto.bucket(&phone);
        let stored = self.load_registration(deps).await;
        let push = match push {
            Some(push) => push,
            None => stored.as_ref().and_then(|stored| stored.push.clone()),
        };
        let now = self.clock_now();
        if let Some(stored) = &stored {
            let fresh = now - stored.registered_at < chrono::Duration::hours(RENEW_AFTER_HOURS);
            if !force && fresh && stored.bucket == bucket && stored.push == push {
                return Ok(bucket);
            }
            if stored.bucket != bucket {
                // Another account now: leave the old mailbox.
                let _ = deps
                    .mailbox
                    .unregister(&stored.bucket, &stored.device, &stored.secret)
                    .await;
            }
        }
        let (device, secret) = match &stored {
            Some(stored) if stored.bucket == bucket => (stored.device.clone(), stored.secret.clone()),
            _ => (random_token(16), random_token(32)),
        };
        deps.mailbox.register(&bucket, &device, &secret, push.as_ref()).await?;
        self.save_registration(
            deps,
            Some(StoredRegistration {
                bucket: bucket.clone(),
                device,
                secret,
                push,
                registered_at: now,
            }),
        )
        .await;
        Ok(bucket)
    }

    /// A wrong number or "It wasn't me": drop the open phone requests and ignore new ones for a while.
    pub(crate) fn pause_phone_requests(&self) {
        let mut state = self.phone_state.lock();
        state.paused_until = Some(Self::now() + seconds(PHONE_PAUSE_SECONDS));
        let open: Vec<String> = state.requests.drain().map(|(id, _)| id).collect();
        state.done.extend(open);
        tracing::info!(target: LOG_TARGET, "phone sign-in requests paused");
    }

    fn phone_paused(&self) -> bool {
        self.phone_state
            .lock()
            .paused_until
            .is_some_and(|until| Self::now() < until)
    }

    /// Fetch and open this account's mailbox requests (at most every `FETCH_INTERVAL_SECONDS`), announcing new
    /// ones. Failures are logged and leave the known requests as they were.
    async fn refresh_phone_requests(&self, force: bool) {
        let Some(deps) = self.phone_deps().cloned() else {
            return;
        };
        let _guard = self.phone_lock.lock().await;
        if self.phone_paused() {
            return;
        }
        if !force
            && self
                .phone_state
                .lock()
                .last_fetch
                .is_some_and(|last| Self::now() < last + seconds(FETCH_INTERVAL_SECONDS))
        {
            return;
        }
        self.phone_state.lock().last_fetch = Some(Self::now());
        let bucket = match self.ensure_registered(None, false).await {
            Ok(bucket) => bucket,
            Err(error) => {
                tracing::debug!(target: LOG_TARGET, "phone mailbox not available: {}", error.code);
                return;
            }
        };
        let items = match deps.mailbox.list(&bucket).await {
            Ok(items) => items,
            Err(error) => {
                tracing::info!(target: LOG_TARGET, "could not read the phone mailbox: {}", error.code);
                return;
            }
        };
        let Ok(Some(phone)) = self.account.account_phone().await else {
            return;
        };
        let now = self.clock_now();
        let mut announce = Vec::new();
        for item in items {
            let id = format!("{PHONE_REQUEST_PREFIX}{}", item.id);
            {
                let state = self.phone_state.lock();
                if state.done.contains(&id) || state.requests.contains_key(&id) {
                    continue;
                }
            }
            let parsed = deps
                .crypto
                .open(&phone, &item.sealed)
                .and_then(|plaintext| parse_payload(&plaintext));
            let mut state = self.phone_state.lock();
            match parsed {
                // Another number in the same bucket, or garbage: never look at it again.
                None => {
                    state.done.insert(id);
                }
                Some((code, device_name, platform)) => {
                    announce.push(pairing_request(&id, &device_name, platform.as_str()));
                    state.requests.insert(
                        id,
                        PhoneRequest {
                            code,
                            device_name,
                            platform,
                            created_at: now,
                        },
                    );
                }
            }
        }
        if let Some(notifier) = &self.notifier {
            for event in announce {
                notifier.emit(event);
            }
        }
    }

    fn prune_phone_requests(&self) {
        let cutoff = self.clock_now() - chrono::Duration::seconds(PHONE_REQUEST_TTL_SECONDS);
        let mut state = self.phone_state.lock();
        let expired: Vec<String> = state
            .requests
            .iter()
            .filter(|(_, request)| request.created_at <= cutoff)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            state.requests.remove(&id);
            state.done.insert(id);
        }
    }
}

impl PairingService {
    /// Host: open mailbox requests for this account's number, oldest first. Empty when phone sign-in is off.
    pub(crate) async fn phone_requests(&self) -> Vec<PairingRequestView> {
        let core = &self.core;
        if core.phone.is_none() {
            return Vec::new();
        }
        core.refresh_phone_requests(false).await;
        core.prune_phone_requests();
        if core.phone_paused() {
            return Vec::new();
        }
        let state = core.phone_state.lock();
        let mut items: Vec<PairingRequestView> = state
            .requests
            .iter()
            .filter(|(id, _)| !state.done.contains(*id))
            .map(|(id, request)| PairingRequestView {
                id: id.clone(),
                device_name: request.device_name.clone(),
                platform: request.platform,
                created_at: request.created_at,
            })
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        items
    }

    /// Host: read the mailbox now (a push woke this device), then list every request.
    pub async fn wake_for_phone_requests(&self) -> Result<Vec<PairingRequestView>, DomainError> {
        self.core.refresh_phone_requests(true).await;
        self.list_requests().await
    }

    /// Host: join the room of a mailbox request and confirm with the number.
    pub(crate) async fn review_phone_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let existing = core.index.lock().subscribers.get(request_id).cloned();
        if let Some(existing) = existing {
            if !existing.is_terminal() {
                return Ok(core.view(&existing));
            }
        }
        let request = {
            let mut state = core.phone_state.lock();
            let request = state.requests.remove(request_id);
            if request.is_some() {
                state.done.insert(request_id.to_owned());
            }
            request
        };
        let Some(request) = request else {
            return Err(domain_error("pairing_request_not_found", "Pairing request not found"));
        };
        if core.phone_paused() {
            return Err(domain_error("pairing_request_not_found", "Pairing request not found"));
        }
        let expected = PairingPeer {
            device_name: request.device_name,
            platform: request.platform.as_str().to_owned(),
        };
        let (view, session) = self.add_device_with(request.code, true, Some(expected)).await?;
        core.index
            .lock()
            .subscribers
            .insert(request_id.to_owned(), Arc::clone(&session));
        Ok(view)
    }

    /// Host: "It wasn't me" on a mailbox request. A reviewed one tells the new device; an unreviewed one is only
    /// dropped here (the new device's room then expires).
    pub(crate) async fn reject_phone_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.index.lock().subscribers.get(request_id).cloned();
        if let Some(session) = &session {
            if session.state() == PairingState::AwaitingApproval {
                core.pause_phone_requests();
                return self.reject(&session.id).await;
            }
        }
        let request = {
            let mut state = core.phone_state.lock();
            state.done.insert(request_id.to_owned());
            state.requests.remove(request_id)
        };
        let session = match (session, request) {
            (Some(session), _) => session,
            (None, Some(request)) => {
                let session = core.new_session(
                    PairingRole::Host,
                    PairingTransport::Relay,
                    0.0,
                    None,
                    Some(request_id.to_owned()),
                    false,
                );
                session.data.lock().peer = Some(PairingPeer {
                    device_name: request.device_name,
                    platform: request.platform.as_str().to_owned(),
                });
                session
            }
            (None, None) => {
                return Err(domain_error("pairing_request_not_found", "Pairing request not found"));
            }
        };
        if !session.is_terminal() {
            core.finish(&session, PairingState::Rejected, None, None);
            if session.data.lock().has_task {
                session.cancel.cancel();
            }
        }
        // "It wasn't me": someone else knows this number; stop listening to it for a while.
        core.pause_phone_requests();
        Ok(core.view(&session))
    }

    /// Host: register in the mailbox of this account's number. `push`: `Some(target)` sets (or with `None` inside,
    /// clears) the push address; `None` keeps it.
    pub async fn register_phone(&self, push: Option<Option<PushTarget>>) -> Result<PhoneMailboxStatus, DomainError> {
        let core = &self.core;
        core.vault.require().await?;
        let _guard = core.phone_lock.lock().await;
        core.ensure_registered(push, true).await?;
        Ok(self.phone_status())
    }

    /// Host: leave the mailbox (phone sign-in off for this device).
    pub async fn unregister_phone(&self) -> Result<PhoneMailboxStatus, DomainError> {
        let core = &self.core;
        let deps = core.phone.clone().ok_or_else(relay_off)?;
        let _guard = core.phone_lock.lock().await;
        if let Some(stored) = core.load_registration(&deps).await {
            deps.mailbox
                .unregister(&stored.bucket, &stored.device, &stored.secret)
                .await?;
        }
        core.save_registration(&deps, None).await;
        Ok(self.phone_status())
    }

    pub fn phone_status(&self) -> PhoneMailboxStatus {
        let state = self.core.phone_state.lock();
        PhoneMailboxStatus {
            registered: state.registration.is_some(),
            push: state
                .registration
                .as_ref()
                .is_some_and(|registration| registration.push.is_some()),
        }
    }

    /// Guest: "Sign in with my phone". Opens a room like `show_code` and drops its code, sealed with the typed
    /// number, in that number's mailbox. Devices on that account get a request; the person confirms with the number
    /// this device then shows.
    pub async fn sign_in_with_phone(&self, phone: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let deps = core.phone.clone().ok_or_else(relay_off)?;
        let digits = phone_digits(phone)?;
        core.require_not_paired().await?;
        if core.account.status().await?.authorized() {
            if let Some(current) = core.account.account_phone().await? {
                if current != digits {
                    return Err(pairing_error("pairing_phone_mismatch"));
                }
            }
        }
        let info = core.local_info().await?;
        let (view, session) = self.show_code_with(Some(digits.clone())).await?;
        let Some(code) = session.code.clone() else {
            return Err(pairing_error("pairing_internal"));
        };
        let sealed = deps
            .crypto
            .seal(&digits, &request_payload(&code, &info.name, info.platform))?;
        if let Err(error) = deps.mailbox.post(&deps.crypto.bucket(&digits), &sealed).await {
            let _ = self.cancel(&session.id).await;
            return Err(error);
        }
        tracing::info!(target: LOG_TARGET, "pairing {} asked this phone number's devices", session.id);
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_digits_accepts_typed_numbers_only() {
        assert_eq!(phone_digits("+57 300 123-4567").unwrap(), "573001234567");
        assert_eq!(phone_digits("(1) 555 0100").unwrap(), "15550100");
        assert!(phone_digits("12345").is_err());
        assert!(phone_digits("1234567890123456").is_err());
        assert!(phone_digits("+57 300 abc 4567").is_err());
    }

    #[test]
    fn payload_round_trips_and_refuses_other_versions() {
        let code = PairingCode::parse("K7Q2-MXR9-T4WA").unwrap();
        let payload = request_payload(&code, "Portátil de Ana", DevicePlatform::Linux);
        let (parsed, name, platform) = parse_payload(&payload).unwrap();
        assert_eq!(parsed.format(), code.format());
        assert_eq!(name, "Portátil de Ana");
        assert_eq!(platform, DevicePlatform::Linux);
        assert!(parse_payload(br#"{"v":2,"code":"K7Q2-MXR9-T4WA","device_name":"x","platform":"linux"}"#).is_none());
        assert!(parse_payload(b"not json").is_none());
    }
}
