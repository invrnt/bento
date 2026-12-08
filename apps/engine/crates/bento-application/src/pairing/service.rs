//! Port of `bento/application/pairing/service.py`.
//!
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

use super::codec::{DEVICE_REMOVED_REASON, RELAY_OUTDATED_MESSAGE, domain_error, pairing_error, pairing_error_with};
use super::core::{PairingCore, PairingDeps, seconds};
use super::fallback_flow::FallbackKeys;
use super::fallback_messages::{FallbackKind, fallback_payload};
use super::relay_flow::Channel;
use super::session::{CommandKind, Event, PairingRequestView, PairingView};

/// Pairing sessions of this device. The state and flows live in `core::PairingCore`.
#[derive(Clone)]
pub struct PairingService {
    core: Arc<PairingCore>,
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
        Self { core: PairingCore::new(deps) }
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
        let core = &self.core;
        core.prune();
        let code = PairingCode::parse(code_text)?;
        let context = core.vault.require().await?;
        core.cancel_active(PairingRole::Host, Some(PairingTransport::Relay));
        let channel: Channel =
            Arc::from(core.relay.open_room(&code.nameplate, PairingRole::Host, Some(RoomMode::Join)).await?);
        let session = core.new_session(
            PairingRole::Host,
            PairingTransport::Relay,
            core.timeouts.session_ttl,
            Some(code),
            None,
            false,
        );
        session.data.lock().channel = Some(Arc::clone(&channel));
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.host_relay(flow_session, channel, context, false).await }),
        );
        Ok(core.view(&session))
    }

    pub async fn approve(&self, pairing_id: &str) -> Result<PairingView, DomainError> {
        let core = &self.core;
        let session = core.require_session(pairing_id)?;
        if session.role != PairingRole::Host || session.state() != PairingState::AwaitingApproval {
            return Err(state_conflict("This pairing cannot be approved now"));
        }
        core.set(&session, PairingState::Approving, None).map_err(|_| state_conflict("This pairing cannot be approved now"))?;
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
        core.set(&session, PairingState::Approving, None).map_err(|_| state_conflict("This pairing cannot be confirmed now"))?;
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
        let session =
            core.new_session(PairingRole::Guest, PairingTransport::Relay, core.timeouts.session_ttl, None, None, false);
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
        session.data.lock().channel = Some(Arc::clone(&channel));
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        core.start(
            &session,
            Box::pin(async move { flow_core.guest_relay(flow_session, channel, code, true).await }),
        );
        Ok(core.view(&session))
    }

    // Fallback through the Sync channel ---------------------------------------------------------

    /// Guest: post a `pair_request` to the Sync channel. Requires Telegram sign-in.
    pub async fn request_access(&self) -> Result<PairingView, DomainError> {
        let core = &self.core;
        core.prune();
        let login = core.account.status().await?;
        if !login.authorized() {
            return Err(domain_error("telegram_not_authorized", "Sign in to Telegram before asking for access"));
        }
        core.require_not_paired().await?;
        let (layout, header) = core.discover_layout().await?;
        let identity = core.vault.device_identity().await?;
        let info = core.local_info().await?;
        let keys: FallbackKeys = Arc::from(core.crypto.fallback_keys());
        let request_id = hex::encode(rand::rng().random::<[u8; 16]>());
        let mut fields = Map::new();
        fields.insert("device_id".to_owned(), Value::from(identity.device_id.clone()));
        fields.insert("device_name".to_owned(), Value::from(info.name.clone()));
        fields.insert("platform".to_owned(), Value::from(info.platform.as_str()));
        fields.insert("public_key".to_owned(), Value::from(b64url_encode(&identity.public_key)));
        fields.insert("commitment".to_owned(), Value::from(keys.commitment(&identity.public_key, &request_id)));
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
            data.vault = Some(PairingVaultInfo { created_at: Some(header.created_at), devices_count: None });
        }
        let (flow_core, flow_session) = (core.arc(), Arc::clone(&session));
        let message_id = reference.message_id;
        core.start(
            &session,
            Box::pin(async move {
                flow_core.guest_fallback(flow_session, layout, header, keys, identity, request_id, message_id).await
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
        let index = core.index.lock();
        let mut requests: Vec<_> = index.requests.values().collect();
        requests.sort_by_key(|request| request.message_id);
        Ok(requests
            .into_iter()
            .filter(|request| !index.answered.contains(&request.request_id) && request.created_at + ttl > now)
            .map(|request| PairingRequestView {
                id: request.request_id.clone(),
                device_name: request.device_name.clone(),
                platform: request.platform,
                created_at: request.created_at,
            })
            .collect())
    }

    /// Host: post a `pair_offer` and wait briefly for the guest's reveal so the SAS can be shown.
    pub async fn review_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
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
                _ => return Err(pairing_error_with("pairing_request_not_found", "Pairing request not found")),
            }
        };
        let remaining = (request.created_at + request_ttl(core) - core.clock_now()).num_milliseconds() as f64 / 1000.0;
        if remaining <= 0.0 {
            return Err(pairing_error("pairing_request_expired"));
        }
        if let Err(error) = core.check_new_device(&request.device_id, &request.public_key, &context).await {
            if error.code == "pairing_device_removed" {
                core.post_reject(&context.layout, request_id, Some(DEVICE_REMOVED_REASON)).await;
            }
            return Err(error);
        }
        let keys: FallbackKeys = Arc::from(core.crypto.fallback_keys());
        let mut offer_fields = Map::new();
        offer_fields.insert("eph_pub".to_owned(), Value::from(b64url_encode(&keys.public_key())));
        let devices_count = core.devices.list(false).await?.iter().filter(|device| device.active()).count();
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
        session.data.lock().peer =
            Some(PairingPeer { device_name: request.device_name.clone(), platform: request.platform.as_str().to_owned() });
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
            .post_fallback(&context.layout, fallback_payload(FallbackKind::Offer, request_id, offer_fields))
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
            Box::pin(async move { flow_core.host_fallback(flow_session, context, request, keys, offer_message_id).await }),
        );
        let _ = tokio::time::timeout(seconds(core.timeouts.review_wait), changed.changed()).await;
        Ok(core.view(&session))
    }

    pub async fn approve_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
        let session = self.core.request_session(request_id)?;
        self.approve(&session.id).await
    }

    /// Host: decline a fallback request (`pair_reject`), whether or not it was reviewed.
    pub async fn reject_request(&self, request_id: &str) -> Result<PairingView, DomainError> {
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
            return Err(pairing_error_with("pairing_request_not_found", "Pairing request not found"));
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
