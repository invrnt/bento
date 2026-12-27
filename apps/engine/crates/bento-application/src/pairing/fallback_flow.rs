//! Sync-channel fallback flows: commit-then-reveal offers, SAS confirmation, grants, and the host's request index.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingState, PairingVaultInfo};
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::vault::{VaultHeader, VaultLayout, canonical_json};
use bento_ports::device::pairing_request;
use bento_ports::security::{FallbackPairingKeysPort, FallbackTranscript};
use bento_ports::vault::VaultContext;

use rand::RngExt as _;
use rand::seq::SliceRandom as _;

use super::codec::{
    DEVICE_REMOVED_REASON, MAX_FALLBACK_MESSAGE_BYTES, MAX_FALLBACK_TEXT_CHARS, MAX_PENDING_GRANTS,
    NUMBER_MISMATCH_REASON, domain_error, pairing_error,
};
use super::core::{PairingCore, seconds};
use super::fallback_messages::{
    FallbackKind, FallbackMessage, FallbackRequest, fallback_payload, parse_fallback_message,
};
use super::session::{Abort, CommandKind, Event, FlowResult, Session, rejection};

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

const LOG_TARGET: &str = "bento.pairing";

/// Fallback keys shared by a flow and the service call that created them.
pub(crate) type FallbackKeys = Arc<dyn FallbackPairingKeysPort>;

fn single(name: &str, value: Value) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert(name.to_owned(), value);
    fields
}

fn sas_vec((first, second, third, fourth): (String, String, String, String)) -> Vec<String> {
    vec![first, second, third, fourth]
}

/// `number` and two other two-digit numbers, shuffled. The decoys are local randomness: they say nothing about the
/// exchange, so only someone who sees the new device's screen picks the right one (otherwise one time in three).
pub(crate) fn number_choices(number: u8) -> Vec<u8> {
    let mut rng = rand::rng();
    let mut choices = vec![number];
    while choices.len() < 3 {
        let decoy: u8 = rng.random_range(10..=99);
        if !choices.contains(&decoy) {
            choices.push(decoy);
        }
    }
    choices.shuffle(&mut rng);
    choices
}

/// The guest's view of the exchange: its device key, its ephemeral key, and the offer it answered.
fn guest_transcript(
    request_id: &str,
    identity: &DeviceIdentity,
    keys: &FallbackKeys,
    host_eph: &[u8],
) -> FallbackTranscript {
    FallbackTranscript {
        request_id: request_id.to_owned(),
        guest_device_public_key: identity.public_key.clone(),
        guest_ephemeral_public_key: keys.public_key(),
        host_ephemeral_public_key: host_eph.to_vec(),
    }
}

/// The host's view of the exchange: the request's device key, the revealed key, and its own offer.
fn host_transcript(request: &FallbackRequest, guest_eph: &[u8], host_eph: &[u8]) -> FallbackTranscript {
    FallbackTranscript {
        request_id: request.request_id.clone(),
        guest_device_public_key: request.public_key.clone(),
        guest_ephemeral_public_key: guest_eph.to_vec(),
        host_ephemeral_public_key: host_eph.to_vec(),
    }
}

fn request_ttl(core: &PairingCore) -> chrono::Duration {
    chrono::Duration::milliseconds((core.timeouts.request_ttl * 1000.0).round() as i64)
}

impl PairingCore {
    /// Tell the guest (best effort) and hide the request on this device.
    pub(crate) async fn post_reject(&self, layout: &VaultLayout, request_id: &str, reason: Option<&str>) {
        self.index.lock().answered.insert(request_id.to_owned());
        let fields = reason
            .map(|reason| single("reason", Value::from(reason)))
            .unwrap_or_default();
        if let Err(error) = self
            .post_fallback(layout, fallback_payload(FallbackKind::Reject, request_id, fields))
            .await
        {
            tracing::warn!(target: LOG_TARGET, "could not post a pairing rejection: {}", error.code);
        }
    }

    /// Take the first offer, show its emojis, and install a grant only after the user confirms them here.
    ///
    /// Anyone with channel access (Telegram itself, a removed device whose session is still alive) can
    /// answer first. The commitment stops them from choosing emojis, so their offer shows emojis that the
    /// reviewing device does not; the user's confirmation on this device is what rules them out.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn guest_fallback(
        &self,
        session: Arc<Session>,
        layout: VaultLayout,
        header: VaultHeader,
        keys: FallbackKeys,
        identity: DeviceIdentity,
        request_id: String,
        request_message_id: i64,
    ) -> FlowResult {
        let mut cursor = request_message_id;
        let mut host_eph: Option<Vec<u8>> = None;
        let mut related: BTreeSet<i64> = BTreeSet::from([request_message_id]);
        let mut pending: VecDeque<Vec<u8>> = VecDeque::new();
        loop {
            let refs = self.transport.list_sync_messages(&layout, cursor, 100).await?;
            for reference in &refs {
                cursor = cursor.max(reference.message_id);
                let Some(message) = self.read_fallback(&layout, reference).await else {
                    continue;
                };
                if message.request_id != request_id {
                    continue;
                }
                related.insert(reference.message_id);
                match message.kind {
                    FallbackKind::Offer if host_eph.is_none() => {
                        let Some(offer_eph) = message.eph_pub.clone() else {
                            continue;
                        };
                        let transcript = guest_transcript(&request_id, &identity, &keys, &offer_eph);
                        let sas = sas_vec(keys.sas_with(&offer_eph, &transcript)?);
                        let number = keys.sas_number_with(&offer_eph, &transcript)?;
                        let mut fields = single("eph_pub", Value::from(b64url_encode(&keys.public_key())));
                        fields.insert("offer".to_owned(), Value::from(b64url_encode(&offer_eph)));
                        let reveal = self
                            .post_fallback(&layout, fallback_payload(FallbackKind::Reveal, &request_id, fields))
                            .await?;
                        related.insert(reveal.message_id);
                        {
                            let mut data = session.data.lock();
                            data.cleanup_ids.insert(reveal.message_id);
                            let mut vault = data.vault.clone().unwrap_or(PairingVaultInfo {
                                created_at: None,
                                devices_count: None,
                            });
                            vault.devices_count = message.devices_count;
                            data.vault = Some(vault);
                            data.sas_number = Some(number);
                        }
                        host_eph = Some(offer_eph);
                        self.set(&session, PairingState::Connected, None)?;
                        self.set(&session, PairingState::AwaitingApproval, Some(sas))?;
                    }
                    FallbackKind::Grant if host_eph.is_some() => {
                        // Not installed until the user confirms here. A grant from the device behind the number
                        // we show tells the UI to ask "was it you?"; anyone else's is only kept (and ignored later).
                        if let (Some(grant), Some(host_eph)) = (message.grant.clone(), host_eph.as_ref()) {
                            let transcript = guest_transcript(&request_id, &identity, &keys, host_eph);
                            let from_offer = keys.open_grant(host_eph, &grant, &transcript).is_ok();
                            if pending.len() < MAX_PENDING_GRANTS {
                                pending.push_back(grant);
                            }
                            if from_offer && !session.data.lock().host_approved {
                                session.data.lock().host_approved = true;
                                self.notify(&session);
                            }
                        }
                    }
                    FallbackKind::Reject => return Err(rejection(message.reason.as_deref()).into()),
                    _ => {}
                }
            }
            let confirmed = session.data.lock().confirmed;
            if let (true, Some(host_eph)) = (confirmed, host_eph.as_ref()) {
                while let Some(grant) = pending.pop_front() {
                    let Some(keyring) =
                        self.accept_fallback_grant(&session, &layout, &keys, &identity, host_eph, &grant)?
                    else {
                        continue;
                    };
                    self.verify_granted_keyring(&layout, &header, &keyring).await?;
                    self.set(&session, PairingState::Bootstrapping, None)?;
                    session.data.lock().cleanup_ids.extend(related.iter().copied());
                    self.vault.install(&layout, &keyring).await?;
                    self.delete_fallback_messages(&session).await;
                    self.finish(&session, PairingState::Completed, None, None);
                    return Ok(());
                }
            }
            if refs.len() >= 100 {
                continue;
            }
            let wake = session
                .deadline
                .min(Self::now() + seconds(self.timeouts.fallback_poll_interval));
            let event = self.next(&session, wake).await;
            if event.is_none() && Self::now() >= session.deadline {
                return Err(Abort::with(PairingState::Expired, "pairing_request_expired").into());
            }
        }
    }

    /// The keyring in a grant made by the confirmed offer's host, or None for anyone else's grant.
    fn accept_fallback_grant(
        &self,
        session: &Session,
        layout: &VaultLayout,
        keys: &FallbackKeys,
        identity: &DeviceIdentity,
        host_eph: &[u8],
        grant: &[u8],
    ) -> Result<Option<VaultKeyring>, Abort> {
        let Some(request_id) = session.request_id.as_deref() else {
            return Err(Abort::with(PairingState::Failed, "pairing_internal"));
        };
        let transcript = guest_transcript(request_id, identity, keys, host_eph);
        let sealed = match keys.open_grant(host_eph, grant, &transcript) {
            Ok(sealed) => sealed,
            Err(_) => {
                // Anyone with channel access can post a grant: ignore it and keep waiting.
                tracing::warn!(
                    target: LOG_TARGET,
                    "pairing {} ignored a grant from someone other than the confirmed device",
                    session.id
                );
                return Ok(None);
            }
        };
        self.open_grant(identity, &sealed, &layout.vault_id, request_id)
            .map(Some)
    }

    /// Defence in depth: the granted keyring must MAC the pinned header of the vault the user was shown.
    ///
    /// Only at the keyring's current epoch (architecture § Header): a removed device keeps older epochs and can
    /// MAC and pin an older header, so an older-epoch header proves nothing about the grant.
    async fn verify_granted_keyring(
        &self,
        layout: &VaultLayout,
        shown: &VaultHeader,
        keyring: &VaultKeyring,
    ) -> FlowResult {
        let invalid = || Abort::with(PairingState::Failed, "pairing_grant_invalid");
        // None when the pinned header was edited.
        let Some(text) = self.transport.read_header_text(layout).await? else {
            return Err(invalid().into());
        };
        let header = VaultHeader::from_json(&text).map_err(|_| invalid())?;
        let valid = header.vault_id == layout.vault_id
            && header.layout == *layout
            && header.created_at == shown.created_at
            && header.current_epoch == keyring.current_epoch
            && self
                .vault_crypto
                .verify_header_mac(keyring, &header.canonical_unsigned_bytes(), header.mac.as_deref());
        if !valid {
            return Err(invalid().into());
        }
        Ok(())
    }

    pub(crate) async fn host_fallback(
        &self,
        session: Arc<Session>,
        context: VaultContext,
        request: FallbackRequest,
        keys: FallbackKeys,
        offer_message_id: i64,
    ) -> FlowResult {
        let host_eph = keys.public_key();
        let mut guest_eph: Vec<u8> = Vec::new();
        while session.data.lock().sas.is_none() {
            let wake = session
                .deadline
                .min(Self::now() + seconds(self.timeouts.fallback_poll_interval));
            let Some(event) = self.next(&session, wake).await else {
                if Self::now() >= session.deadline {
                    return Err(Abort::with(PairingState::Expired, "pairing_request_expired").into());
                }
                self.scan(&context).await?;
                continue;
            };
            let Event::Fallback(message) = event else {
                continue;
            };
            if matches!(message.kind, FallbackKind::Grant | FallbackKind::Reject) {
                return Err(self.request_taken(&request.request_id).into());
            }
            if message.kind != FallbackKind::Reveal {
                continue;
            }
            let Some(eph_pub) = message.eph_pub.clone() else {
                continue;
            };
            // A reveal older than our offer, or naming another offer, answers someone else's offer.
            if message.message_id < offer_message_id
                || message.offer_eph_pub.as_ref().is_some_and(|offer| *offer != host_eph)
            {
                return Err(self.request_taken(&request.request_id).into());
            }
            if !(self.verify_commitment)(&request.commitment, &eph_pub, &request.public_key, &request.request_id) {
                return Err(Abort::with(PairingState::Failed, "pairing_commitment_mismatch").into());
            }
            guest_eph = eph_pub;
            let transcript = host_transcript(&request, &guest_eph, &host_eph);
            let sas = sas_vec(keys.sas_with(&guest_eph, &transcript)?);
            if request.confirm_number {
                let number = keys.sas_number_with(&guest_eph, &transcript)?;
                let mut data = session.data.lock();
                data.sas_number = Some(number);
                data.number_choices = Some(number_choices(number));
            }
            self.set(&session, PairingState::AwaitingApproval, Some(sas))?;
        }

        loop {
            let Some(event) = self.next(&session, session.deadline).await else {
                return Err(Abort::with(PairingState::Expired, "pairing_request_expired").into());
            };
            let kind = match event {
                Event::Fallback(message) => {
                    if matches!(message.kind, FallbackKind::Grant | FallbackKind::Reject) {
                        return Err(self.request_taken(&request.request_id).into());
                    }
                    continue;
                }
                Event::Command(kind) => kind,
                _ => continue,
            };
            if kind == CommandKind::Reject {
                self.post_reject(&context.layout, &request.request_id, None).await;
                return Err(Abort::new(PairingState::Rejected, None).into());
            }
            if kind == CommandKind::Mismatch {
                self.post_reject(&context.layout, &request.request_id, Some(NUMBER_MISMATCH_REASON))
                    .await;
                tracing::warn!(target: LOG_TARGET, "pairing {}: the picked number did not match", session.id);
                return Err(Abort::with(PairingState::Failed, "pairing_number_mismatch").into());
            }
            let context = self.vault.require().await?;
            if let Err(error) = self
                .check_new_device(&request.device_id, &request.public_key, &context)
                .await
            {
                if error.code == "pairing_device_removed" {
                    self.post_reject(&context.layout, &request.request_id, Some(DEVICE_REMOVED_REASON))
                        .await;
                }
                return Err(error.into());
            }
            let sealed = self.vault_crypto.seal_for_device(
                &request.public_key,
                &self.vault_crypto.keyring_to_bytes(&context.keyring)?,
                request.request_id.as_bytes(),
            )?;
            // Sealed to the device key and authenticated by the exchange whose SAS the user just compared.
            let grant = keys.seal_grant(&guest_eph, &sealed, &host_transcript(&request, &guest_eph, &host_eph))?;
            self.post_fallback(
                &context.layout,
                fallback_payload(
                    FallbackKind::Grant,
                    &request.request_id,
                    single("grant", Value::from(b64url_encode(&grant))),
                ),
            )
            .await?;
            self.index.lock().answered.insert(request.request_id.clone());
            self.record_device(
                &request.device_id,
                &request.device_name,
                request.platform,
                &request.public_key,
                None,
            )
            .await?;
            tracing::info!(target: LOG_TARGET, "pairing {} granted vault access through the Sync channel", session.id);
            self.finish(&session, PairingState::Completed, None, None);
            return Ok(());
        }
    }

    /// Another device (maybe not the user's) answered first: stop listing the request and say so here.
    fn request_taken(&self, request_id: &str) -> Abort {
        self.index.lock().answered.insert(request_id.to_owned());
        Abort::with(PairingState::Failed, "pairing_request_taken")
    }

    /// Advance the host cursor over pairing messages, indexing requests and notifying reviews.
    pub(crate) async fn scan(&self, context: &VaultContext) -> Result<(), DomainError> {
        let layout = &context.layout;
        let _guard = self.index_lock.lock().await;
        let cursor = {
            let mut index = self.index.lock();
            if index.vault_id.as_deref() != Some(layout.vault_id.as_str()) {
                index.reset(&layout.vault_id);
            }
            index.cursor
        };
        let mut cursor = match cursor {
            Some(cursor) => cursor,
            None => {
                let initial = self.initial_cursor(layout).await?;
                self.index.lock().cursor = Some(initial);
                initial
            }
        };
        let known: HashSet<String> = self.index.lock().requests.keys().cloned().collect();
        for _ in 0..50 {
            let refs = self.transport.list_sync_messages(layout, cursor, 100).await?;
            for reference in &refs {
                cursor = cursor.max(reference.message_id);
                self.index.lock().cursor = Some(cursor);
                if let Some(message) = self.read_fallback(layout, reference).await {
                    self.index_message(message, &context.device.device_id);
                }
            }
            if refs.len() < 100 {
                break;
            }
        }
        self.announce_requests(&known);
        Ok(())
    }

    /// `pairing_request` once per request this scan found that is still waiting for an answer.
    fn announce_requests(&self, known: &HashSet<String>) {
        let Some(notifier) = &self.notifier else {
            return;
        };
        let ttl = request_ttl(self);
        let now = self.clock_now();
        let events: Vec<_> = {
            let index = self.index.lock();
            index
                .requests
                .iter()
                .filter(|(request_id, request)| {
                    !known.contains(*request_id)
                        && !index.answered.contains(*request_id)
                        && request.created_at + ttl > now
                })
                .map(|(request_id, request)| {
                    pairing_request(request_id, &request.device_name, request.platform.as_str())
                })
                .collect()
        };
        for event in events {
            notifier.emit(event);
        }
    }

    fn index_message(&self, message: FallbackMessage, own_device_id: &str) {
        let mut index = self.index.lock();
        if message.kind == FallbackKind::Request {
            if let Some(request) = message.request {
                if request.device_id != own_device_id && !index.requests.contains_key(&request.request_id) {
                    index.requests.insert(request.request_id.clone(), request);
                }
            }
            return;
        }
        match message.kind {
            FallbackKind::Grant | FallbackKind::Reject => {
                index.answered.insert(message.request_id.clone());
            }
            FallbackKind::Reveal => {
                index.revealed.insert(message.request_id.clone());
            }
            _ => {}
        }
        if let Some(subscriber) = index.subscribers.get(&message.request_id) {
            if !subscriber.is_terminal() {
                subscriber.push(Event::Fallback(message));
            }
        }
    }

    /// Largest message id older than the request TTL: galloping then binary search on message dates.
    async fn initial_cursor(&self, layout: &VaultLayout) -> Result<i64, DomainError> {
        let since = self.clock_now()
            - chrono::Duration::milliseconds(((self.timeouts.request_ttl + 60.0) * 1000.0).round() as i64);
        let first_after = |message_id: i64| async move {
            let refs = self.transport.list_sync_messages(layout, message_id, 1).await?;
            Ok::<Option<SyncMessageRef>, DomainError>(refs.into_iter().next())
        };
        let first = first_after(0).await?;
        let Some(first) = first.filter(|first| first.created_at < since) else {
            return Ok(0);
        };
        let (mut low, mut step) = (first.message_id, 64i64);
        let mut high: Option<i64> = None;
        while high.is_none() {
            let probe = first_after(low + step).await?;
            match probe {
                Some(probe) if probe.created_at < since => {
                    low = probe.message_id;
                    step *= 2;
                }
                _ => high = Some(low + step),
            }
        }
        let mut high = high.unwrap_or(low + 1);
        while high - low > 1 {
            let middle = (low + high) / 2;
            match first_after(middle).await? {
                Some(probe) if probe.created_at < since && probe.message_id <= high => low = probe.message_id,
                _ => high = middle,
            }
        }
        Ok(low)
    }

    pub(crate) async fn read_fallback(
        &self,
        layout: &VaultLayout,
        reference: &SyncMessageRef,
    ) -> Option<FallbackMessage> {
        if reference.kind != SyncMessageKind::Pairing {
            return None;
        }
        if reference.edited {
            // Bento never edits pairing messages; an edited one may say anything (an offer swapped for another).
            tracing::warn!(target: LOG_TARGET, "Integrity: ignored the edited pairing message {}", reference.message_id);
            return None;
        }
        let text = match &reference.text {
            Some(text) => text.clone(),
            None => {
                if !reference.filename.ends_with(SyncMessageKind::Pairing.suffix()) {
                    return None;
                }
                if !(0 < reference.size_bytes && reference.size_bytes <= MAX_FALLBACK_MESSAGE_BYTES as i64) {
                    return None;
                }
                let bytes = self
                    .transport
                    .download_sync_document(layout, reference.message_id, None)
                    .await
                    .ok()?;
                String::from_utf8(bytes).ok()?
            }
        };
        parse_fallback_message(&text, reference.message_id, reference.created_at)
    }

    pub(crate) async fn post_fallback(
        &self,
        layout: &VaultLayout,
        payload: Map<String, Value>,
    ) -> Result<SyncMessageRef, DomainError> {
        let bytes = canonical_json(&Value::Object(payload));
        let text =
            String::from_utf8(bytes).map_err(|_| domain_error("pairing_internal", "Pairing failed unexpectedly"))?;
        if text.chars().count() <= MAX_FALLBACK_TEXT_CHARS {
            return self
                .transport
                .post_sync_text(layout, SyncMessageKind::Pairing, &text)
                .await;
        }
        self.transport
            .post_sync_document(layout, SyncMessageKind::Pairing, text.as_bytes())
            .await
    }

    /// The only vault of this account with a readable header. Several vaults are never chosen between:
    /// whoever can create channels in the account (Telegram itself) could otherwise steer the new device.
    pub(crate) async fn discover_layout(&self) -> Result<(VaultLayout, VaultHeader), DomainError> {
        let mut candidates: Vec<(VaultLayout, VaultHeader)> = Vec::new();
        for layout in self.transport.find_vaults().await? {
            let text = self.transport.read_header_text(&layout).await?;
            let header = text.and_then(|text| VaultHeader::from_json(&text).ok());
            // Same rules as `VaultService` discovery: the parser refuses naive timestamps, `created_at` orders
            // nothing, and the header must name the layout it is pinned in.
            if let Some(header) = header {
                if header.vault_id == layout.vault_id && header.layout == layout {
                    candidates.push((layout, header));
                }
            }
        }
        if candidates.is_empty() {
            return Err(domain_error(
                "vault_not_found",
                "No Bento vault exists in this Telegram account",
            ));
        }
        if candidates.len() > 1 {
            return Err(pairing_error("pairing_vault_ambiguous"));
        }
        Ok(candidates.remove(0))
    }
}
