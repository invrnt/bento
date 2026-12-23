//! The organizer's side of invitations (architecture `shared-spaces.md` § Invitations): links, requests, admission.
//!
//! An invitation's secret and Telegram links are in the key store before its row exists, and leave it last: a finished
//! invitation that still has them is one whose links may still be open, so the next pass closes it again.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::space_crypto::{SIG_FIELD, document_signing_message, invite_grant_aad, verify_document};
use bento_domain::space_invites::{
    GrantSecrets, INVITE_ID_PREFIX, InviteLink, InviteRequestRow, InviteRow, InviteSecret, InviteState, RequestState,
    SPACE_ALREADY_MEMBER, SPACE_FORMER_MEMBER, SPACE_INVITE_EXPIRED, SPACE_INVITE_REVOKED, SPACE_INVITE_USED,
    SPACE_INVITES_LIMIT, SPACE_MEMBERS_LIMIT, SPACE_REQUEST_NOT_FOUND, SpaceGrantDocument, SpaceHello, TAG_FIELD,
    invite_error, telegram_invite_hash,
};
use bento_domain::space_membership::{InviteFields, MemberKeys, OwnerKeys, invite_store_name};
use bento_domain::space_rules::{MemberEntry, Registry};
use bento_domain::spaces::{INVITE_LIFETIME_DAYS, MAX_OPEN_INVITES, MAX_SPACE_MEMBERS, SpaceRole};
use bento_domain::sync::{SYNC_MESSAGE_MISSING, SyncMessageKind};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{CURSOR, SPACE_HELLO_PREFIX};
use bento_domain::vault::{VaultLayout, canonical_json, isoformat};
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{ChannelRole, SpaceContext};
use chrono::{DateTime, Duration};

use super::super::keys::SPACE_SYNC_PENDING;
use super::{ReconcileReport, SharedSpaces, SpaceParts};
use crate::sync::shared::{epoch_gap, space_keys_missing};

/// Sync messages listed at a time while looking for invitation documents, and pages read per pass.
const SCAN_PAGE: i64 = 100;
pub(super) const SCAN_PAGES: usize = 20;
/// Largest hello or grant worth downloading.
const MAX_INVITE_DOCUMENT_BYTES: i64 = 256 * 1024;

/// An invitation as its organizer sees it. The links are there only while it is open.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteView {
    pub invite: InviteRow,
    pub requests: Vec<InviteRequestRow>,
    /// `bento://invite?...`
    pub deep_link: Option<String>,
    /// `https://<site>/invite#...`; also absent without a public site.
    pub web_link: Option<String>,
}

impl std::fmt::Debug for InviteView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteView")
            .field("invite", &self.invite)
            .field("requests", &self.requests)
            .field("has_link", &self.deep_link.is_some())
            .finish()
    }
}

/// Where this device is with one invitation (`SPACE_HELLO_PREFIX + invite_id`, space sync state).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct InviteProgress {
    /// Every message up to this one was looked at.
    after: i64,
    /// The organizer's key version in the link (known on the device that made it).
    #[serde(skip_serializing_if = "Option::is_none")]
    key_version: Option<i64>,
}

/// The invitation documents of one page of a Sync channel.
pub(super) struct DocumentPage {
    /// `(message id, bytes)`, ascending.
    pub documents: Vec<(i64, Vec<u8>)>,
    /// The last message of the page.
    pub through: i64,
    pub more: bool,
}

fn progress_key(invite_id: &str) -> String {
    format!("{SPACE_HELLO_PREFIX}{invite_id}")
}

fn sync_pending(reason: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("reason".into(), Value::from(reason));
    DomainError::new(
        SPACE_SYNC_PENDING,
        "Sync this space before inviting or admitting anyone",
        details,
    )
}

fn state_error(state: InviteState) -> Option<DomainError> {
    match state {
        InviteState::Completed => Some(invite_error(SPACE_INVITE_USED)),
        InviteState::Revoked => Some(invite_error(SPACE_INVITE_REVOKED)),
        InviteState::Expired => Some(invite_error(SPACE_INVITE_EXPIRED)),
        InviteState::Open | InviteState::Approved => None,
    }
}

fn invite_fields(invite: &InviteRow) -> InviteFields {
    InviteFields {
        space_id: invite.space_id.clone(),
        created_at: isoformat(&invite.created_at),
        expires_at: isoformat(&invite.expires_at),
        // The links go with the secret, never in clear.
        sync_link: None,
        files_link: None,
        state: invite.state.as_str().to_string(),
        approved_user_id: invite.approved_user_id,
    }
}

/// Without telling, through timing, how much of a guess was right.
fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// Whether `hello` comes from the admitted account and from someone who holds the link: right space, invitation and
/// account, `tag` made with the link's secret, `sig` made with the keys it announces.
fn authentic_hello(
    crypto: &dyn SpaceCryptoPort,
    hello: &SpaceHello,
    invite: &InviteRow,
    secret: &[u8],
) -> Result<bool, DomainError> {
    if hello.space_id != invite.space_id
        || hello.invite_id != invite.id
        || Some(hello.user_id) != invite.approved_user_id
    {
        return Ok(false);
    }
    let tag = crypto.invite_tag(secret, &invite.id, &SpaceHello::tag_message(&hello.document))?;
    Ok(same_bytes(&tag, &hello.tag) && verify_document(crypto.verifier(), &hello.sign_pub, &hello.document))
}

fn member_keys(context: &SpaceContext) -> Result<MemberKeys, DomainError> {
    context
        .member
        .as_ref()
        .map(|member| member.keys())
        .ok_or_else(|| DomainError::space_not_ready(&context.space_id))
}

fn is_active(registry: &Registry, user_id: i64) -> bool {
    registry.member(user_id).is_some_and(MemberEntry::is_active)
}

impl SharedSpaces {
    // What the organizer asks for

    /// A new invitation for one person, valid for [`INVITE_LIFETIME_DAYS`] days.
    pub async fn create_invite(&self, space_id: &str) -> Result<InviteView, DomainError> {
        let _guard = self.locked().await;
        let context = self.owned(space_id).await?;
        let parts = self.parts(space_id)?;
        self.require_admissions(space_id, &parts).await?;
        let registry = self.deps.registry.registry(space_id).await?;
        if registry.member(registry.owner_user_id).is_none() {
            return Err(sync_pending("outbox"));
        }
        if registry.active_members().count() as i64 >= MAX_SPACE_MEMBERS {
            return Err(invite_error(SPACE_MEMBERS_LIMIT));
        }
        let now = self.deps.clock.now();
        let open = self.deps.invites.invites(Some(space_id)).await?;
        let open = open
            .iter()
            .filter(|invite| !invite.state.is_finished() && invite.expires_at > now)
            .count();
        if open as i64 >= MAX_OPEN_INVITES {
            return Err(invite_error(SPACE_INVITES_LIMIT));
        }

        // The link carries whole seconds.
        let expires_at = DateTime::from_timestamp((now + Duration::days(INVITE_LIFETIME_DAYS)).timestamp(), 0)
            .ok_or_else(|| DomainError::validation_failed("Invalid expiry", None))?;
        let invite = InviteRow {
            id: format!("{INVITE_ID_PREFIX}{}", uuid::Uuid::new_v4().simple()),
            space_id: space_id.to_string(),
            created_at: now,
            expires_at,
            state: InviteState::Open,
            approved_user_id: None,
            completed_at: None,
        };
        let title = format!("bento:{}", invite.id);
        let (sync, files) = (context.layout.sync_channel_id, context.layout.files_channel_id);
        let sync_link = self.deps.telegram.export_join_link(sync, &title, expires_at).await?;
        let files_link = match self.deps.telegram.export_join_link(files, &title, expires_at).await {
            Ok(link) => link,
            Err(error) => {
                // Nobody has the first link: if this fails too it just expires.
                let _ = self.deps.telegram.revoke_join_link(sync, &sync_link).await;
                return Err(error);
            }
        };
        let secret = InviteSecret {
            secret: self.deps.crypto.random_secret(),
            sync_link,
            files_link,
        };
        // The row first, as cancelled: the links a crash leaves in the key store are then found and closed.
        let unopened = InviteRow {
            state: InviteState::Revoked,
            ..invite.clone()
        };
        self.deps.invites.save_invite(&unopened).await?;
        self.deps
            .key_store
            .put(&invite_store_name(&invite.id), &secret.to_bytes())
            .await?;
        // Nobody can have answered yet: what the engine pulled so far needs no second look.
        let after = parts
            .state
            .get_value(CURSOR)
            .await?
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        let progress = InviteProgress {
            after,
            key_version: Some(member_keys(&context)?.key_version),
        };
        self.save_progress(&parts, &invite.id, &progress).await?;
        self.deps.invites.save_invite(&invite).await?;
        self.deps
            .membership
            .publish_invite(&invite.id, &invite_fields(&invite))
            .await?;
        self.invite_view(&context, invite).await
    }

    /// The invitations still open or approved, newest first.
    pub async fn invites(&self, space_id: &str) -> Result<Vec<InviteView>, DomainError> {
        let _guard = self.locked().await;
        let context = self.owned(space_id).await?;
        let mut views = Vec::new();
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            if !invite.state.is_finished() {
                views.push(self.invite_view(&context, invite).await?);
            }
        }
        Ok(views)
    }

    /// Cancel an invitation. One already used stays so (`space_invite_used`).
    pub async fn revoke_invite(&self, space_id: &str, invite_id: &str) -> Result<InviteView, DomainError> {
        let _guard = self.locked().await;
        let context = self.owned(space_id).await?;
        let mut invite = self.invite_of(space_id, invite_id).await?;
        if invite.state == InviteState::Completed {
            return Err(invite_error(SPACE_INVITE_USED));
        }
        if !invite.state.is_finished() {
            let registry = self.deps.registry.registry(space_id).await?;
            // Admitted: only the grant is missing, and taking that away is removing a member.
            if invite
                .approved_user_id
                .is_some_and(|user_id| is_active(&registry, user_id))
            {
                return Err(invite_error(SPACE_INVITE_USED));
            }
            self.mark_finished(&mut invite, InviteState::Revoked).await?;
            // Cancelled from here on; what Telegram did not take now, the next pass repeats.
            self.forget_progress(&self.parts(space_id)?, invite_id).await?;
            if let Err(error) = self.close_invite(&context, &invite).await {
                tracing::warn!("Could not close a cancelled invitation yet ({})", error.code);
            }
        }
        self.invite_view(&context, invite).await
    }

    /// Admit the account `user_id`, which asked to join with this invitation. The keys follow by themselves once that
    /// person's device introduces itself.
    pub async fn approve_request(
        &self,
        space_id: &str,
        invite_id: &str,
        user_id: i64,
    ) -> Result<InviteView, DomainError> {
        let _guard = self.locked().await;
        let context = self.owned(space_id).await?;
        let parts = self.parts(space_id)?;
        self.require_admissions(space_id, &parts).await?;
        let mut invite = self.invite_of(space_id, invite_id).await?;
        if let Some(error) = state_error(invite.state) {
            return Err(error);
        }
        if invite.expires_at <= self.deps.clock.now() {
            return Err(invite_error(SPACE_INVITE_EXPIRED));
        }
        if invite.approved_user_id.is_some_and(|approved| approved != user_id) {
            return Err(invite_error(SPACE_INVITE_USED));
        }
        let mut request = self.request_of(invite_id, user_id).await?;
        let registry = self.deps.registry.registry(space_id).await?;
        match registry.member(user_id) {
            Some(member) if member.is_active() => return Err(invite_error(SPACE_ALREADY_MEMBER)),
            Some(_) => return Err(invite_error(SPACE_FORMER_MEMBER)),
            None => {}
        }
        if invite.approved_user_id.is_none() {
            let admitted = self
                .deps
                .invites
                .invites(Some(space_id))
                .await?
                .iter()
                .filter(|other| {
                    other.state == InviteState::Approved
                        && other
                            .approved_user_id
                            .is_some_and(|other| other != user_id && !is_active(&registry, other))
                })
                .count();
            if (registry.active_members().count() + admitted) as i64 >= MAX_SPACE_MEMBERS {
                return Err(invite_error(SPACE_MEMBERS_LIMIT));
            }
        }
        invite.state = InviteState::Approved;
        invite.approved_user_id = Some(user_id);
        self.deps.invites.save_invite(&invite).await?;
        request.state = RequestState::Approved;
        self.deps.invites.save_request(&request).await?;
        self.deps
            .membership
            .publish_invite(&invite.id, &invite_fields(&invite))
            .await?;
        // The decision is taken; the reconciler repeats what Telegram did not take now.
        if let Err(error) = self.admit_account(&context, user_id).await {
            tracing::warn!("Could not admit an approved account yet ({})", error.code);
        }
        self.invite_view(&context, invite).await
    }

    /// Turn down a request. That account stays turned down for this invitation.
    pub async fn reject_request(
        &self,
        space_id: &str,
        invite_id: &str,
        user_id: i64,
    ) -> Result<InviteView, DomainError> {
        let _guard = self.locked().await;
        let context = self.owned(space_id).await?;
        let invite = self.invite_of(space_id, invite_id).await?;
        if let Some(error) = state_error(invite.state) {
            return Err(error);
        }
        if invite.approved_user_id == Some(user_id) {
            return Err(invite_error(SPACE_INVITE_USED));
        }
        let Some(mut request) = self.find_request(invite_id, user_id).await? else {
            return Err(invite_error(SPACE_REQUEST_NOT_FOUND));
        };
        request.state = RequestState::Dismissed;
        self.deps.invites.save_request(&request).await?;
        if let Err(error) = self.dismiss_account(&context, user_id).await {
            tracing::warn!("Could not dismiss a join request yet ({})", error.code);
        }
        self.invite_view(&context, invite).await
    }

    // The reconciler's part

    /// Carry on with every invitation of a space this person owns. One invitation's failure does not stop the others.
    pub(super) async fn step_invites(&self, space_id: &str, report: &mut ReconcileReport) -> Result<(), DomainError> {
        if self.row(space_id).await?.role != SpaceRole::Owner {
            return Ok(());
        }
        let Some(context) = self.deps.sessions.current(space_id).await? else {
            return Ok(());
        };
        let parts = self.parts(space_id)?;
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            let id = invite.id.clone();
            match self.step_invite(&context, &parts, invite).await {
                Ok(pending) => report.pending |= pending,
                Err(error) => {
                    tracing::warn!("An invitation could not move on ({})", error.code);
                    report.failed(&id, &error);
                }
            }
        }
        Ok(())
    }

    /// Finish every invitation of a space about to be deleted. Its channels go, and the links with them, so Telegram
    /// is not asked for anything.
    pub(super) async fn close_invites(&self, space_id: &str) -> Result<(), DomainError> {
        for mut invite in self.deps.invites.invites(Some(space_id)).await? {
            let finished = invite.state.is_finished();
            if finished && self.invite_secret(&invite.id).await?.is_none() {
                continue;
            }
            if !finished {
                self.mark_finished(&mut invite, InviteState::Revoked).await?;
            }
            self.deps
                .membership
                .publish_invite(&invite.id, &invite_fields(&invite))
                .await?;
        }
        Ok(())
    }

    /// Returns whether someone is on the way in (an open invitation just waits for a person).
    async fn step_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        mut invite: InviteRow,
    ) -> Result<bool, DomainError> {
        let now = self.deps.clock.now();
        let secret = self.invite_secret(&invite.id).await?;
        if invite.state.is_finished() {
            if secret.is_some() {
                self.forget_progress(parts, &invite.id).await?;
                self.close_invite(context, &invite).await?;
            }
            return Ok(false);
        }
        let expired = invite.expires_at <= now;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        let progress = self.progress(parts, &invite.id).await?;
        // The invitee would refuse a grant signed with any key but the link's.
        let stale = progress
            .key_version
            .zip(context.member.as_ref())
            .is_some_and(|(version, member)| member.keys().key_version != version);

        let approved = invite
            .approved_user_id
            .filter(|_| invite.state == InviteState::Approved);
        let Some(user_id) = approved else {
            if expired || stale {
                let state = if expired {
                    InviteState::Expired
                } else {
                    InviteState::Revoked
                };
                self.finish_invite(context, parts, &mut invite, state).await?;
            } else if let Some(secret) = &secret {
                self.refresh_requests(context, &registry, &invite, secret).await?;
            }
            return Ok(false);
        };

        if self.admission_block(&context.space_id, parts).await?.is_some() {
            // Nobody new until every key is here (S35-R3), not even to say the time is up: a hello may be waiting.
            return Ok(true);
        }
        match registry.member(user_id) {
            Some(member) if member.is_active() => {
                if self.removal_pending(&context.space_id, user_id).await? {
                    self.finish_invite(context, parts, &mut invite, InviteState::Revoked)
                        .await?;
                    return Ok(false);
                }
                if self.grant(context, parts, &invite, member).await? {
                    self.finish_invite(context, parts, &mut invite, InviteState::Completed)
                        .await?;
                    return Ok(false);
                }
                return Ok(true);
            }
            Some(_) => {
                self.finish_invite(context, parts, &mut invite, InviteState::Revoked)
                    .await?;
                return Ok(false);
            }
            None => {}
        }
        if stale {
            self.finish_invite(context, parts, &mut invite, InviteState::Revoked)
                .await?;
            return Ok(false);
        }
        let Some(secret) = secret else {
            // On its way from the device that made the invitation.
            if expired {
                self.finish_invite(context, parts, &mut invite, InviteState::Expired)
                    .await?;
            }
            return Ok(!expired);
        };
        if !expired {
            self.admit_account(context, user_id).await?;
        }
        match self.find_hello(context, parts, &invite, &secret, progress).await? {
            HelloScan::Found(hello) => {
                self.record_member(context, parts, &registry, &invite, &hello).await?;
                Ok(true)
            }
            HelloScan::More => Ok(true),
            HelloScan::None if expired => {
                self.finish_invite(context, parts, &mut invite, InviteState::Expired)
                    .await?;
                Ok(false)
            }
            HelloScan::None => Ok(true),
        }
    }

    /// Whom Telegram lists as waiting. People who cannot be admitted are turned down at once.
    async fn refresh_requests(
        &self,
        context: &SpaceContext,
        registry: &Registry,
        invite: &InviteRow,
        secret: &InviteSecret,
    ) -> Result<(), DomainError> {
        let known = self.deps.invites.requests(&invite.id).await?;
        let mut seen: Vec<i64> = Vec::new();
        for (channel_id, link) in channels_and_links(context, secret) {
            for requester in self.deps.telegram.list_join_requests(channel_id, link).await? {
                let user_id = requester.user_id;
                let before = known.iter().find(|request| request.user_id == user_id);
                let dismissed = before.is_some_and(|request| request.state == RequestState::Dismissed)
                    || registry.member(user_id).is_some();
                if dismissed {
                    self.deps
                        .telegram
                        .decide_join_request(channel_id, user_id, false)
                        .await?;
                }
                if seen.contains(&user_id) {
                    continue;
                }
                seen.push(user_id);
                let request = InviteRequestRow {
                    invite_id: invite.id.clone(),
                    user_id,
                    name: requester.name,
                    username: requester.username,
                    is_contact: requester.is_contact,
                    requested_at: before.map_or(requester.requested_at, |request| request.requested_at),
                    state: if dismissed {
                        RequestState::Dismissed
                    } else {
                        before.map_or(RequestState::Pending, |request| request.state)
                    },
                };
                if before != Some(&request) {
                    self.deps.invites.save_request(&request).await?;
                }
            }
        }
        Ok(())
    }

    /// Let an approved account into both channels, with the right to post.
    async fn admit_account(&self, context: &SpaceContext, user_id: i64) -> Result<(), DomainError> {
        for channel_id in channels(context) {
            let participants = self.deps.telegram.participants(channel_id).await?;
            let role = participants
                .iter()
                .find(|participant| participant.user_id == user_id)
                .map_or(ChannelRole::None, |participant| participant.role);
            match role {
                ChannelRole::Admin | ChannelRole::Creator => continue,
                ChannelRole::Subscriber => {}
                ChannelRole::None => {
                    // `false` (nothing to decide) is either an approval whose reply was lost or a request that did not
                    // reach this channel yet: the promotion tells them apart.
                    self.deps
                        .telegram
                        .decide_join_request(channel_id, user_id, true)
                        .await?;
                }
            }
            self.deps.telegram.promote_member(channel_id, user_id).await?;
        }
        Ok(())
    }

    async fn dismiss_account(&self, context: &SpaceContext, user_id: i64) -> Result<(), DomainError> {
        for channel_id in channels(context) {
            self.deps
                .telegram
                .decide_join_request(channel_id, user_id, false)
                .await?;
        }
        Ok(())
    }

    /// The first authentic hello of the approved account that was not looked at yet.
    async fn find_hello(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &InviteRow,
        secret: &InviteSecret,
        mut progress: InviteProgress,
    ) -> Result<HelloScan, DomainError> {
        for _ in 0..SCAN_PAGES {
            let page = self.invite_documents(&context.layout, progress.after).await?;
            for (message_id, bytes) in &page.documents {
                let Some(hello) = SpaceHello::parse(bytes) else {
                    continue;
                };
                if authentic_hello(self.deps.crypto.as_ref(), &hello, invite, &secret.secret)? {
                    // The grant, if another device posts it, comes after this message.
                    progress.after = message_id - 1;
                    self.save_progress(parts, &invite.id, &progress).await?;
                    return Ok(HelloScan::Found(Box::new(hello)));
                }
                if hello.invite_id == invite.id {
                    tracing::warn!("Ignored a hello that does not prove it holds the invitation");
                }
            }
            if page.through > progress.after {
                progress.after = page.through;
                self.save_progress(parts, &invite.id, &progress).await?;
            }
            if !page.more {
                return Ok(HelloScan::None);
            }
        }
        Ok(HelloScan::More)
    }

    /// Publish the `member` row of whoever wrote `hello`.
    async fn record_member(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        hello: &SpaceHello,
    ) -> Result<(), DomainError> {
        if registry.active_members().count() as i64 >= MAX_SPACE_MEMBERS {
            return Err(invite_error(SPACE_MEMBERS_LIMIT));
        }
        // The name Telegram showed when they were approved, not the one they claim.
        let request = self.find_request(&invite.id, hello.user_id).await?;
        let (name, username) = match &request {
            Some(request) => (request.name.as_str(), request.username.as_deref()),
            None => (hello.name.as_str(), hello.username.as_deref()),
        };
        let op = parts
            .writer
            .add_member_op(
                context,
                hello.user_id,
                name,
                username,
                &hello.sign_pub,
                &hello.box_pub,
                hello.key_version,
                self.deps.clock.now(),
            )
            .await?;
        parts.writer.record_ops(context, &[op]).await?;
        self.request_sync(parts).await
    }

    /// Give an admitted member the space's keys. `false` while their `member` row is not in the channel yet.
    ///
    /// The keys are sealed to the ones in the registry: a later hello with others changes nothing.
    async fn grant(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &InviteRow,
        member: &MemberEntry,
    ) -> Result<bool, DomainError> {
        if !self.registry_settled(parts).await? {
            self.request_sync(parts).await?;
            return Ok(false);
        }
        let (channel_epoch, _) = self.position(parts).await?;
        if context.keyring.current_epoch != channel_epoch {
            return Ok(false);
        }
        let keys = member_keys(context)?;
        let sign_pub = self.deps.crypto.sign_public_key(&keys)?;
        // A grant may be there already: this device's own, whose reply was lost, or another device's.
        let mut progress = self.progress(parts, &invite.id).await?;
        let mut at_end = false;
        for _ in 0..SCAN_PAGES {
            let page = self.invite_documents(&context.layout, progress.after).await?;
            let granted = page.documents.iter().any(|(_, bytes)| {
                SpaceGrantDocument::parse(bytes).is_some_and(|grant| {
                    grant.space_id == invite.space_id
                        && grant.invite_id == invite.id
                        && grant.user_id == member.user_id
                        && verify_document(self.deps.crypto.verifier(), &sign_pub, &grant.document)
                })
            });
            if granted {
                return Ok(true);
            }
            if page.through > progress.after {
                progress.after = page.through;
                self.save_progress(parts, &invite.id, &progress).await?;
            }
            if !page.more {
                at_end = true;
                break;
            }
        }
        if !at_end {
            return Ok(false);
        }

        let row = self.row(&context.space_id).await?;
        let owner = self
            .deps
            .registry
            .owner_keys(&context.space_id)
            .await?
            .ok_or_else(|| DomainError::space_not_ready(&context.space_id))?;
        let owner = owner.merge(&OwnerKeys {
            user_id: context.account.user_id,
            key_version: keys.key_version,
            keys: [(keys.key_version, sign_pub)].into_iter().collect(),
        })?;
        let content = GrantSecrets {
            keyring: context.keyring.clone(),
            files_channel_id: context.layout.files_channel_id,
            sync_channel_id: context.layout.sync_channel_id,
            created_at: row.created_at,
            name: row.name,
            color: row.color,
            owner,
        };
        let aad = invite_grant_aad(&invite.space_id, &invite.id);
        let sealed = self
            .deps
            .crypto
            .seal_for_member(&member.box_pub, &content.to_bytes(), &aad)?;
        let mut document = SpaceGrantDocument::unsigned_document(
            &invite.space_id,
            &invite.id,
            member.user_id,
            context.keyring.current_epoch,
            &sealed,
        );
        let signature = self.deps.crypto.sign(&keys, &document_signing_message(&document))?;
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        self.deps
            .transport
            .post_sync_document(
                &context.layout,
                SyncMessageKind::Invite,
                &canonical_json(&Value::Object(document)),
            )
            .await?;
        tracing::info!("Gave a new member the keys of a shared space");
        Ok(true)
    }

    async fn finish_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &mut InviteRow,
        state: InviteState,
    ) -> Result<(), DomainError> {
        self.mark_finished(invite, state).await?;
        // The secret goes last: while it is there, the next pass comes back here.
        self.forget_progress(parts, &invite.id).await?;
        self.close_invite(context, invite).await
    }

    async fn mark_finished(&self, invite: &mut InviteRow, state: InviteState) -> Result<(), DomainError> {
        invite.state = state;
        invite.completed_at = (state == InviteState::Completed).then(|| self.deps.clock.now());
        self.deps.invites.save_invite(invite).await
    }

    /// Everything a finished invitation leaves open in Telegram, then its secret (the mark that this was not done).
    async fn close_invite(&self, context: &SpaceContext, invite: &InviteRow) -> Result<(), DomainError> {
        if let Some(secret) = self.invite_secret(&invite.id).await? {
            for (channel_id, link) in channels_and_links(context, &secret) {
                for requester in self.deps.telegram.list_join_requests(channel_id, link).await? {
                    self.deps
                        .telegram
                        .decide_join_request(channel_id, requester.user_id, false)
                        .await?;
                }
                self.deps.telegram.revoke_join_link(channel_id, link).await?;
            }
        }
        for mut request in self.deps.invites.requests(&invite.id).await? {
            if request.state == RequestState::Pending {
                request.state = RequestState::Dismissed;
                self.deps.invites.save_request(&request).await?;
            }
        }
        // Approved, but never proved to hold the link: out of the channels.
        let approved = invite
            .approved_user_id
            .filter(|_| invite.state != InviteState::Completed);
        if let Some(user_id) = approved {
            let registry = self.deps.registry.registry(&invite.space_id).await?;
            // A member's row, active or not, is the removal's business.
            if registry.member(user_id).is_none() {
                for channel_id in channels(context) {
                    let participants = self.deps.telegram.participants(channel_id).await?;
                    if participants.iter().any(|participant| participant.user_id == user_id) {
                        self.deps.telegram.remove_member(channel_id, user_id).await?;
                    }
                }
            }
        }
        self.deps
            .membership
            .publish_invite(&invite.id, &invite_fields(invite))
            .await
    }

    // Reading

    /// Why nobody may be invited or admitted now: this device lacks a key of the space, or knows it missed one.
    async fn admission_block(&self, space_id: &str, parts: &SpaceParts) -> Result<Option<DomainError>, DomainError> {
        if let Some(missing) = self.position(parts).await?.1 {
            return Ok(Some(space_keys_missing(space_id, missing.epoch)));
        }
        Ok(epoch_gap(parts.state.as_ref())
            .await?
            .then(|| sync_pending("keys_missing")))
    }

    async fn require_admissions(&self, space_id: &str, parts: &SpaceParts) -> Result<(), DomainError> {
        if self.steps.get(space_id).await?.delete.is_some() {
            return Err(DomainError::space_not_ready(space_id));
        }
        match self.admission_block(space_id, parts).await? {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn invite_of(&self, space_id: &str, invite_id: &str) -> Result<InviteRow, DomainError> {
        self.deps
            .invites
            .invite(invite_id)
            .await?
            .filter(|invite| invite.space_id == space_id)
            .ok_or_else(|| invite_error(SPACE_REQUEST_NOT_FOUND))
    }

    async fn find_request(&self, invite_id: &str, user_id: i64) -> Result<Option<InviteRequestRow>, DomainError> {
        let requests = self.deps.invites.requests(invite_id).await?;
        Ok(requests.into_iter().find(|request| request.user_id == user_id))
    }

    async fn request_of(&self, invite_id: &str, user_id: i64) -> Result<InviteRequestRow, DomainError> {
        self.find_request(invite_id, user_id)
            .await?
            .filter(|request| request.state != RequestState::Dismissed)
            .ok_or_else(|| invite_error(SPACE_REQUEST_NOT_FOUND))
    }

    async fn invite_secret(&self, invite_id: &str) -> Result<Option<InviteSecret>, DomainError> {
        match self.deps.key_store.get(&invite_store_name(invite_id)).await? {
            Some(bytes) => Ok(Some(InviteSecret::from_bytes(&bytes)?)),
            None => Ok(None),
        }
    }

    async fn invite_view(&self, context: &SpaceContext, invite: InviteRow) -> Result<InviteView, DomainError> {
        let requests = self.deps.invites.requests(&invite.id).await?;
        let usable = invite.state == InviteState::Open && invite.expires_at > self.deps.clock.now();
        let link = if usable {
            self.invite_link(context, &invite).await?
        } else {
            None
        };
        let site = self.deps.site_url.trim();
        Ok(InviteView {
            invite,
            requests,
            deep_link: link.as_ref().map(InviteLink::deep_link),
            web_link: link
                .as_ref()
                .filter(|_| !site.is_empty())
                .map(|link| link.site_link(site)),
        })
    }

    async fn invite_link(&self, context: &SpaceContext, invite: &InviteRow) -> Result<Option<InviteLink>, DomainError> {
        let Some(secret) = self.invite_secret(&invite.id).await? else {
            return Ok(None);
        };
        let hashes = telegram_invite_hash(&secret.sync_link).zip(telegram_invite_hash(&secret.files_link));
        let Some((sync_hash, files_hash)) = hashes else {
            return Err(DomainError::integrity("space_invite_secret"));
        };
        let row = self.row(&invite.space_id).await?;
        let keys = member_keys(context)?;
        Ok(Some(InviteLink {
            invite_id: invite.id.clone(),
            space_id: invite.space_id.clone(),
            secret: secret.secret,
            sync_hash,
            files_hash,
            owner_user_id: context.account.user_id,
            owner_key_version: keys.key_version,
            owner_sign_pub: self.deps.crypto.sign_public_key(&keys)?,
            owner_name: context.account.display_name.chars().take(255).collect(),
            name: row.name.unwrap_or_default(),
            color: row.color,
            expires_at: invite.expires_at,
        }))
    }

    async fn progress(&self, parts: &SpaceParts, invite_id: &str) -> Result<InviteProgress, DomainError> {
        // Unreadable means looking at everything again.
        Ok(parts
            .state
            .get_value(&progress_key(invite_id))
            .await?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    async fn save_progress(
        &self,
        parts: &SpaceParts,
        invite_id: &str,
        progress: &InviteProgress,
    ) -> Result<(), DomainError> {
        let text = serde_json::to_string(progress).map_err(|_| DomainError::integrity("space_invite_progress"))?;
        parts.state.set_value(&progress_key(invite_id), &text).await
    }

    async fn forget_progress(&self, parts: &SpaceParts, invite_id: &str) -> Result<(), DomainError> {
        parts.state.delete_value(&progress_key(invite_id)).await
    }

    /// The unedited invitation documents among the messages after `after`. Damaged, oversized and deleted ones are
    /// passed over; any other failure ends the scan before its page counts as read.
    pub(super) async fn invite_documents(&self, layout: &VaultLayout, after: i64) -> Result<DocumentPage, DomainError> {
        let messages = self.deps.transport.list_sync_messages(layout, after, SCAN_PAGE).await?;
        let mut page = DocumentPage {
            documents: Vec::new(),
            through: after,
            more: messages.len() as i64 >= SCAN_PAGE,
        };
        for message in messages {
            page.through = page.through.max(message.message_id);
            if message.kind != SyncMessageKind::Invite
                || message.edited
                || message.size_bytes > MAX_INVITE_DOCUMENT_BYTES
            {
                continue;
            }
            let document = self
                .deps
                .transport
                .download_sync_document(layout, message.message_id, Some(MAX_INVITE_DOCUMENT_BYTES))
                .await;
            match document {
                Ok(bytes) => page.documents.push((message.message_id, bytes)),
                Err(error)
                    if matches!(
                        error.code.as_str(),
                        SYNC_MESSAGE_MISSING | INTEGRITY_FAILED | VALIDATION_FAILED
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(page)
    }
}

enum HelloScan {
    Found(Box<SpaceHello>),
    /// Not among everything posted so far.
    None,
    /// The pass ended before the channel did.
    More,
}

/// Sync first: a person who can post there can introduce themselves.
fn channels(context: &SpaceContext) -> [i64; 2] {
    [context.layout.sync_channel_id, context.layout.files_channel_id]
}

fn channels_and_links<'a>(context: &SpaceContext, secret: &'a InviteSecret) -> [(i64, &'a str); 2] {
    [
        (context.layout.sync_channel_id, secret.sync_link.as_str()),
        (context.layout.files_channel_id, secret.files_link.as_str()),
    ]
}

/// The signed `space-hello` of `member` for the invitation `link` (used by the invitee's side).
pub(super) fn hello_document(
    crypto: &dyn SpaceCryptoPort,
    link: &InviteLink,
    member: &MemberKeys,
    user_id: i64,
    name: &str,
    username: Option<&str>,
) -> Result<Vec<u8>, DomainError> {
    let name: String = name.chars().take(255).collect();
    let mut document = SpaceHello::untagged_document(
        &link.space_id,
        &link.invite_id,
        user_id,
        &name,
        username,
        member.key_version,
        &crypto.sign_public_key(member)?,
        &crypto.box_public_key(member)?,
    );
    let tag = crypto.invite_tag(&link.secret, &link.invite_id, &SpaceHello::tag_message(&document))?;
    document.insert(TAG_FIELD.into(), Value::from(b64url_encode(&tag)));
    let signature = crypto.sign(member, &document_signing_message(&document))?;
    document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
    Ok(canonical_json(&Value::Object(document)))
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::{FakeSpaceCrypto, OWNER_ID, SPACE_ID, member_keys};
    use super::*;
    use crate::sync::test_support::start;
    use chrono::Utc;

    const CARLOS: i64 = 7;

    fn invite_row(state: InviteState, approved_user_id: Option<i64>, at: DateTime<Utc>) -> InviteRow {
        InviteRow {
            id: "inv_a".into(),
            space_id: SPACE_ID.into(),
            created_at: at,
            expires_at: at + Duration::days(INVITE_LIFETIME_DAYS),
            state,
            approved_user_id,
            completed_at: None,
        }
    }

    fn link() -> InviteLink {
        InviteLink {
            invite_id: "inv_a".into(),
            space_id: SPACE_ID.into(),
            secret: vec![5; 32],
            sync_hash: "SyncHash".into(),
            files_hash: "FilesHash".into(),
            owner_user_id: OWNER_ID,
            owner_key_version: 1,
            owner_sign_pub: vec![1; 32],
            owner_name: "Ana".into(),
            name: "Familia".into(),
            color: None,
            expires_at: start(),
        }
    }

    fn hello(link: &InviteLink, user_id: i64) -> SpaceHello {
        let bytes = hello_document(&FakeSpaceCrypto, link, &member_keys(1, 0x20), user_id, "Carlos", None).unwrap();
        SpaceHello::parse(&bytes).unwrap()
    }

    #[test]
    fn a_hello_needs_the_link_secret_the_approved_account_and_its_own_signature() {
        let invite = invite_row(InviteState::Approved, Some(CARLOS), start());
        let authentic = |hello: &SpaceHello| authentic_hello(&FakeSpaceCrypto, hello, &invite, &[5; 32]).unwrap();
        assert!(authentic(&hello(&link(), CARLOS)));
        assert!(!authentic(&hello(&link(), CARLOS + 1)));

        // Someone who was admitted but never had the link.
        let guess = InviteLink {
            secret: vec![6; 32],
            ..link()
        };
        assert!(!authentic(&hello(&guess, CARLOS)));

        // Keys swapped on the way: neither the tag nor the signature covers them.
        let mut swapped = hello(&link(), CARLOS);
        let other = FakeSpaceCrypto.box_public_key(&member_keys(1, 0x60)).unwrap();
        swapped
            .document
            .insert("box_pub".into(), Value::from(b64url_encode(&other)));
        assert!(!authentic(&swapped));

        let elsewhere = InviteLink {
            invite_id: "inv_b".into(),
            ..link()
        };
        assert!(!authentic(&hello(&elsewhere, CARLOS)));
    }

    #[test]
    fn a_view_never_prints_its_links() {
        let view = InviteView {
            invite: invite_row(InviteState::Open, None, start()),
            requests: Vec::new(),
            deep_link: Some(link().deep_link()),
            web_link: None,
        };
        assert!(!format!("{view:?}").contains("bento://"));
    }

    #[test]
    fn finished_invitations_say_why() {
        let code = |state| state_error(state).map(|error| error.code);
        assert_eq!(code(InviteState::Completed).as_deref(), Some(SPACE_INVITE_USED));
        assert_eq!(code(InviteState::Revoked).as_deref(), Some(SPACE_INVITE_REVOKED));
        assert_eq!(code(InviteState::Expired).as_deref(), Some(SPACE_INVITE_EXPIRED));
        assert_eq!(code(InviteState::Open), None);
        assert!(same_bytes(b"ab", b"ab") && !same_bytes(b"ab", b"ac") && !same_bytes(b"ab", b"abc"));
    }
}
