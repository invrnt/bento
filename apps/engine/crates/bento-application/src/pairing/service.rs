//! `PairingService`: the public pairing API, composed from the relay and Sync-channel fallback flows.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rand::RngExt as _;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::pairing::{
    PairingCode, PairingPeer, PairingRole, PairingState, PairingTransport, PairingVaultInfo, RoomMode, can_transition,
};
use bento_domain::sync_codec::b64url_encode;

use super::codec::{
    DEVICE_REMOVED_REASON, RELAY_OUTDATED_MESSAGE, domain_error, pairing_error, pairing_error_with, validation_failed,
};
use super::core::{PairingCore, PairingDeps, seconds};
use super::fallback_flow::FallbackKeys;
use super::fallback_messages::{CONFIRM_NUMBER, FallbackKind, fallback_payload};
use super::phone::is_phone_request;
use super::relay_flow::Channel;
use super::session::{CommandKind, Event, PairingRequestView, PairingView};

#[allow(unused_imports)]
use bento_ports::pairing::{DeviceRepositoryPort as _, PairingChannelPort as _, PairingRelayPort as _};
#[allow(unused_imports)]
use bento_ports::security::{
    FallbackPairingKeysPort as _, PairingCryptoFactoryPort as _, PairingCryptoSessionPort as _, VaultCryptoPort as _,
};
#[allow(unused_imports)]
use bento_ports::telegram::{TelegramAccountPort as _, VaultTransportPort as _};
#[allow(unused_imports)]
use bento_ports::vault::VaultSessionPort as _;

/// Pairing sessions of this device. The state and flows live in `core::PairingCore`.
#[derive(Clone)]
pub struct PairingService {
    pub(crate) core: Arc<PairingCore>,
}

impl std::fmt::Debug for PairingService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.core, f)
    }
}

fn state_conflict(message: &str) -> DomainError {
    pairing_error_with("pairing_state_conflict", message)
}

fn request_ttl(core: &PairingCore) -> chrono::Duration {
    chrono::Duration::milliseconds((core.timeouts.request_ttl * 1000.0).round() as i64)
}

impl PairingService {
    pub fn new(deps: PairingDeps) -> Self {
        Self {
            core: PairingCore::new(deps),
        }
    }

    // Host (relay) -----------------------------------------------------------------------------

    /// Open a relay room and show its code. Requires an unlocked vault on this device.
    pub async fn host(&self) -> Result<PairingView, DomainError> {
        let core = &self.core;
        core.prune();
        let context = core.vault.require().await?;
        core.cancel_active(PairingRole::Host, Some(PairingTransport::Relay));
        let (code, channel) = core.open_new_room(PairingRole::Host, None).await?;
        let session = core.new_session(
            PairingRole::Host,
            PairingTransport::Relay,
            core.timeouts.session_ttl,
            Some(code),
            None,
            true,
        );
        session.data.lock().channel = Some(Arc::clone(&channel));
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.host_relay(flow_session, channel, context, true).await }),
        );
        Ok(core.view(&session))
    }

    /// Reverse flow, host side: join the room a new device opened and shows the code of.
    ///
    /// Only started from the in-app scanner or code field (never from a deep link). The code is kept for
    /// SPAKE2 but never shown; the explicit approval with matching emojis stays mandatory.
    pub async fn add_device(&self, code_text: &str) -> Result<PairingView, DomainError> {
        let code = PairingCode::parse(code_text)?;
        self.add_device_with(code, false, None).await.map(|(view, _)| view)
    }

    /// `add_device` for a code; `confirm_number` (phone requests) confirms with the number instead of emojis.
    pub(crate) async fn add_device_with(
        &self,
        code: PairingCode,
        confirm_number: bool,
        phone_request: Option<PairingPeer>,
    ) -> Result<(PairingView, Arc<super::session::Session>), DomainError> {
        let core = &self.core;
        core.prune();
        let context = core.vault.require().await?;
        core.cancel_active(PairingRole::Host, Some(PairingTransport::Relay));
        let channel: Channel = Arc::from(
            core.relay
                .open_room(&code.nameplate, PairingRole::Host, Some(RoomMode::Join))
                .await?,
        );
        let session = core.new_session(
            PairingRole::Host,
            PairingTransport::Relay,
            core.timeouts.session_ttl,
            Some(code),
            None,
            false,
        );
        {
            let mut data = session.data.lock();
            data.channel = Some(Arc::clone(&channel));
            data.confirm_number = confirm_number;
            data.from_phone_request = phone_request.is_some();
            data.expected_peer = phone_request;
        }
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.host_relay(flow_session, channel, context, false).await }),
        );
        Ok((core.view(&session), session))
    }

    pub async fn approve(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        self.approve_with_number(pairing_id, None).await
    }

    /// Host approval. A session with `number_entry` needs the number the person typed from the new device's screen:
    /// the right one approves; any other refuses the request and tells the new device (`pairing_number_mismatch`).
    pub async fn approve_with_number(&self, pairing_id: &str, number: Option<u8>) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.require_session(pairing_id)?;
        if session.role != PairingRole::Host || session.state() != PairingState::AwaitingApproval {
            return Err(state_conflict("This pairing cannot be approved now"));
        }
        let expected = {
            let data = session.data.lock();
            if data.number_entry { data.sas_number } else { None }
        };
        if let Some(expected) = expected {
            let Some(number) = number else {
                return Err(validation_failed("Type the number shown on the new device"));
            };
            if number != expected {
                let from_phone = {
                    let mut data = session.data.lock();
                    data.picked_number = Some(number);
                    data.from_phone_request
                };
                if from_phone {
                    core.pause_phone_requests();
                }
                let mut changed = session.changed.subscribe();
                session.push(Event::Command(CommandKind::Mismatch));
                let _ = tokio::time::timeout(seconds(core.timeouts.cleanup), changed.changed()).await;
                return Ok(core.view(&session));
            }
        }
        core.set(&session, PairingState::Approving, None)
            .map_err(|_| state_conflict("This pairing cannot be approved now"))?;
        session.push(Event::Command(CommandKind::Approve));
        Ok(core.view(&session))
    }

    pub async fn reject(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.require_session(pairing_id)?;
        if session.role != PairingRole::Host || session.state() != PairingState::AwaitingApproval {
            return Err(state_conflict("This pairing cannot be rejected now"));
        }
        // Subscribe before pushing so the flow's reaction is not missed.
        let mut changed = session.changed.subscribe();
        session.push(Event::Command(CommandKind::Reject));
        let _ = tokio::time::timeout(seconds(core.timeouts.cleanup), changed.changed()).await;
        Ok(core.view(&session))
    }

    /// Guest of the Sync-channel fallback: the user saw the same emojis on the reviewing device.
    ///
    /// Until then the guest opens no grant; afterwards it accepts only a grant bound to the offer behind
    /// those emojis. Relay guests do not confirm: SPAKE2 with the out-of-band code already authenticates
    /// the host.
    pub async fn confirm(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.require_session(pairing_id)?;
        let conflict = {
            let data = session.data.lock();
            session.role != PairingRole::Guest
                || session.transport != PairingTransport::Telegram
                || data.state != PairingState::AwaitingApproval
                || data.sas.is_none()
        };
        if conflict {
            return Err(state_conflict("This pairing cannot be confirmed now"));
        }
        session.data.lock().confirmed = true;
        core.set(&session, PairingState::Approving, None)
            .map_err(|_| state_conflict("This pairing cannot be confirmed now"))?;
        session.push(Event::Command(CommandKind::Confirm));
        Ok(core.view(&session))
    }

    pub async fn cancel(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.require_session(pairing_id)?;
        let state = session.state();
        if state.terminal() {
            return Ok(core.view(&session));
        }
        if !can_transition(state, PairingState::Cancelled) {
            return Err(state_conflict("This pairing can no longer be cancelled"));
        }
        core.finish(&session, PairingState::Cancelled, None, None);
        if session.data.lock().has_task {
            session.cancel.cancel();
            let mut done = session.task_done.subscribe();
            let _ = tokio::time::timeout(seconds(core.timeouts.cleanup + 1.0), done.wait_for(|done| *done)).await;
        }
        Ok(core.view(&session))
    }

    pub async fn get(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        let session = self.core.require_session(pairing_id)?;
        Ok(self.core.view(&session))
    }

    // Guest (relay) ----------------------------------------------------------------------------

    /// Join a host's room with a typed code or a `bento://`/`https` join link.
    pub async fn join(&self, code_text: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        core.prune();
        let code = PairingCode::parse(code_text)?;
        core.require_not_paired().await?;
        core.cancel_active(PairingRole::Guest, None);
        let channel: Channel = Arc::from(core.relay.open_room(&code.nameplate, PairingRole::Guest, None).await?);
        let session = core.new_session(
            PairingRole::Guest,
            PairingTransport::Relay,
            core.timeouts.session_ttl,
            None,
            None,
            false,
        );
        session.data.lock().channel = Some(Arc::clone(&channel));
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.guest_relay(flow_session, channel, code, false).await }),
        );
        Ok(core.view(&session))
    }

    /// Reverse flow, guest side: open a room and show its code for an existing device to scan.
    pub async fn show_code(&self) -> Result<PairingView, DomainError> {
        self.show_code_with(None).await.map(|(view, _)| view)
    }

    /// `show_code`; with `phone` (digits), a phone sign-in: confirmed by number, and the account the host signs this
    /// device in to must have that number.
    pub(crate) async fn show_code_with(
        &self,
        phone: Option<String>,
    ) -> Result<(PairingView, Arc<super::session::Session>), DomainError> {
        let core = &self.core;
        core.prune();
        core.require_not_paired().await?;
        core.cancel_active(PairingRole::Guest, None);
        let (code, channel) = match core.open_new_room(PairingRole::Guest, Some(RoomMode::Open)).await {
            Ok(opened) => opened,
            Err(error) if error.code == "pairing_room_not_found" => {
                // A relay without `mode` support treats this as a guest joining a room nobody opened.
                let mut details = Map::new();
                details.insert("reason".to_owned(), Value::from("relay_outdated"));
                return Err(DomainError {
                    code: "pairing_relay_unavailable".to_owned(),
                    message: RELAY_OUTDATED_MESSAGE.to_owned(),
                    details,
                });
            }
            Err(error) => return Err(error),
        };
        let session = core.new_session(
            PairingRole::Guest,
            PairingTransport::Relay,
            core.timeouts.session_ttl,
            Some(code.clone()),
            None,
            true,
        );
        {
            let mut data = session.data.lock();
            data.channel = Some(Arc::clone(&channel));
            data.confirm_number = phone.is_some();
            data.expected_phone = phone;
        }
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.guest_relay(flow_session, channel, code, true).await }),
        );
        Ok((core.view(&session), session))
    }

    // Fallback through the Sync channel ---------------------------------------------------------

    /// Guest: post a `pair_request` to the Sync channel. Requires Telegram sign-in.
    pub async fn request_access(&self) -> Result<PairingView, DomainError> {
        let core = &self.core;
        core.prune();
        let login = core.account.status().await?;
        if !login.authorized() {
            return Err(domain_error(
                "telegram_not_authorized",
                "Sign in to Telegram before asking for access",
            ));
        }
        core.require_not_paired().await?;
        let (layout, header) = core.discover_layout().await?;
        let identity = core.vault.device_identity().await?;
        let info = core.local_info().await?;
        let keys: FallbackKeys = Arc::from(core.crypto.fallback_keys());
        let request_id = hex::encode(rand::rng().random::<[u8; 16]>());
        let mut fields = Map::new();
        fields.insert("confirm".to_owned(), Value::from(CONFIRM_NUMBER));
        fields.insert("device_id".to_owned(), Value::from(identity.device_id.clone()));
        fields.insert("device_name".to_owned(), Value::from(info.name.clone()));
        fields.insert("platform".to_owned(), Value::from(info.platform.as_str()));
        fields.insert(
            "public_key".to_owned(),
            Value::from(b64url_encode(&identity.public_key)),
        );
        fields.insert(
            "commitment".to_owned(),
            Value::from(keys.commitment(&identity.public_key, &request_id)),
        );
        let payload = fallback_payload(FallbackKind::Request, &request_id, fields);
        core.cancel_active(PairingRole::Guest, None);
        let reference = core.post_fallback(&layout, payload).await?;
        let session = core.new_session(
            PairingRole::Guest,
            PairingTransport::Telegram,
            core.timeouts.request_ttl,
            None,
            Some(request_id.clone()),
            false,
        );
        {
            let mut data = session.data.lock();
            data.cleanup_layout = Some(layout.clone());
            data.cleanup_ids.insert(reference.message_id);
            data.vault = Some(PairingVaultInfo {
                created_at: Some(header.created_at),
                devices_count: None,
            });
        }
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        let message_id = reference.message_id;
        core.start(
            &session,
            Box::pin(async move {
                flow_core
                    .guest_fallback(flow_session, layout, header, keys, identity, request_id, message_id)
                    .await
            }),
        );
        Ok(core.view(&session))
    }

    /// Host: pending fallback requests from new devices (newest last).
    pub async fn list_requests(&self) -> Result<Vec<PairingRequestView>, DomainError> {
        let core = &self.core;
        core.prune();
        let context = core.vault.require().await?;
        core.scan(&context).await?;
        let now = core.clock_now();
        let ttl = request_ttl(core);
        let mut items: Vec<PairingRequestView> = {
            let index = core.index.lock();
            let mut requests: Vec<_> = index.requests.values().collect();
            requests.sort_by_key(|request| request.message_id);
            requests
                .into_iter()
                .filter(|request| !index.answered.contains(&request.request_id) && request.created_at + ttl > now)
                .map(|request| PairingRequestView {
                    id: request.request_id.clone(),
                    device_name: request.device_name.clone(),
                    platform: request.platform,
                    created_at: request.created_at,
                })
                .collect()
        };
        items.extend(self.phone_requests().await);
        Ok(items)
    }

    /// Host: post a `pair_offer` and wait briefly for the guest's reveal so the SAS can be shown.
    pub async fn review_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
        if is_phone_request(request_id) {
            return self.review_phone_request(request_id).await;
        }
        let core = &self.core;
        core.prune();
        let context = core.vault.require().await?;
        core.scan(&context).await?;
        let existing = core.index.lock().subscribers.get(request_id).cloned();
        if let Some(existing) = existing {
            if !existing.is_terminal() {
                return Ok(core.view(&existing));
            }
        }
        let request = {
            let index = core.index.lock();
            match index.requests.get(request_id) {
                Some(request) if !index.answered.contains(request_id) => request.clone(),
                _ => {
                    return Err(pairing_error_with(
                        "pairing_request_not_found",
                        "Pairing request not found",
                    ));
                }
            }
        };
        let remaining = (request.created_at + request_ttl(core) - core.clock_now()).num_milliseconds() as f64 / 1000.0;
        if remaining <= 0.0 {
            return Err(pairing_error("pairing_request_expired"));
        }
        if let Err(error) = core
            .check_new_device(&request.device_id, &request.public_key, &context)
            .await
        {
            if error.code == "pairing_device_removed" {
                core.post_reject(&context.layout, request_id, Some(DEVICE_REMOVED_REASON))
                    .await;
            }
            return Err(error);
        }
        let keys: FallbackKeys = Arc::from(core.crypto.fallback_keys());
        let mut offer_fields = Map::new();
        offer_fields.insert("eph_pub".to_owned(), Value::from(b64url_encode(&keys.public_key())));
        let devices_count = core
            .devices
            .list(false)
            .await?
            .iter()
            .filter(|device| device.active())
            .count();
        if devices_count > 0 {
            offer_fields.insert("devices".to_owned(), Value::from(devices_count as i64));
        }
        let session = core.new_session(
            PairingRole::Host,
            PairingTransport::Telegram,
            remaining,
            None,
            Some(request_id.to_owned()),
            false,
        );
        session.data.lock().peer = Some(PairingPeer {
            device_name: request.device_name.clone(),
            platform: request.platform.as_str().to_owned(),
        });
        let revealed = {
            let mut index = core.index.lock();
            index.subscribers.insert(request_id.to_owned(), Arc::clone(&session));
            let revealed = index.revealed.contains(request_id);
            if revealed {
                index.answered.insert(request_id.to_owned());
            }
            revealed
        };
        if revealed {
            // The guest already took someone else's offer and ignores later ones: say so instead of waiting.
            core.finish(&session, PairingState::Failed, Some("pairing_request_taken"), None);
            return Ok(core.view(&session));
        }
        let offer = match core
            .post_fallback(
                &context.layout,
                fallback_payload(FallbackKind::Offer, request_id, offer_fields),
            )
            .await
        {
            Ok(offer) => offer,
            Err(error) => {
                core.finish(&session, PairingState::Failed, Some("pairing_internal"), None);
                return Err(error);
            }
        };
        core.set(&session, PairingState::Connected, None)
            .map_err(|abort| pairing_error(abort.code.as_deref().unwrap_or("pairing_internal")))?;
        let mut changed = session.changed.subscribe();
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        let offer_message_id = offer.message_id;
        core.start(
            &session,
            Box::pin(async move {
                flow_core
                    .host_fallback(flow_session, context, request, keys, offer_message_id)
                    .await
            }),
        );
        let _ = tokio::time::timeout(seconds(core.timeouts.review_wait), changed.changed()).await;
        Ok(core.view(&session))
    }

    pub async fn approve_request(&self, request_id: &str, number: Option<u8>) -> Result<PairingView, DomainError> {
        let session = self.core.request_session(request_id)?;
        self.approve_with_number(&session.id, number).await
    }

    /// Host: decline a fallback request (`pair_reject`), whether or not it was reviewed.
    pub async fn reject_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
        if is_phone_request(request_id) {
            return self.reject_phone_request(request_id).await;
        }
        let core = &self.core;
        core.prune();
        let session = core.index.lock().subscribers.get(request_id).cloned();
        if let Some(session) = &session {
            if session.state() == PairingState::AwaitingApproval {
                return self.reject(&session.id).await;
            }
        }
        let context = core.vault.require().await?;
        let request = core.index.lock().requests.get(request_id).cloned();
        if request.is_none() && session.is_none() {
            return Err(pairing_error_with(
                "pairing_request_not_found",
                "Pairing request not found",
            ));
        }
        core.post_reject(&context.layout, request_id, None).await;
        let session = match (session, request) {
            (Some(session), _) => session,
            (None, Some(request)) => {
                let session = core.new_session(
                    PairingRole::Host,
                    PairingTransport::Telegram,
                    0.0,
                    None,
                    Some(request_id.to_owned()),
                    false,
                );
                session.data.lock().peer = Some(PairingPeer {
                    device_name: request.device_name.clone(),
                    platform: request.platform.as_str().to_owned(),
                });
                session
            }
            (None, None) => unreachable!("checked above"),
        };
        if !session.is_terminal() {
            core.finish(&session, PairingState::Rejected, None, None);
            if session.data.lock().has_task {
                session.cancel.cancel();
            }
        }
        Ok(core.view(&session))
    }

    /// Cancel every running session (API shutdown).
    pub async fn close(&self) {
        let core = &self.core;
        core.closed.store(true, Ordering::SeqCst);
        let sessions: Vec<_> = core.sessions.lock().values().cloned().collect();
        let mut waiting = Vec::new();
        for session in sessions {
            if !session.is_terminal() {
                core.finish(&session, PairingState::Cancelled, None, None);
            }
            if session.data.lock().has_task && !*session.task_done.borrow() {
                session.cancel.cancel();
                waiting.push(session);
            }
        }
        if !waiting.is_empty() {
            let all = futures::future::join_all(waiting.iter().map(|session| {
                let mut done = session.task_done.subscribe();
                async move {
                    let _ = done.wait_for(|done| *done).await;
                }
            }));
            let _ = tokio::time::timeout(seconds(core.timeouts.cleanup + 1.0), all).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::time::Duration;

    use chrono::Utc;

    use bento_domain::devices::{Device, DevicePlatform};
    use bento_domain::vault::VaultHeader;
    use bento_ports::pairing::{DeviceRepositoryPort, PairingRelayPort};
    use bento_ports::security::VaultCryptoPort;

    use super::super::session::PairingTimeouts;
    use bento_ports::security::{PairingCryptoFactoryPort as _, PairingCryptoSessionPort as _};
    use serde_json::json;

    use super::super::messages::join_request_message;
    use super::super::test_support::{
        FakePairingCrypto, FakeVaultCrypto, LAYOUT_VAULT_ID, LogCapture, MemoryRelay, MemorySyncState,
        UnitDeviceOptions, layout, make_unit_device, unit_timeouts,
    };
    use super::*;

    fn keyring() -> bento_domain::security::VaultKeyring {
        FakeVaultCrypto.generate_keyring(LAYOUT_VAULT_ID).unwrap()
    }

    fn host_options() -> UnitDeviceOptions {
        UnitDeviceOptions {
            keyring: Some(keyring()),
            ..UnitDeviceOptions::default()
        }
    }

    async fn until<F, Fut>(get: F, states: &[PairingState]) -> PairingView
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<PairingView, DomainError>>,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let view = get().await.unwrap();
            if states.contains(&view.session.state) {
                return view;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "stuck in {:?} ({:?})",
                view.session.state,
                view.session.error_code
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn relay_pairing_completes_for_host_and_guest() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                authorized: false,
                name: "Nuevo · Linux".to_owned(),
                ..UnitDeviceOptions::default()
            },
        );
        let guest_account = Arc::clone(&guest.account);
        host.account
            .on_accept(Arc::new(move |_token: &[u8]| guest_account.set_authorized(true)));

        let hosted = host.service.host().await.unwrap();
        let code = hosted.session.code.clone().expect("the host shows its code");
        let joined = guest.service.join(&code.format()).await.unwrap();
        assert!(joined.session.code.is_none());

        let waiting = until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        assert_eq!(waiting.session.peer.as_ref().unwrap().device_name, "Nuevo · Linux");
        assert_eq!(waiting.session.sas.as_ref().map(Vec::len), Some(4));
        host.service.approve(&hosted.session.id).await.unwrap();
        until(|| host.service.get(&hosted.session.id), &[PairingState::Completed]).await;
        let done = until(|| guest.service.get(&joined.session.id), &[PairingState::Completed]).await;
        assert!(done.session.sas.is_none());

        assert_eq!(*host.account.accepted.lock(), vec![b"token-0".to_vec()]);
        assert_eq!(guest.vault.keyring(), host.vault.keyring());
        let recorded = host.devices.item(&guest.vault.identity().device_id).unwrap();
        assert_eq!(recorded.telegram_auth_hash, Some(4242));
        assert!(recorded.active());
    }

    #[tokio::test]
    async fn a_wrong_code_fails_key_confirmation() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(Arc::clone(&relay), UnitDeviceOptions::default());
        let hosted = host.service.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let wrong = format!(
            "{}-{}",
            code.nameplate,
            if code.secret == "00000000" {
                "11111111"
            } else {
                "00000000"
            }
        );
        let joined = guest.service.join(&wrong).await.unwrap();
        let failed = until(|| guest.service.get(&joined.session.id), &[PairingState::Failed]).await;
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_code_mismatch"));
        let host_failed = until(|| host.service.get(&hosted.session.id), &[PairingState::Failed]).await;
        assert!(host_failed.session.error_code.is_some());
        assert!(guest.vault.installed.lock().is_empty());
    }

    #[tokio::test]
    async fn the_host_rejects_and_the_guest_learns_it() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(Arc::clone(&relay), UnitDeviceOptions::default());
        let hosted = host.service.host().await.unwrap();
        let joined = guest
            .service
            .join(&hosted.session.code.clone().unwrap().format())
            .await
            .unwrap();
        until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        host.service.reject(&hosted.session.id).await.unwrap();
        until(|| host.service.get(&hosted.session.id), &[PairingState::Rejected]).await;
        until(|| guest.service.get(&joined.session.id), &[PairingState::Rejected]).await;
    }

    #[tokio::test]
    async fn host_without_guest_expires() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                timeouts: PairingTimeouts {
                    session_ttl: 0.1,
                    ..unit_timeouts()
                },
                ..host_options()
            },
        );
        let hosted = host.service.host().await.unwrap();
        let expired = until(|| host.service.get(&hosted.session.id), &[PairingState::Expired]).await;
        assert_eq!(expired.session.error_code.as_deref(), Some("pairing_expired"));
        assert!(expired.session.code.is_none());
        assert!(expired.error_message.is_some());
        let nameplate = relay.opened.lock()[0].0.clone();
        assert!(relay.room_side(&nameplate, PairingRole::Host).unwrap().closed);
    }

    #[tokio::test]
    async fn silent_host_times_out_the_guest_handshake() {
        let relay = Arc::new(MemoryRelay::default());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                timeouts: PairingTimeouts {
                    step: 0.1,
                    ..unit_timeouts()
                },
                ..UnitDeviceOptions::default()
            },
        );
        let _host_channel = relay.open_room("K7Q2", PairingRole::Host, None).await.unwrap();
        let joined = guest.service.join("K7Q2-MXR9-T4WA").await.unwrap();
        let failed = until(|| guest.service.get(&joined.session.id), &[PairingState::Failed]).await;
        // The silent host never answers SPAKE2: the step timeout surfaces as the relay's timeout code.
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_timeout"));
        assert!(relay.room_side("K7Q2", PairingRole::Host).unwrap().sent.is_empty());
    }

    #[tokio::test]
    async fn wrong_state_operations_are_conflicts() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let hosted = host.service.host().await.unwrap();
        assert_eq!(
            host.service.approve(&hosted.session.id).await.unwrap_err().code,
            "pairing_state_conflict"
        );
        assert_eq!(
            host.service.reject(&hosted.session.id).await.unwrap_err().code,
            "pairing_state_conflict"
        );
        assert_eq!(
            host.service.get("pair_missing").await.unwrap_err().code,
            "pairing_not_found"
        );
        let cancelled = host.service.cancel(&hosted.session.id).await.unwrap();
        assert_eq!(cancelled.session.state, PairingState::Cancelled);
        assert!(cancelled.session.error_code.is_none());
        assert_eq!(
            host.service.cancel(&hosted.session.id).await.unwrap().session.state,
            PairingState::Cancelled
        );
        let nameplate = relay.opened.lock()[0].0.clone();
        assert!(relay.room_burned(&nameplate));
    }

    #[tokio::test]
    async fn a_new_host_session_cancels_the_previous_one_and_taken_nameplates_regenerate() {
        let relay = Arc::new(MemoryRelay::new(2, true));
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let first = host.service.host().await.unwrap();
        assert_eq!(relay.opened.lock().len(), 3);
        let second = host.service.host().await.unwrap();
        assert_eq!(
            host.service.get(&first.session.id).await.unwrap().session.state,
            PairingState::Cancelled
        );
        assert_eq!(
            host.service.get(&second.session.id).await.unwrap().session.state,
            PairingState::Waiting
        );
        let exhausted = make_unit_device(Arc::new(MemoryRelay::new(99, true)), host_options());
        assert_eq!(
            exhausted.service.host().await.unwrap_err().code,
            "pairing_relay_unavailable"
        );
        host.service.close().await;
        assert_eq!(
            host.service.get(&second.session.id).await.unwrap().session.state,
            PairingState::Cancelled
        );
    }

    #[tokio::test]
    async fn locked_hosts_and_paired_guests_are_refused() {
        let relay = Arc::new(MemoryRelay::default());
        let locked = make_unit_device(Arc::clone(&relay), UnitDeviceOptions::default());
        assert_eq!(locked.service.host().await.unwrap_err().code, "vault_locked");
        let paired = make_unit_device(Arc::clone(&relay), host_options());
        assert_eq!(
            paired.service.join("K7Q2-MXR9-T4WA").await.unwrap_err().code,
            "pairing_already_paired"
        );
        assert_eq!(
            locked.service.join("not a code").await.unwrap_err().code,
            "pairing_code_invalid"
        );
    }

    #[tokio::test]
    async fn reverse_flow_against_an_outdated_relay_says_so() {
        let relay = Arc::new(MemoryRelay::new(0, false));
        let guest = make_unit_device(relay, UnitDeviceOptions::default());
        let error = guest.service.show_code().await.unwrap_err();
        assert_eq!(error.code, "pairing_relay_unavailable");
        assert_eq!(error.details.get("reason"), Some(&Value::from("relay_outdated")));
    }

    #[tokio::test]
    async fn new_device_shows_the_code_and_an_existing_device_adds_it() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                authorized: false,
                name: "Nuevo · Linux".to_owned(),
                ..UnitDeviceOptions::default()
            },
        );
        let guest_account = Arc::clone(&guest.account);
        host.account
            .on_accept(Arc::new(move |_token: &[u8]| guest_account.set_authorized(true)));

        let shown = guest.service.show_code().await.unwrap();
        assert_eq!(shown.session.role, PairingRole::Guest);
        assert_eq!(shown.session.transport, PairingTransport::Relay);
        assert_eq!(shown.session.state, PairingState::Waiting);
        let code = shown.session.code.clone().expect("the new device shows its own code");

        let added = host.service.add_device(&code.add_link()).await.unwrap();
        assert_eq!(added.session.role, PairingRole::Host);
        assert!(added.session.code.is_none(), "the scanned code is never echoed");
        assert_eq!(
            *relay.opened.lock(),
            vec![
                (code.nameplate.clone(), PairingRole::Guest),
                (code.nameplate.clone(), PairingRole::Host)
            ]
        );
        assert_eq!(*relay.modes.lock(), vec![Some(RoomMode::Open), Some(RoomMode::Join)]);

        let host_waiting = until(
            || host.service.get(&added.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        let guest_waiting = until(
            || guest.service.get(&shown.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        assert!(host_waiting.session.sas.is_some());
        assert_eq!(host_waiting.session.sas, guest_waiting.session.sas);
        assert!(host_waiting.session.code.is_none());
        assert_eq!(
            guest_waiting.session.code.as_ref(),
            Some(&code),
            "the guest keeps showing its live code"
        );
        assert_eq!(host_waiting.session.peer.as_ref().unwrap().device_name, "Nuevo · Linux");

        host.service.approve(&added.session.id).await.unwrap();
        let host_done = until(|| host.service.get(&added.session.id), &[PairingState::Completed]).await;
        let guest_done = until(|| guest.service.get(&shown.session.id), &[PairingState::Completed]).await;
        assert!(host_done.session.code.is_none() && guest_done.session.code.is_none());
        assert_eq!(guest.vault.keyring(), host.vault.keyring());
        assert_eq!(*host.account.accepted.lock(), vec![b"token-0".to_vec()]);
        assert!(host.devices.item(&guest.vault.identity().device_id).is_some());
        host.service.close().await;
        guest.service.close().await;
    }

    #[tokio::test]
    async fn add_device_refuses_bad_codes_locked_vaults_and_missing_rooms() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        assert_eq!(
            host.service.add_device("not a code").await.unwrap_err().code,
            "pairing_code_invalid"
        );
        let locked = make_unit_device(Arc::clone(&relay), UnitDeviceOptions::default());
        assert_eq!(
            locked.service.add_device("K7Q2-MXR9-T4WA").await.unwrap_err().code,
            "vault_locked"
        );
        assert_eq!(
            host.service.add_device("K7Q2-MXR9-T4WA").await.unwrap_err().code,
            "pairing_room_not_found"
        );
        // A host cannot join a room another host opened (that is the original flow's room).
        let other = make_unit_device(Arc::clone(&relay), host_options());
        let hosted = other.service.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        assert_eq!(
            host.service.add_device(&code.format()).await.unwrap_err().code,
            "pairing_room_not_found"
        );
        other.service.close().await;
    }

    #[tokio::test]
    async fn show_code_is_refused_on_a_paired_device() {
        let paired = make_unit_device(Arc::new(MemoryRelay::default()), host_options());
        assert_eq!(
            paired.service.show_code().await.unwrap_err().code,
            "pairing_already_paired"
        );
    }

    #[tokio::test]
    async fn show_code_waits_the_whole_session_then_expires() {
        let relay = Arc::new(MemoryRelay::default());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                timeouts: PairingTimeouts {
                    session_ttl: 0.4,
                    step: 0.05,
                    ..unit_timeouts()
                },
                ..UnitDeviceOptions::default()
            },
        );
        let shown = guest.service.show_code().await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let still = guest.service.get(&shown.session.id).await.unwrap();
        assert_eq!(
            still.session.state,
            PairingState::Waiting,
            "the step timeout does not apply to the side showing the code"
        );
        assert!(still.session.code.is_some());
        let expired = until(|| guest.service.get(&shown.session.id), &[PairingState::Expired]).await;
        assert_eq!(expired.session.error_code.as_deref(), Some("pairing_expired"));
        assert!(expired.session.code.is_none());
        let nameplate = relay.opened.lock()[0].0.clone();
        assert!(relay.room_side(&nameplate, PairingRole::Guest).unwrap().closed);
    }

    #[tokio::test]
    async fn add_device_without_a_waiting_guest_fails_after_one_step() {
        // An old relay ignores `mode=join` and opens the room for the host; nobody ever joins it.
        let relay = Arc::new(MemoryRelay::new(0, false));
        let host = make_unit_device(
            relay,
            UnitDeviceOptions {
                timeouts: PairingTimeouts {
                    step: 0.05,
                    ..unit_timeouts()
                },
                ..host_options()
            },
        );
        let added = host.service.add_device("K7Q2-MXR9-T4WA").await.unwrap();
        let failed = until(|| host.service.get(&added.session.id), &[PairingState::Failed]).await;
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_room_not_found"));
    }

    #[tokio::test]
    async fn a_new_show_code_cancels_the_previous_guest_session() {
        let guest = make_unit_device(Arc::new(MemoryRelay::default()), UnitDeviceOptions::default());
        let first = guest.service.show_code().await.unwrap();
        let second = guest.service.show_code().await.unwrap();
        assert_eq!(
            guest.service.get(&first.session.id).await.unwrap().session.state,
            PairingState::Cancelled
        );
        assert_eq!(
            guest.service.get(&second.session.id).await.unwrap().session.state,
            PairingState::Waiting
        );
        assert_ne!(first.session.code, second.session.code);
        guest.service.close().await;
    }

    fn removed_device(device_id: &str, public_key: &[u8]) -> Device {
        Device {
            removed_at: Some(Utc::now()),
            ..Device::new(
                device_id,
                "Viejo",
                DevicePlatform::Linux,
                b64url_encode(public_key),
                Utc::now(),
            )
        }
    }

    #[tokio::test]
    async fn a_removed_device_id_cannot_join_again() {
        for known_as in ["registry_row", "remembered_by_keys_message", "removed_while_approving"] {
            let relay = Arc::new(MemoryRelay::default());
            let sync_state = Arc::new(MemorySyncState::default());
            let host = make_unit_device(
                Arc::clone(&relay),
                UnitDeviceOptions {
                    sync_state: Some(Arc::clone(&sync_state)),
                    ..host_options()
                },
            );
            let guest = make_unit_device(Arc::clone(&relay), UnitDeviceOptions::default());
            let identity = guest.vault.identity();
            let removed = removed_device(&identity.device_id, &identity.public_key);
            match known_as {
                "registry_row" => host.devices.save(&removed).await.unwrap(),
                "remembered_by_keys_message" => {
                    sync_state.values.lock().insert(
                        "removed_device_ids".to_owned(),
                        serde_json::to_string(&vec!["dev_other".to_owned(), identity.device_id.clone()]).unwrap(),
                    );
                }
                _ => {}
            }
            let hosted = host.service.host().await.unwrap();
            let joined = guest
                .service
                .join(&hosted.session.code.clone().unwrap().format())
                .await
                .unwrap();
            if known_as == "removed_while_approving" {
                until(
                    || host.service.get(&hosted.session.id),
                    &[PairingState::AwaitingApproval],
                )
                .await;
                host.devices.save(&removed).await.unwrap();
                host.service.approve(&hosted.session.id).await.unwrap();
            }
            let failed = until(|| host.service.get(&hosted.session.id), &[PairingState::Failed]).await;
            assert_eq!(
                failed.session.error_code.as_deref(),
                Some("pairing_device_removed"),
                "{known_as}"
            );
            let told = until(|| guest.service.get(&joined.session.id), &[PairingState::Failed]).await;
            assert_eq!(
                told.session.error_code.as_deref(),
                Some("pairing_device_removed"),
                "{known_as}"
            );
            assert!(guest.vault.installed.lock().is_empty());
            if known_as == "remembered_by_keys_message" {
                assert!(host.devices.item(&identity.device_id).is_none());
            } else {
                assert_eq!(
                    host.devices.item(&identity.device_id),
                    Some(removed),
                    "pairing never clears removed_at"
                );
            }
        }
    }

    fn pinned_header(keyring: &bento_domain::security::VaultKeyring) -> String {
        let crypto = FakeVaultCrypto;
        let mut header = VaultHeader {
            vault_id: LAYOUT_VAULT_ID.to_owned(),
            created_at: Utc::now(),
            layout: layout(),
            current_epoch: keyring.current_epoch,
            recovery: crypto
                .wrap_for_recovery(keyring, &crypto.generate_recovery_code())
                .unwrap(),
            snapshot: None,
            mac: None,
        };
        header.mac = Some(crypto.header_mac(keyring, &header.canonical_unsigned_bytes()).unwrap());
        header.to_json()
    }

    #[tokio::test]
    async fn sync_channel_fallback_pairs_after_both_sides_confirm() {
        let relay = Arc::new(MemoryRelay::default());
        let host_keyring = keyring();
        let host = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                keyring: Some(host_keyring.clone()),
                ..UnitDeviceOptions::default()
            },
        );
        *host.transport.header_text.lock() = Some(pinned_header(&host_keyring));
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                transport: Some(Arc::clone(&host.transport)),
                name: "Nuevo · Linux".to_owned(),
                ..UnitDeviceOptions::default()
            },
        );

        let requested = guest.service.request_access().await.unwrap();
        assert_eq!(requested.session.transport, PairingTransport::Telegram);
        let requests = host.service.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].device_name, "Nuevo · Linux");

        host.service.review_request(&requests[0].id).await.unwrap();
        let host_session_id = host.service.core.request_session(&requests[0].id).unwrap().id.clone();
        let host_view = until(|| host.service.get(&host_session_id), &[PairingState::AwaitingApproval]).await;
        let guest_view = until(
            || guest.service.get(&requested.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        assert_eq!(
            host_view.session.sas, guest_view.session.sas,
            "both devices show the same emojis"
        );
        assert_eq!(host_view.session.sas_number, None, "the host never shows the number");
        assert!(host_view.session.number_entry);
        assert!(guest_view.session.sas_number.is_some());

        host.service
            .approve_request(&requests[0].id, guest_view.session.sas_number)
            .await
            .unwrap();
        until(|| host.service.get(&host_view.session.id), &[PairingState::Completed]).await;
        assert!(
            guest.vault.installed.lock().is_empty(),
            "no grant is opened before the user confirms"
        );
        guest.service.confirm(&requested.session.id).await.unwrap();
        until(|| guest.service.get(&requested.session.id), &[PairingState::Completed]).await;
        assert_eq!(guest.vault.keyring(), Some(host_keyring));
        assert!(host.service.list_requests().await.unwrap().is_empty());
        assert!(
            !host.transport.deleted.lock().is_empty(),
            "the guest cleans up its pairing messages"
        );
    }

    #[tokio::test]
    async fn sync_channel_requests_can_be_rejected_without_review() {
        let relay = Arc::new(MemoryRelay::default());
        let host_keyring = keyring();
        let host = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                keyring: Some(host_keyring.clone()),
                ..UnitDeviceOptions::default()
            },
        );
        *host.transport.header_text.lock() = Some(pinned_header(&host_keyring));
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                transport: Some(Arc::clone(&host.transport)),
                ..UnitDeviceOptions::default()
            },
        );
        let requested = guest.service.request_access().await.unwrap();
        let requests = host.service.list_requests().await.unwrap();
        let rejected = host.service.reject_request(&requests[0].id).await.unwrap();
        assert_eq!(rejected.session.state, PairingState::Rejected);
        until(|| guest.service.get(&requested.session.id), &[PairingState::Rejected]).await;
        assert_eq!(
            host.service
                .reject_request("r_unknown_request_id")
                .await
                .unwrap_err()
                .code,
            "pairing_request_not_found"
        );
    }

    #[tokio::test]
    async fn signed_out_guests_cannot_request_access() {
        let guest = make_unit_device(
            Arc::new(MemoryRelay::default()),
            UnitDeviceOptions {
                authorized: false,
                ..UnitDeviceOptions::default()
            },
        );
        assert_eq!(
            guest.service.request_access().await.unwrap_err().code,
            "telegram_not_authorized"
        );
    }

    /// The states a session moved to, from the `bento.pairing` transition log lines (`pairing ID: FROM -> TO`).
    fn transitions(logs: &LogCapture, pairing_id: &str) -> Vec<String> {
        let marker = format!("pairing {pairing_id}: ");
        logs.lines
            .lock()
            .iter()
            .filter_map(|line| line.split_once(&marker).map(|(_, rest)| rest.to_owned()))
            .filter_map(|rest| {
                rest.split_once(" -> ")
                    .map(|(_, to)| to.split_whitespace().next().unwrap_or_default().to_owned())
            })
            .collect()
    }

    #[tokio::test]
    async fn relay_states_for_host_and_guest() {
        let logs = LogCapture::default();
        let _guard = logs.install();
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                authorized: false,
                name: "Nuevo · Linux".to_owned(),
                ..UnitDeviceOptions::default()
            },
        );
        let guest_account = Arc::clone(&guest.account);
        host.account
            .on_accept(Arc::new(move |_token: &[u8]| guest_account.set_authorized(true)));
        let hosted = host.service.host().await.unwrap();
        let joined = guest
            .service
            .join(&hosted.session.code.clone().unwrap().format())
            .await
            .unwrap();
        until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        host.service.approve(&hosted.session.id).await.unwrap();
        until(|| host.service.get(&hosted.session.id), &[PairingState::Completed]).await;
        until(|| guest.service.get(&joined.session.id), &[PairingState::Completed]).await;

        assert_eq!(
            transitions(&logs, &hosted.session.id),
            ["connected", "awaiting_approval", "approving", "completed"]
        );
        assert_eq!(
            transitions(&logs, &joined.session.id),
            [
                "connected",
                "awaiting_approval",
                "approving",
                "bootstrapping",
                "completed"
            ]
        );
        assert_eq!(*host.account.accepted.lock(), vec![b"token-0".to_vec()]);
        let recorded = host.devices.item(&guest.vault.identity().device_id).unwrap();
        assert_eq!(recorded.telegram_auth_hash, Some(4242));
        assert_eq!(recorded.name, "Nuevo · Linux");
        host.service.close().await;
        guest.service.close().await;
    }

    #[tokio::test]
    async fn bootstrapping_cannot_be_cancelled_and_terminal_sessions_are_dropped() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                timeouts: PairingTimeouts {
                    terminal_retention: 0.05,
                    ..unit_timeouts()
                },
                ..UnitDeviceOptions::default()
            },
        );
        guest.vault.hold_install();
        let hosted = host.service.host().await.unwrap();
        let joined = guest
            .service
            .join(&hosted.session.code.clone().unwrap().format())
            .await
            .unwrap();
        until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        host.service.approve(&hosted.session.id).await.unwrap();
        until(|| guest.service.get(&joined.session.id), &[PairingState::Bootstrapping]).await;
        assert_eq!(
            guest.service.cancel(&joined.session.id).await.unwrap_err().code,
            "pairing_state_conflict"
        );
        guest.vault.release_install();
        until(|| guest.service.get(&joined.session.id), &[PairingState::Completed]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            guest.service.get(&joined.session.id).await.unwrap_err().code,
            "pairing_not_found"
        );
        host.service.close().await;
    }

    #[tokio::test]
    async fn hostile_guests_fail_the_host_session() {
        for attack in [
            "wrong_direction",
            "garbage_frame",
            "replayed_frame",
            "impersonation",
            "unknown_type",
        ] {
            let relay = Arc::new(MemoryRelay::default());
            let host = make_unit_device(Arc::clone(&relay), host_options());
            let hosted = host.service.host().await.unwrap();
            let code = hosted.session.code.clone().unwrap();
            // A hand-driven guest that completes key confirmation, then misbehaves.
            let channel = relay
                .open_room(&code.nameplate, PairingRole::Guest, None)
                .await
                .unwrap();
            let crypto = FakePairingCrypto.guest_session(&code.password());
            channel.send(&crypto.start().unwrap()).await.unwrap();
            crypto.finish(&channel.receive(1.0).await.unwrap()).unwrap();
            channel.send(&crypto.confirmation().unwrap()).await.unwrap();
            crypto
                .verify_peer_confirmation(&channel.receive(1.0).await.unwrap())
                .unwrap();
            let identity = if attack == "impersonation" {
                host.vault.identity()
            } else {
                FakeVaultCrypto.generate_device_identity()
            };
            let join = join_request_message(&identity, "Intruso", DevicePlatform::Linux, "1", None);
            match attack {
                "wrong_direction" => {
                    let grant = json!({"type": "vault_grant", "vault_id": "vlt_x", "layout": {}});
                    let frame = crypto.encrypt_message(grant.as_object().unwrap()).unwrap();
                    channel.send(&frame).await.unwrap();
                }
                "garbage_frame" => {
                    let mut garbage = vec![0x03u8];
                    garbage.extend([0u8; 40]);
                    channel.send(&garbage).await.unwrap();
                }
                "replayed_frame" => {
                    let frame = crypto.encrypt_message(&join).unwrap();
                    channel.send(&frame).await.unwrap();
                    until(
                        || host.service.get(&hosted.session.id),
                        &[PairingState::AwaitingApproval],
                    )
                    .await;
                    channel.send(&frame).await.unwrap();
                }
                "unknown_type" => {
                    channel.send(&crypto.encrypt_message(&join).unwrap()).await.unwrap();
                    until(
                        || host.service.get(&hosted.session.id),
                        &[PairingState::AwaitingApproval],
                    )
                    .await;
                    let unknown = json!({"type": "give_me_everything"});
                    channel
                        .send(&crypto.encrypt_message(unknown.as_object().unwrap()).unwrap())
                        .await
                        .unwrap();
                }
                _ => channel.send(&crypto.encrypt_message(&join).unwrap()).await.unwrap(),
            }
            let failed = until(|| host.service.get(&hosted.session.id), &[PairingState::Failed]).await;
            assert_eq!(
                failed.session.error_code.as_deref(),
                Some("pairing_protocol"),
                "{attack}"
            );
            assert!(host.devices.list(true).await.unwrap().is_empty(), "{attack}");
            let host_sent = relay.room_side(&code.nameplate, PairingRole::Host).unwrap().sent;
            assert!(
                !host_sent
                    .iter()
                    .any(|frame| String::from_utf8_lossy(frame).contains("vault_grant")),
                "{attack}: no grant reaches a hostile guest"
            );
        }
    }

    #[tokio::test]
    async fn host_falls_back_when_the_login_token_keeps_expiring() {
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                authorized: false,
                ..UnitDeviceOptions::default()
            },
        );
        host.account.fail_accept("telegram_login_expired");
        let guest_account = Arc::clone(&guest.account);
        host.account
            .on_accept(Arc::new(move |_token: &[u8]| guest_account.rotate_token()));
        let hosted = host.service.host().await.unwrap();
        let joined = guest
            .service
            .join(&hosted.session.code.clone().unwrap().format())
            .await
            .unwrap();
        until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        host.service.approve(&hosted.session.id).await.unwrap();
        let needs = until(
            || guest.service.get(&joined.session.id),
            &[PairingState::NeedsTelegramLogin],
        )
        .await;
        assert!(needs.telegram_login_url.is_some());
        assert_eq!(
            *host.account.accepted.lock(),
            vec![b"token-0".to_vec(), b"token-1".to_vec(), b"token-2".to_vec()]
        );
        guest.account.set_authorized(true); // the user scanned the guest's own QR with the phone
        until(|| guest.service.get(&joined.session.id), &[PairingState::Completed]).await;
        until(|| host.service.get(&hosted.session.id), &[PairingState::Completed]).await;
        let identity = guest.vault.identity();
        let recorded = host.devices.item(&identity.device_id).unwrap();
        assert_eq!(recorded.telegram_auth_hash, None);
        assert_eq!(recorded.public_key, b64url_encode(&identity.public_key));
    }

    #[tokio::test]
    async fn codes_sas_tokens_and_keys_are_never_logged() {
        let logs = LogCapture::default();
        let _guard = logs.install();
        let relay = Arc::new(MemoryRelay::default());
        let host = make_unit_device(Arc::clone(&relay), host_options());
        let guest = make_unit_device(
            Arc::clone(&relay),
            UnitDeviceOptions {
                authorized: false,
                ..UnitDeviceOptions::default()
            },
        );
        let guest_account = Arc::clone(&guest.account);
        host.account
            .on_accept(Arc::new(move |_token: &[u8]| guest_account.set_authorized(true)));
        let hosted = host.service.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.service.join(&code.format()).await.unwrap();
        let waiting = until(
            || host.service.get(&hosted.session.id),
            &[PairingState::AwaitingApproval],
        )
        .await;
        host.service.approve(&hosted.session.id).await.unwrap();
        until(|| guest.service.get(&joined.session.id), &[PairingState::Completed]).await;
        host.service.close().await;
        guest.service.close().await;

        let keyring = host.vault.keyring().unwrap();
        let identity = guest.vault.identity();
        // The fake SAS words are short (`e12`), so they are checked as the whole sequence, not one by one.
        let sas = waiting.session.sas.clone().unwrap();
        let mut secrets = vec![
            code.format(),
            code.secret.clone(),
            code.nameplate.clone(),
            sas.concat(),
            sas.join(" "),
            format!("{sas:?}"),
        ];
        secrets.extend(
            host.account
                .accepted
                .lock()
                .iter()
                .map(|token| String::from_utf8_lossy(token).into_owned()),
        );
        secrets.extend(keyring.keys.values().map(|key| b64url_encode(key)));
        secrets.push(b64url_encode(&identity.private_key));
        secrets.push(b64url_encode(&identity.public_key));

        let text = logs.text();
        assert!(text.contains("awaiting_approval"), "pairing events are logged");
        for secret in secrets {
            assert!(!text.contains(&secret), "a pairing secret reached the logs");
        }
    }
}
