//! Relay transport flows: SPAKE2 handshake, encrypted application messages, and the guest's Telegram login.

use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{Map, Value};
use tokio::time::Instant;

use bento_domain::account::LoginStep;
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingCode, PairingPeer, PairingRole, PairingState, RoomMode};
use bento_domain::security::VaultKeyring;
use bento_domain::sync_codec::b64url_encode;
use bento_ports::pairing::PairingChannelPort;
use bento_ports::security::PairingCryptoSessionPort;
use bento_ports::vault::VaultContext;

use super::codec::{DEVICE_REMOVED_REASON, NUMBER_MISMATCH_REASON, generate_pairing_code, pairing_error};
use super::core::{PairingCore, seconds};
use super::messages::{
    JoinRequest, MessageType, PeerMessage, VaultGrant, join_request_message, parse_peer_message, reason_message,
    simple_message, vault_grant_message,
};
use super::session::{
    Abort, CommandKind, Event, FlowError, FlowResult, GuestLogin, Session, login_in_flight, rejection,
};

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

/// One SPAKE2 session shared by the flow (encrypt) and its frame pump (decrypt).
pub(crate) type SharedCrypto = Arc<Mutex<Box<dyn PairingCryptoSessionPort>>>;

/// A relay room shared by the flow, its pump and the cleanup.
pub(crate) type Channel = Arc<dyn PairingChannelPort>;

fn is_integrity(error: &DomainError) -> bool {
    error.code == "integrity_failed"
}

impl PairingCore {
    /// Generate a code and open its room, regenerating while the nameplate is taken.
    pub(crate) async fn open_new_room(
        &self,
        role: PairingRole,
        mode: Option<RoomMode>,
    ) -> Result<(PairingCode, Channel), DomainError> {
        for _ in 0..self.timeouts.nameplate_attempts.max(1) {
            let code = generate_pairing_code();
            match self.relay.open_room(&code.nameplate, role, mode).await {
                Ok(channel) => return Ok((code, Arc::from(channel))),
                Err(error) if error.code == "pairing_nameplate_taken" => continue,
                Err(error) => return Err(error),
            }
        }
        Err(pairing_error("pairing_relay_unavailable"))
    }

    /// The side that opened the room (and shows the code) waits the whole session for someone to use it;
    /// the side that joined expects the opener to be there already.
    async fn await_peer(&self, session: &Session, channel: &Channel, opened: bool) -> FlowResult {
        if opened {
            if !channel.wait_for_peer(self.remaining(session)).await? {
                return Err(Abort::with(PairingState::Expired, "pairing_expired").into());
            }
        } else if !channel.wait_for_peer(self.step_remaining(session)).await? {
            return Err(Abort::with(PairingState::Failed, "pairing_room_not_found").into());
        }
        Ok(())
    }

    pub(crate) async fn host_relay(
        &self,
        session: Arc<Session>,
        channel: Channel,
        context: VaultContext,
        opened: bool,
    ) -> FlowResult {
        self.await_peer(&session, &channel, opened).await?;
        self.set(&session, PairingState::Connected, None)?;
        let Some(code) = session.code.clone() else {
            return Err(Abort::with(PairingState::Failed, "pairing_internal").into());
        };
        let crypto: SharedCrypto = Arc::new(Mutex::new(self.crypto.host_session(&code.password())));
        self.handshake(&session, &channel, &crypto).await?;
        self.start_pump(&session, &channel, &crypto, PairingRole::Guest);
        let deadline = self.step_deadline(&session);
        let Some(join) = self.expect(&session, deadline, MessageType::JoinRequest).await?.join else {
            return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
        };
        self.check_relay_guest(&channel, &crypto, &join, &context).await?;
        let peer = PairingPeer {
            device_name: join.device_name.clone(),
            platform: join.platform.as_str().to_owned(),
        };
        let expected = session.data.lock().expected_peer.clone();
        if expected.is_some_and(|expected| expected != peer) {
            // A phone request names its device before the handshake; a different name now could carry the number.
            return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
        }
        session.data.lock().peer = Some(peer);
        let sas = sas_of(&crypto)?;
        if session.data.lock().confirm_number {
            let number = crypto.lock().sas_number()?;
            let mut data = session.data.lock();
            data.sas_number = Some(number);
            data.number_entry = true;
        }
        self.set(&session, PairingState::AwaitingApproval, Some(sas))?;

        let (mut token, mut authorized) = (join.login_token.clone(), join.telegram_authorized);
        loop {
            let event = self.next(&session, session.deadline).await;
            if let Some(Event::Command(kind)) = &event {
                if *kind == CommandKind::Approve {
                    break;
                }
                if *kind == CommandKind::Mismatch {
                    tracing::info!(target: LOG_TARGET, "pairing {} refused: the wrong number was picked", session.id);
                    let _ = self
                        .send(
                            &channel,
                            &crypto,
                            reason_message(MessageType::Rejected, NUMBER_MISMATCH_REASON),
                        )
                        .await;
                    return Err(Abort::with(PairingState::Failed, "pairing_number_mismatch").into());
                }
                let _ = self
                    .send(&channel, &crypto, simple_message(MessageType::Rejected))
                    .await;
                return Err(Abort::new(PairingState::Rejected, None).into());
            }
            let message = self.peer_message(event, PairingState::Expired)?;
            match message.r#type {
                MessageType::LoginToken => token = message.login_token,
                MessageType::TelegramReady => (authorized, token) = (true, None),
                _ => return Err(Abort::with(PairingState::Failed, "pairing_protocol").into()),
            }
        }

        let context = self.vault.require().await?;
        // Removal may have happened while the user looked at the emojis.
        self.check_relay_guest(&channel, &crypto, &join, &context).await?;
        let mut authorization_hash = None;
        if !authorized {
            authorization_hash = self.authorize_guest(&session, &channel, &crypto, token).await?;
        }
        let context = self.vault.require().await?;
        let sealed = self.vault_crypto.seal_for_device(
            &join.public_key,
            &self.vault_crypto.keyring_to_bytes(&context.keyring)?,
            context.layout.vault_id.as_bytes(),
        )?;
        self.send(&channel, &crypto, vault_grant_message(&context.layout, &sealed))
            .await?;
        self.record_device(
            &join.device_id,
            &join.device_name,
            join.platform,
            &join.public_key,
            authorization_hash,
        )
        .await?;
        tracing::info!(target: LOG_TARGET, "pairing {} granted vault access to a new device", session.id);
        loop {
            let event = self.next(&session, session.deadline).await;
            if matches!(event, Some(Event::Command(_))) {
                continue;
            }
            let message = self.peer_message(event, PairingState::Failed)?;
            if message.r#type == MessageType::Done {
                self.finish(&session, PairingState::Completed, None, None);
                return Ok(());
            }
            if !matches!(message.r#type, MessageType::LoginToken | MessageType::TelegramReady) {
                return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
            }
        }
    }

    async fn check_relay_guest(
        &self,
        channel: &Channel,
        crypto: &SharedCrypto,
        join: &JoinRequest,
        context: &VaultContext,
    ) -> FlowResult {
        if let Err(error) = self.check_new_device(&join.device_id, &join.public_key, context).await {
            if error.code == "pairing_device_removed" {
                let _ = self
                    .send(
                        channel,
                        crypto,
                        reason_message(MessageType::Rejected, DEVICE_REMOVED_REASON),
                    )
                    .await;
            }
            return Err(error.into());
        }
        Ok(())
    }

    /// Sign the guest in with `auth.acceptLoginToken`; fall back to the guest's own QR.
    async fn authorize_guest(
        &self,
        session: &Session,
        channel: &Channel,
        crypto: &SharedCrypto,
        mut token: Option<Vec<u8>>,
    ) -> FlowResult<Option<i64>> {
        let mut reason = "expired".to_owned();
        for _ in 0..self.timeouts.login_accept_attempts.max(1) {
            let current = match token.take() {
                Some(current) => current,
                None => {
                    self.send(channel, crypto, simple_message(MessageType::NeedLoginToken))
                        .await?;
                    let (received, ready) = self.await_login_token(session).await?;
                    if ready {
                        return Ok(None);
                    }
                    match received {
                        Some(received) => received,
                        None => continue,
                    }
                }
            };
            match self.account.accept_login_token(&current).await {
                Ok(accepted) => return Ok(accepted.authorization_hash),
                Err(error) => {
                    reason = if error.code == "telegram_login_expired" {
                        "expired".to_owned()
                    } else {
                        error.code.clone()
                    };
                    if reason != "expired" {
                        break;
                    }
                    token = None;
                }
            }
        }
        tracing::info!(target: LOG_TARGET, "pairing {} could not accept the login token: {}", session.id, reason);
        self.send(
            channel,
            crypto,
            reason_message(MessageType::TelegramLoginFailed, &reason),
        )
        .await?;
        self.set(session, PairingState::NeedsTelegramLogin, None)?;
        loop {
            let event = self.next(session, session.deadline).await;
            if matches!(event, Some(Event::Command(_))) {
                continue;
            }
            let message = self.peer_message(event, PairingState::Expired)?;
            if message.r#type == MessageType::TelegramReady {
                self.set(session, PairingState::Approving, None)?;
                return Ok(None);
            }
            if message.r#type != MessageType::LoginToken {
                return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
            }
        }
    }

    async fn await_login_token(&self, session: &Session) -> FlowResult<(Option<Vec<u8>>, bool)> {
        let deadline = session
            .deadline
            .min(Self::now() + seconds(self.timeouts.login_token_wait));
        loop {
            let event = self.next(session, deadline).await;
            let Some(event) = event else {
                if Self::now() >= session.deadline {
                    return Err(Abort::with(PairingState::Expired, "pairing_expired").into());
                }
                return Ok((None, false));
            };
            if matches!(event, Event::Command(_)) {
                continue;
            }
            let message = self.peer_message(Some(event), PairingState::Expired)?;
            match message.r#type {
                MessageType::LoginToken => return Ok((message.login_token, false)),
                MessageType::TelegramReady => return Ok((None, true)),
                _ => return Err(Abort::with(PairingState::Failed, "pairing_protocol").into()),
            }
        }
    }

    pub(crate) async fn guest_relay(
        &self,
        session: Arc<Session>,
        channel: Channel,
        code: PairingCode,
        opened: bool,
    ) -> FlowResult {
        self.await_peer(&session, &channel, opened).await?;
        self.set(&session, PairingState::Connected, None)?;
        let crypto: SharedCrypto = Arc::new(Mutex::new(self.crypto.guest_session(&code.password())));
        self.handshake(&session, &channel, &crypto).await?;
        self.start_pump(&session, &channel, &crypto, PairingRole::Host);
        let identity = self.vault.device_identity().await?;
        let mut status = self.account.status().await?;
        if !status.authorized() {
            status = self.account.start_qr_login().await?;
        }
        let mut login = GuestLogin {
            authorized: status.authorized(),
            ..GuestLogin::default()
        };
        if !login.authorized {
            login.sent_token = status.qr_token.clone();
            if login.sent_token.is_none() {
                return Err(Abort::with(PairingState::Failed, "telegram_login_expired").into());
            }
        }
        let info = self.local_info().await?;
        self.send(
            &channel,
            &crypto,
            join_request_message(
                &identity,
                &info.name,
                info.platform,
                &info.app_version,
                login.sent_token.as_deref(),
            ),
        )
        .await?;
        let sas = sas_of(&crypto)?;
        if session.data.lock().confirm_number {
            let number = crypto.lock().sas_number()?;
            session.data.lock().sas_number = Some(number);
        }
        self.set(&session, PairingState::AwaitingApproval, Some(sas))?;

        let mut grant: Option<VaultGrant> = None;
        let mut keyring: Option<VaultKeyring> = None;
        let mut next_poll = Self::now() + seconds(self.timeouts.login_poll_interval);
        while keyring.is_none() || !login.authorized {
            let wake = if login.authorized {
                session.deadline
            } else {
                session.deadline.min(next_poll)
            };
            let event = self.next(&session, wake).await;
            let Some(event) = event else {
                if Self::now() >= session.deadline {
                    return Err(Abort::with(PairingState::Expired, "pairing_expired").into());
                }
                self.guest_poll(&session, &channel, &crypto, &mut login, keyring.is_some())
                    .await?;
                let interval = self.timeouts.login_poll_interval;
                let wait = if login.want_token { interval.min(0.5) } else { interval };
                next_poll = Self::now() + seconds(wait);
                continue;
            };
            if matches!(event, Event::Command(_)) {
                continue;
            }
            let message = self.peer_message(Some(event), PairingState::Expired)?;
            match message.r#type {
                MessageType::NeedLoginToken => {
                    if login.authorized {
                        self.send(&channel, &crypto, simple_message(MessageType::TelegramReady))
                            .await?;
                    } else {
                        login.want_token = true;
                        next_poll = Self::now();
                    }
                }
                MessageType::TelegramLoginFailed => {
                    self.guest_login_failed(&session, &channel, &crypto, &mut login).await?;
                    next_poll = Self::now() + seconds(self.timeouts.login_poll_interval);
                }
                MessageType::Rejected => return Err(rejection(message.reason.as_deref()).into()),
                MessageType::VaultGrant if keyring.is_none() => {
                    let Some(received) = message.grant else {
                        return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
                    };
                    let vault_id = received.layout.vault_id.clone();
                    keyring = Some(self.open_grant(&identity, &received.sealed_keyring, &vault_id, &vault_id)?);
                    grant = Some(received);
                    if session.state() != PairingState::Approving {
                        self.set(&session, PairingState::Approving, None)?;
                    }
                    if !login.authorized {
                        login.grace_deadline = Some(Self::now() + seconds(self.timeouts.authorization_grace));
                        next_poll = Self::now();
                    }
                }
                _ => return Err(Abort::with(PairingState::Failed, "pairing_protocol").into()),
            }
        }

        let (Some(grant), Some(keyring)) = (grant, keyring) else {
            return Err(Abort::with(PairingState::Failed, "pairing_internal").into());
        };
        if session.state() != PairingState::Approving {
            self.set(&session, PairingState::Approving, None)?;
        }
        session.data.lock().telegram_login_url = None;
        self.check_signed_in_phone(&session).await?;
        self.set(&session, PairingState::Bootstrapping, None)?;
        self.vault.install(&grant.layout, &keyring).await?;
        self.send(&channel, &crypto, simple_message(MessageType::Done)).await?;
        self.finish(&session, PairingState::Completed, None, None);
        Ok(())
    }

    /// Phone sign-in: the account the host signed this device in to must be the number the person typed. A device
    /// that read the request from the relay (it knows the number) but is not on that account cannot hand this one
    /// its own vault; the session it gave is signed out again.
    async fn check_signed_in_phone(&self, session: &Session) -> FlowResult {
        let Some(expected) = session.data.lock().expected_phone.clone() else {
            return Ok(());
        };
        let actual = self.account.account_phone().await?;
        if actual.as_deref() == Some(expected.as_str()) {
            return Ok(());
        }
        tracing::warn!(target: LOG_TARGET, "pairing {} refused: the Telegram account is not the typed number", session.id);
        if let Err(error) = self.account.log_out().await {
            tracing::warn!(target: LOG_TARGET, "pairing {} could not sign out: {}", session.id, error.code);
        }
        Err(Abort::with(PairingState::Failed, "pairing_phone_mismatch").into())
    }

    /// Advance this device's own Telegram login while it waits for the host.
    async fn guest_poll(
        &self,
        session: &Session,
        channel: &Channel,
        crypto: &SharedCrypto,
        login: &mut GuestLogin,
        grant_received: bool,
    ) -> FlowResult {
        let mut status = self.account.poll_login().await?;
        if status.authorized() {
            login.authorized = true;
            session.data.lock().telegram_login_url = None;
            if !grant_received && (login.login_failed || login.want_token) {
                self.send(channel, crypto, simple_message(MessageType::TelegramReady))
                    .await?;
            }
            login.want_token = false;
            if session.state() == PairingState::NeedsTelegramLogin {
                self.set(session, PairingState::Approving, None)?;
            }
            return Ok(());
        }
        let own_qr =
            login.login_failed || (grant_received && login.grace_deadline.is_some_and(|grace| Self::now() >= grace));
        if login_in_flight(status.step) {
            // A cloud password (the host accepted the token) or a phone login the person started here: keep that
            // single login going; a new QR would reset it. The UI follows `/account` for the code/password step.
            session.data.lock().telegram_login_url = None;
            if session.state() != PairingState::NeedsTelegramLogin {
                self.set(session, PairingState::NeedsTelegramLogin, None)?;
            }
            return Ok(());
        }
        if status.step != LoginStep::QrPending || status.qr_token.is_none() {
            status = self.account.start_qr_login().await?;
            if status.qr_token.is_none() {
                return Ok(());
            }
        }
        if own_qr {
            session.data.lock().telegram_login_url = status.qr_url.clone();
            if session.state() != PairingState::NeedsTelegramLogin {
                self.set(session, PairingState::NeedsTelegramLogin, None)?;
            }
        } else if !grant_received && status.qr_token != login.sent_token {
            if let Some(token) = status.qr_token.clone() {
                let mut message = simple_message(MessageType::LoginToken);
                message.insert("login_token_b64".to_owned(), Value::from(b64url_encode(&token)));
                self.send(channel, crypto, message).await?;
                login.sent_token = Some(token);
                login.want_token = false;
            }
        }
        Ok(())
    }

    async fn guest_login_failed(
        &self,
        session: &Session,
        channel: &Channel,
        crypto: &SharedCrypto,
        login: &mut GuestLogin,
    ) -> FlowResult {
        login.login_failed = true;
        login.want_token = false;
        if login.authorized {
            self.send(channel, crypto, simple_message(MessageType::TelegramReady))
                .await?;
            return Ok(());
        }
        let mut status = self.account.poll_login().await?;
        if status.authorized() {
            login.authorized = true;
            self.send(channel, crypto, simple_message(MessageType::TelegramReady))
                .await?;
            return Ok(());
        }
        if login_in_flight(status.step) {
            session.data.lock().telegram_login_url = None;
        } else {
            if status.step != LoginStep::QrPending {
                status = self.account.start_qr_login().await?;
            }
            session.data.lock().telegram_login_url = status.qr_url.clone();
        }
        self.set(session, PairingState::NeedsTelegramLogin, None)?;
        Ok(())
    }

    /// SPAKE2 then key confirmation; a mismatch aborts and burns the room.
    async fn handshake(&self, session: &Session, channel: &Channel, crypto: &SharedCrypto) -> FlowResult {
        let start = crypto.lock().start()?;
        channel.send(&start).await?;
        let peer = channel.receive(self.step_remaining(session)).await?;
        if let Err(error) = crypto.lock().finish(&peer) {
            if is_integrity(&error) {
                return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
            }
            return Err(error.into());
        }
        let confirmation = crypto.lock().confirmation()?;
        channel.send(&confirmation).await?;
        let peer_confirmation = channel.receive(self.step_remaining(session)).await?;
        if let Err(error) = crypto.lock().verify_peer_confirmation(&peer_confirmation) {
            if is_integrity(&error) {
                return Err(Abort::with(PairingState::Failed, "pairing_code_mismatch").into());
            }
            return Err(error.into());
        }
        Ok(())
    }

    fn start_pump(&self, session: &Arc<Session>, channel: &Channel, crypto: &SharedCrypto, sender: PairingRole) {
        let handle = tokio::spawn(pump(
            Arc::clone(session),
            Arc::clone(channel),
            Arc::clone(crypto),
            sender,
        ));
        session.data.lock().pump = Some(handle);
    }

    pub(crate) async fn send(
        &self,
        channel: &Channel,
        crypto: &SharedCrypto,
        message: Map<String, Value>,
    ) -> Result<(), DomainError> {
        let frame = crypto.lock().encrypt_message(&message)?;
        channel.send(&frame).await
    }

    async fn expect(&self, session: &Session, deadline: Instant, message_type: MessageType) -> FlowResult<PeerMessage> {
        loop {
            let event = self.next(session, deadline).await;
            if matches!(event, Some(Event::Command(_))) {
                continue;
            }
            if event.is_none() && Self::now() < session.deadline {
                return Err(Abort::with(PairingState::Failed, "pairing_timeout").into());
            }
            let message = self.peer_message(event, PairingState::Expired)?;
            if message.r#type != message_type {
                return Err(Abort::with(PairingState::Failed, "pairing_protocol").into());
            }
            return Ok(message);
        }
    }

    fn peer_message(&self, event: Option<Event>, expired_state: PairingState) -> Result<PeerMessage, FlowError> {
        match event {
            None => Err(Abort::with(expired_state, "pairing_expired").into()),
            Some(Event::Closed(code)) => {
                if code == "pairing_expired" {
                    Err(Abort::with(expired_state, &code).into())
                } else {
                    Err(Abort::with(PairingState::Failed, &code).into())
                }
            }
            Some(Event::Peer(message)) => Ok(message),
            Some(_) => Err(Abort::with(PairingState::Failed, "pairing_protocol").into()),
        }
    }
}

fn sas_of(crypto: &SharedCrypto) -> Result<Vec<String>, DomainError> {
    let (first, second, third, fourth) = crypto.lock().sas()?;
    Ok(vec![first, second, third, fourth])
}

/// Decrypt and parse relay frames into session events until the channel closes or misbehaves.
async fn pump(session: Arc<Session>, channel: Channel, crypto: SharedCrypto, sender: PairingRole) {
    loop {
        let frame = match channel.receive(3600.0).await {
            Ok(frame) => frame,
            Err(error) if error.code == "pairing_timeout" => continue,
            Err(error) => {
                session.push(Event::Closed(error.code));
                return;
            }
        };
        let decrypted = crypto.lock().decrypt_message(&frame);
        match decrypted.and_then(|payload| parse_peer_message(&payload, sender)) {
            Ok(message) => session.push(Event::Peer(message)),
            Err(_) => {
                session.push(Event::Closed("pairing_protocol".to_owned()));
                return;
            }
        }
    }
}
