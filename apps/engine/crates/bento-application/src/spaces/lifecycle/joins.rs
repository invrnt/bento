//! The invitee's side of invitations (architecture `shared-spaces.md` § Invitations): ask to join, introduce this
//! person's new keys, take the grant and mount the space.
//!
//! The link and the member keys of a join are in the key store (`space.join.<id>`) from before its row exists until
//! nothing needs them; the channels it joined and how far it read are in [`JoinProgress`].

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_domain::errors::{DomainError, INTEGRITY_FAILED};
use bento_domain::space_crypto::{invite_grant_aad, verify_document};
use bento_domain::space_invites::{
    GrantSecrets, InviteLink, JOIN_ID_PREFIX, JoinBlock, JoinPreview, JoinRow, JoinSecret, JoinState,
    SPACE_ACCESS_LOST, SPACE_ALREADY_MEMBER, SPACE_FORMER_MEMBER, SPACE_GRANT_INVALID, SPACE_INVITE_EXPIRED,
    SPACE_INVITE_INVALID, SPACE_INVITE_REVOKED, SPACE_INVITE_STALE, SPACE_LIMIT_REACHED, SpaceGrantDocument,
    grant_invalid, invite_error,
};
use bento_domain::space_membership::{MemberKeys, join_store_name};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SPACE_NOT_FOUND, SpaceGrant, SpaceRole};
use bento_domain::sync::{SyncEntity, SyncMessageKind};
use bento_domain::sync_state::{BOOTSTRAP, CURSOR, SPACE_ENTITY_PREFIX};
use bento_domain::vault::VaultLayout;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{ChannelRole, JoinRequestResult, SpaceContext};

use super::ended::AccessFailures;
use super::invites::{SCAN_PAGES, hello_document};
use super::{ReconcileReport, SharedSpaces, is_mounted};
use crate::spaces::keys::safety_emojis;

/// How long a finished join stays listed.
const FINISHED_JOIN_HOURS: i64 = 24;
/// Personal sync state: prefix of each unfinished join's [`JoinProgress`].
const JOIN_PROGRESS_PREFIX: &str = "space.join.";
/// How often a join that waits for its grant asks whether the organizer closed the invitation.
const LINK_CHECK_MINUTES: i64 = 10;
/// How long after the invitation expired a join still waits for a grant: the organizer may be away.
const GRANT_WAIT_DAYS: i64 = 30;

/// How far a join got (personal sync state). Nothing here is secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct JoinProgress {
    /// This account was in the space's channel before it asked. Written before the request is sent: afterwards, being
    /// in may also mean that the organizer has just let it in.
    readmission: bool,
    sync_channel_id: Option<i64>,
    files_channel_id: Option<i64>,
    /// A hello was about to be posted. If its reply was lost, the grant may come before the hello posted next.
    posting: bool,
    /// Every message up to this one was looked at for the grant.
    after: i64,
    /// A grant of this invitation that this device cannot open: another of this person's devices joined with it.
    foreign_grant: bool,
    /// The personal `space_membership` was published and the channels tidied.
    published: bool,
    /// Why the first grant signed by the organizer could not be used (an error code). A good one further on wins.
    refused: Option<String>,
    /// Telegram refusing both channels, since the last time it did not.
    refusals: Option<AccessFailures>,
    links_checked_at: Option<DateTime<Utc>>,
    /// The join is over for this person, but its hello may still be granted: its keys stay until that is settled.
    watching: bool,
    /// The hello was deleted because this person has the space by another way.
    withdrawn: bool,
    /// Its grant came after all and was installed.
    granted: bool,
}

/// What a look for the grant ended in.
enum GrantScan {
    Valid(Box<GrantSecrets>),
    /// Nothing usable up to the end of the channel.
    AtEnd,
    /// The pass ended before the channel did.
    More,
}

/// What a grant turned out to be.
#[derive(Debug)]
enum GrantCheck {
    Valid(Box<GrantSecrets>),
    /// Not for this join, or not from the organizer.
    Ignored,
    /// Sealed to other keys.
    Foreign,
    /// The organizer's keys are no longer the link's.
    Stale,
    Invalid(DomainError),
}

fn progress_key(join_id: &str) -> String {
    format!("{JOIN_PROGRESS_PREFIX}{join_id}")
}

fn is_revoked(error: &DomainError) -> bool {
    error.code == SPACE_INVITE_REVOKED
}

/// Check one `space-grant` against the link and the channels this device joined.
fn check_grant(
    crypto: &dyn SpaceCryptoPort,
    grant: &SpaceGrantDocument,
    secret: &JoinSecret,
    user_id: i64,
    channels: (i64, i64),
) -> GrantCheck {
    let link = &secret.link;
    if grant.space_id != link.space_id || grant.invite_id != link.invite_id || grant.user_id != user_id {
        return GrantCheck::Ignored;
    }
    // Before anything it says: every member can post here and knows everything a grant is made of but the signature.
    if !verify_document(crypto.verifier(), &link.owner_sign_pub, &grant.document) {
        return GrantCheck::Ignored;
    }
    let aad = invite_grant_aad(&link.space_id, &link.invite_id);
    let Ok(bytes) = crypto.open_for_member(&secret.member, &grant.sealed, &aad) else {
        return GrantCheck::Foreign;
    };
    let content = match GrantSecrets::from_bytes(&bytes) {
        Ok(content) => content,
        Err(error) => return GrantCheck::Invalid(error),
    };
    let owner = &content.owner;
    let from_link =
        owner.user_id == link.owner_user_id && owner.keys.get(&link.owner_key_version) == Some(&link.owner_sign_pub);
    if from_link && owner.key_version > link.owner_key_version {
        // Nothing in the link vouches for the organizer's new key.
        return GrantCheck::Stale;
    }
    let reason = if !from_link || owner.key_version != link.owner_key_version {
        Some("owner")
    } else if content.keyring.vault_id != link.space_id || content.keyring.current_epoch != grant.epoch {
        Some("keyring")
    } else if (content.files_channel_id, content.sync_channel_id) != channels {
        Some("layout")
    } else {
        None
    };
    match reason {
        Some(reason) => GrantCheck::Invalid(grant_invalid(reason)),
        None => GrantCheck::Valid(Box::new(content)),
    }
}

impl SharedSpaces {
    // What the invitee asks for

    /// What a link offers and whether it can be joined from here. Reads the link only; asks nobody.
    pub async fn preview_join(&self, link: &str) -> Result<JoinPreview, DomainError> {
        let link = InviteLink::parse(link)?;
        let personal = self.ready_personal().await?;
        let mounted = self.mounted(&link.space_id).await?;
        let reason = if link.is_expired(self.deps.clock.now()) {
            Some(JoinBlock::Expired)
        } else if let Some(personal) = &personal {
            if personal.account.user_id == link.owner_user_id {
                Some(JoinBlock::OwnSpace)
            } else if mounted {
                None
            } else if self.was_member(&link.space_id).await? {
                Some(JoinBlock::FormerMember)
            } else if self.unfinished_join(&link.space_id).await?.is_none() && self.free_slots().await? <= 0 {
                Some(JoinBlock::Limit)
            } else {
                None
            }
        } else {
            Some(JoinBlock::VaultNotReady)
        };
        Ok(JoinPreview {
            space_id: link.space_id,
            name: link.name,
            color: link.color,
            owner_user_id: link.owner_user_id,
            owner_name: link.owner_name,
            expires_at: link.expires_at,
            already_member: mounted,
            can_join: reason.is_none() && !mounted,
            reason,
        })
    }

    /// Ask to join with `link`. Asking again with the same link carries on with the same join.
    pub async fn join(&self, link: &str) -> Result<JoinRow, DomainError> {
        let link = InviteLink::parse(link)?;
        let _guard = self.locks.space(&link.space_id).await;
        let now = self.deps.clock.now();
        if link.is_expired(now) {
            return Err(invite_error(SPACE_INVITE_EXPIRED));
        }
        let personal = self.personal().await?;
        if personal.account.user_id == link.owner_user_id || self.mounted(&link.space_id).await? {
            return Err(invite_error(SPACE_ALREADY_MEMBER));
        }
        if self.was_member(&link.space_id).await? {
            return Err(invite_error(SPACE_FORMER_MEMBER));
        }
        let mut replaced = Vec::new();
        let mut outlived = Vec::new();
        for mut join in self.deps.invites.joins().await? {
            if join.space_id != link.space_id {
                continue;
            }
            let resumable = join.invite_id == link.invite_id && join.state == JoinState::Cancelled;
            if resumable && self.join_secret(&join.id).await?.is_some() {
                let _ledger = self.locks.ledger.lock().await;
                self.require_slot().await?;
                self.set_join(&mut join, JoinState::WaitingApproval, None).await?;
            }
            let progress = self.join_progress(&join.id).await?;
            if !join.state.is_finished() {
                // With another link of the same space, a join gives in while this device has not introduced itself, or
                // once its invitation's time is up.
                let introduced = progress.posting || join.state != JoinState::WaitingApproval;
                if join.invite_id == link.invite_id || (introduced && join.expires_at > now) {
                    return self.try_join(&personal, join).await;
                }
                if introduced {
                    outlived.push((join, progress));
                    continue;
                }
            } else if progress.watching {
                continue;
            }
            replaced.push(join.id);
        }
        if self.unfinished_join(&link.space_id).await?.is_none() {
            self.require_slot().await?;
        }

        let mut progress = JoinProgress::default();
        for hash in [&link.sync_hash, &link.files_hash] {
            let info = self.deps.telegram.check_join_link(hash).await?;
            // The keys are exchanged in the sync channel.
            progress.readmission |= info.already_member && *hash == link.sync_hash;
            if !info.broadcast || !info.request_needed {
                return Err(DomainError::simple(
                    SPACE_INVITE_INVALID,
                    "This invitation link is not valid",
                ));
            }
        }
        let join = JoinRow {
            id: format!("{JOIN_ID_PREFIX}{}", uuid::Uuid::new_v4().simple()),
            space_id: link.space_id.clone(),
            invite_id: link.invite_id.clone(),
            name: link.name.clone(),
            color: link.color.clone(),
            owner_name: Some(link.owner_name.clone()),
            owner_user_id: Some(link.owner_user_id),
            state: JoinState::WaitingApproval,
            error_code: None,
            created_at: now,
            expires_at: link.expires_at,
            updated_at: now,
        };
        let secret = JoinSecret {
            member: self.deps.crypto.generate_member_keys(1),
            link,
            requested: false,
            hellos: Vec::new(),
        };
        // The row first, as a join given up: the secret a crash leaves behind is then found, and dropped or resumed.
        let given_up = JoinRow {
            state: JoinState::Cancelled,
            ..join.clone()
        };
        let ledger = self.locks.ledger.lock().await;
        // Something else may have taken the last place while Telegram answered.
        if self.unfinished_join(&join.space_id).await?.is_none() {
            self.require_slot().await?;
        }
        self.deps.invites.save_join(&given_up).await?;
        self.save_join_secret(&join.id, &secret).await?;
        self.save_join_progress(&join.id, &progress).await?;
        self.deps.invites.save_join(&join).await?;
        drop(ledger);
        for join_id in replaced {
            self.forget_join(&join_id).await?;
            self.deps.invites.delete_join(&join_id).await?;
        }
        // The organizer may still answer their hello: the keys stay.
        for (mut old, mut progress) in outlived {
            progress.watching = true;
            self.save_join_progress(&old.id, &progress).await?;
            self.set_join(&mut old, JoinState::Expired, Some(SPACE_INVITE_EXPIRED))
                .await?;
        }
        self.try_join(&personal, join).await
    }

    /// The joins under way and those that finished in the last day, newest first.
    pub async fn joins(&self) -> Result<Vec<JoinRow>, DomainError> {
        let since = self.deps.clock.now() - Duration::hours(FINISHED_JOIN_HOURS);
        let mut joins = self.deps.invites.joins().await?;
        joins.retain(|join| !join.state.is_finished() || join.updated_at >= since);
        Ok(joins)
    }

    pub async fn join_status(&self, join_id: &str) -> Result<JoinRow, DomainError> {
        self.deps
            .invites
            .join(join_id)
            .await?
            .ok_or_else(|| DomainError::simple(SPACE_NOT_FOUND, "Join not found"))
    }

    /// The emojis to compare with the organizer's screen before they approve: this join's own new keys against the
    /// organizer's in the link. Empty once the join needs its keys no more.
    pub async fn join_safety_emojis(&self, join_id: &str) -> Result<Vec<String>, DomainError> {
        self.join_status(join_id).await?;
        let Some(secret) = self.join_secret(join_id).await? else {
            return Ok(Vec::new());
        };
        let crypto = self.deps.crypto.as_ref();
        let mine = crypto.sign_public_key(&secret.member)?;
        safety_emojis(crypto, &secret.link.space_id, &mine, &secret.link.owner_sign_pub)
    }

    /// Whether this account was already in the space's channel when it asked: nobody lets it in again, and the grant
    /// waits for the organizer to compare the emojis. `false` once the join needs its keys no more.
    pub async fn join_readmission(&self, join_id: &str) -> Result<bool, DomainError> {
        Ok(self.join_progress(join_id).await?.readmission)
    }

    /// Give up a join. If the organizer still lets this account in, it leaves again by itself. Too late once this
    /// device introduces itself (`space_already_member`): from then on the organizer may have registered this person,
    /// and only leaving the space undoes that.
    pub async fn cancel_join(&self, join_id: &str) -> Result<JoinRow, DomainError> {
        // Its space never changes; what is decided on is read again.
        let space_id = self.join_status(join_id).await?.space_id;
        let _guard = self.locks.space(&space_id).await;
        let mut join = self.join_status(join_id).await?;
        if join.state.is_finished() {
            return Ok(join);
        }
        if join.state == JoinState::Bootstrapping
            || self.join_progress(&join.id).await?.posting
            || self.mounted(&join.space_id).await?
        {
            return Err(invite_error(SPACE_ALREADY_MEMBER));
        }
        self.set_join(&mut join, JoinState::Cancelled, None).await?;
        if let Err(error) = self.watch_cancelled(&join).await {
            tracing::warn!("Could not leave the channels of a cancelled join yet ({})", error.code);
        }
        Ok(join)
    }

    /// The spaces of the joins under way: each takes one of this device's places for shared spaces.
    pub(super) async fn joining(&self) -> Result<Vec<String>, DomainError> {
        let mut joins = self.deps.invites.joins().await?;
        joins.retain(|join| !join.state.is_finished());
        Ok(joins.into_iter().map(|join| join.space_id).collect())
    }

    // The reconciler's part

    /// Carry on with every join of `space_id`. One join's failure does not stop the others.
    pub(super) async fn step_joins(&self, space_id: &str, report: &mut ReconcileReport) -> Result<(), DomainError> {
        let mut joins = self.deps.invites.joins().await?;
        joins.retain(|join| join.space_id == space_id);
        if joins.is_empty() {
            return Ok(());
        }
        let Some(personal) = self.deps.sessions.current(PERSONAL_SPACE_ID).await? else {
            return Ok(());
        };
        for mut join in joins {
            let result = if join.state.is_finished() {
                self.tidy_finished(&personal, &mut join).await
            } else {
                self.step_join(&personal, &mut join).await
            };
            match result {
                // Waiting for the organizer's answer can take days: that alone is no hurry.
                Ok(()) => report.pending |= matches!(join.state, JoinState::Joining | JoinState::Bootstrapping),
                Err(error) => {
                    tracing::warn!("A join could not move on ({})", error.code);
                    report.failed(&join.id, &error);
                }
            }
        }
        Ok(())
    }

    /// One pass now; what fails for lack of an answer is left to the reconciler.
    async fn try_join(&self, personal: &SpaceContext, mut join: JoinRow) -> Result<JoinRow, DomainError> {
        if let Err(error) = self.step_join(personal, &mut join).await {
            tracing::warn!("A join could not move on yet ({})", error.code);
        }
        self.join_status(&join.id).await
    }

    async fn step_join(&self, personal: &SpaceContext, join: &mut JoinRow) -> Result<(), DomainError> {
        // Also when another device of this person finished it and personal sync brought the space.
        if join.state != JoinState::Bootstrapping && self.mounted(&join.space_id).await? {
            self.set_join(join, JoinState::Bootstrapping, None).await?;
        }
        if join.state == JoinState::Bootstrapping {
            // First: with the other device's older keys the first download may never end.
            let waiting = self.watch_hello(personal, join).await?;
            return self.finish_join(join, waiting).await;
        }
        if self.was_member(&join.space_id).await? {
            return self.fail_join(join, JoinState::Failed, SPACE_FORMER_MEMBER).await;
        }
        let Some(mut secret) = self.join_secret(&join.id).await? else {
            return self.fail_join(join, JoinState::Failed, SPACE_INVITE_INVALID).await;
        };
        let mut progress = self.join_progress(&join.id).await?;
        if !self.enter_channels(join, &mut secret, &mut progress).await? {
            return Ok(());
        }
        let (Some(sync), Some(files)) = (progress.sync_channel_id, progress.files_channel_id) else {
            return Ok(());
        };

        let roles = [
            self.deps.telegram.my_role(sync).await?,
            self.deps.telegram.my_role(files).await?,
        ];
        if roles.iter().all(|role| *role == ChannelRole::None) {
            let refusals = AccessFailures::again(progress.refusals.take(), self.deps.clock.now());
            let out = refusals.is_removal();
            progress.refusals = Some(refusals);
            self.save_join_progress(&join.id, &progress).await?;
            if !out {
                return Ok(());
            }
            // Let in, and out again: the organizer closed the invitation.
            let (state, code) = if join.expires_at <= self.deps.clock.now() {
                (JoinState::Expired, SPACE_INVITE_EXPIRED)
            } else {
                (JoinState::Rejected, SPACE_INVITE_REVOKED)
            };
            return self.fail_join(join, state, code).await;
        }
        if progress.refusals.take().is_some() {
            self.save_join_progress(&join.id, &progress).await?;
        }
        if !roles
            .iter()
            .all(|role| matches!(role, ChannelRole::Admin | ChannelRole::Creator))
        {
            return Ok(());
        }

        let layout = VaultLayout {
            vault_id: join.space_id.clone(),
            files_channel_id: files,
            sync_channel_id: sync,
            inbox_channel_id: 0,
        };
        if secret.hellos.is_empty() {
            self.say_hello(personal, join, &mut secret, &mut progress, &layout)
                .await?;
        }
        if join.state != JoinState::Joining {
            self.set_join(join, JoinState::Joining, None).await?;
        }
        match self.find_grant(personal, join, &secret, &mut progress, &layout).await? {
            GrantScan::Valid(content) => return self.mount_join(personal, join, &secret, *content).await,
            GrantScan::More => return Ok(()),
            GrantScan::AtEnd => {}
        }
        if let Some(code) = progress.refused.take() {
            return self.fail_join(join, JoinState::Failed, &code).await;
        }
        let now = self.deps.clock.now();
        // The other device's membership arrives with personal sync, long before the invitation's time is up.
        if progress.foreign_grant && join.expires_at <= now {
            return self.fail_join(join, JoinState::Failed, SPACE_GRANT_INVALID).await;
        }
        if join.expires_at + Duration::days(GRANT_WAIT_DAYS) <= now {
            return self.fail_join(join, JoinState::Expired, SPACE_INVITE_EXPIRED).await;
        }
        let recently = |at: DateTime<Utc>| now - at < Duration::minutes(LINK_CHECK_MINUTES);
        if progress.links_checked_at.is_some_and(recently) {
            return Ok(());
        }
        progress.links_checked_at = Some(now);
        self.save_join_progress(&join.id, &progress).await?;
        if !self.links_revoked(&secret).await? {
            return Ok(());
        }
        // Only the organizer can close the invitation, and they give the keys before they do: what is in the channel now
        // is all there will be. This happens when they changed their keys before the grant. This person is still let in,
        // and a new invitation is enough.
        match self.find_grant(personal, join, &secret, &mut progress, &layout).await? {
            GrantScan::Valid(content) => self.mount_join(personal, join, &secret, *content).await,
            GrantScan::More => {
                progress.links_checked_at = None;
                self.save_join_progress(&join.id, &progress).await
            }
            GrantScan::AtEnd => self.fail_join(join, JoinState::Failed, SPACE_INVITE_STALE).await,
        }
    }

    /// Whether both links of the invitation are closed (before its time is up: an expired link looks the same).
    async fn links_revoked(&self, secret: &JoinSecret) -> Result<bool, DomainError> {
        if secret.link.is_expired(self.deps.clock.now()) {
            return Ok(false);
        }
        for hash in [&secret.link.sync_hash, &secret.link.files_hash] {
            match self.deps.telegram.check_join_link(hash).await {
                Ok(_) => return Ok(false),
                Err(error) if is_revoked(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    /// Ask for both channels, then learn which they are once the organizer let this account in. `false` while that
    /// has not happened (or the join ended).
    async fn enter_channels(
        &self,
        join: &mut JoinRow,
        secret: &mut JoinSecret,
        progress: &mut JoinProgress,
    ) -> Result<bool, DomainError> {
        if progress.sync_channel_id.is_some() && progress.files_channel_id.is_some() {
            return Ok(true);
        }
        let expired = join.expires_at <= self.deps.clock.now();
        if !secret.requested {
            if expired {
                self.fail_join(join, JoinState::Expired, SPACE_INVITE_EXPIRED).await?;
                return Ok(false);
            }
            for hash in [&secret.link.sync_hash, &secret.link.files_hash] {
                match self.deps.telegram.request_join(hash).await {
                    Ok(JoinRequestResult::Requested | JoinRequestResult::AlreadyMember) => {}
                    Err(error) if is_revoked(&error) => {
                        self.fail_join(join, JoinState::Rejected, SPACE_INVITE_REVOKED).await?;
                        return Ok(false);
                    }
                    Err(error) => return Err(error),
                }
            }
            secret.requested = true;
            self.save_join_secret(&join.id, secret).await?;
        }
        let mut found: [Option<i64>; 2] = [None, None];
        for (slot, hash) in found.iter_mut().zip([&secret.link.sync_hash, &secret.link.files_hash]) {
            match self.deps.telegram.check_join_link(hash).await {
                Ok(info) => *slot = info.channel_id.filter(|_| info.already_member),
                Err(error) if is_revoked(&error) => {
                    let (state, code) = if expired {
                        (JoinState::Expired, SPACE_INVITE_EXPIRED)
                    } else {
                        (JoinState::Rejected, SPACE_INVITE_REVOKED)
                    };
                    self.fail_join(join, state, code).await?;
                    return Ok(false);
                }
                Err(error) => return Err(error),
            }
        }
        let [Some(sync), Some(files)] = found else {
            if expired {
                self.fail_join(join, JoinState::Expired, SPACE_INVITE_EXPIRED).await?;
            }
            return Ok(false);
        };
        progress.sync_channel_id = Some(sync);
        progress.files_channel_id = Some(files);
        // The links are revoked once the organizer grants: from here on only this says where the space is.
        self.save_join_progress(&join.id, progress).await?;
        Ok(true)
    }

    async fn say_hello(
        &self,
        personal: &SpaceContext,
        join: &JoinRow,
        secret: &mut JoinSecret,
        progress: &mut JoinProgress,
        layout: &VaultLayout,
    ) -> Result<(), DomainError> {
        let hello = hello_document(
            self.deps.crypto.as_ref(),
            &secret.link,
            &secret.member,
            personal.account.user_id,
            &personal.account.display_name,
            personal.account.username.as_deref(),
        )?;
        let first = !progress.posting;
        if first {
            progress.posting = true;
            self.save_join_progress(&join.id, progress).await?;
        }
        let posted = self
            .deps
            .transport
            .post_sync_document(layout, SyncMessageKind::Invite, &hello)
            .await?;
        if first {
            // Nobody can have answered before it. After a lost reply the grant may precede this one: from the start.
            progress.after = posted.message_id;
            self.save_join_progress(&join.id, progress).await?;
        }
        secret.hellos.push(posted.message_id);
        self.save_join_secret(&join.id, secret).await
    }

    /// The grant for this join among the messages not read yet.
    async fn find_grant(
        &self,
        personal: &SpaceContext,
        join: &JoinRow,
        secret: &JoinSecret,
        progress: &mut JoinProgress,
        layout: &VaultLayout,
    ) -> Result<GrantScan, DomainError> {
        let channels = (layout.files_channel_id, layout.sync_channel_id);
        for _ in 0..SCAN_PAGES {
            let page = self.invite_documents(layout, progress.after).await?;
            let before = progress.clone();
            for (_, bytes) in &page.documents {
                let Some(grant) = SpaceGrantDocument::parse(bytes) else {
                    continue;
                };
                let user_id = personal.account.user_id;
                match check_grant(self.deps.crypto.as_ref(), &grant, secret, user_id, channels) {
                    GrantCheck::Ignored => {}
                    GrantCheck::Foreign => progress.foreign_grant = true,
                    // Not read past until the space is mounted: a crash in between finds it again.
                    GrantCheck::Valid(content) => return Ok(GrantScan::Valid(content)),
                    GrantCheck::Stale => {
                        progress.refused.get_or_insert_with(|| SPACE_INVITE_STALE.to_string());
                    }
                    GrantCheck::Invalid(error) => {
                        let reason = error.details.get("reason").and_then(Value::as_str).unwrap_or("content");
                        tracing::warn!("A grant of a shared space is not valid ({reason})");
                        progress.refused.get_or_insert_with(|| SPACE_GRANT_INVALID.to_string());
                    }
                }
            }
            progress.after = progress.after.max(page.through);
            if *progress != before {
                self.save_join_progress(&join.id, progress).await?;
            }
            if !page.more {
                return Ok(GrantScan::AtEnd);
            }
        }
        Ok(GrantScan::More)
    }

    async fn mount_join(
        &self,
        personal: &SpaceContext,
        join: &mut JoinRow,
        secret: &JoinSecret,
        content: GrantSecrets,
    ) -> Result<(), DomainError> {
        if !self.install_grant(personal, join, secret, content).await? {
            return self.fail_join(join, JoinState::Failed, SPACE_GRANT_INVALID).await;
        }
        self.set_join(join, JoinState::Bootstrapping, None).await?;
        tracing::info!("Joined a shared space");
        self.finish_join(join, false).await
    }

    /// Mount the space with what the organizer gave, or give it this join's newer keys. `false` when other keys of the
    /// space are here already and these contradict them.
    async fn install_grant(
        &self,
        personal: &SpaceContext,
        join: &JoinRow,
        secret: &JoinSecret,
        content: GrantSecrets,
    ) -> Result<bool, DomainError> {
        let mut progress = self.join_progress(&join.id).await?;
        progress.granted = true;
        // Anything published before had other keys.
        progress.published = false;
        self.save_join_progress(&join.id, &progress).await?;
        // The organizer registered these keys as this person's next ones when they were a member already.
        let member = MemberKeys {
            key_version: content.member_key_version.unwrap_or(secret.member.key_version),
            ..secret.member.clone()
        };
        let installed = self
            .deps
            .sessions
            .install(&SpaceGrant {
                space_id: join.space_id.clone(),
                files_channel_id: content.files_channel_id,
                sync_channel_id: content.sync_channel_id,
                keyring: content.keyring,
                user_id: personal.account.user_id,
                member,
                role: SpaceRole::Member,
                name: content.name.or_else(|| Some(join.name.clone())),
                color: content.color.or_else(|| join.color.clone()),
                created_at: content.created_at,
                joined_at: self.deps.clock.now(),
                owner: content.owner,
            })
            .await;
        match installed {
            Ok(_) => Ok(true),
            Err(error) if error.code == INTEGRITY_FAILED => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether the hello of `join` may still be granted although this person has the space by another way, or a newer
    /// link took the join's place. The organizer may have read it already: then they replace this person's keys with
    /// the ones it announced, which only this join has. When that grant comes, its keys are installed here.
    async fn watch_hello(&self, personal: &SpaceContext, join: &JoinRow) -> Result<bool, DomainError> {
        let secret = match self.join_secret(&join.id).await {
            Ok(Some(secret)) => secret,
            Ok(None) => return Ok(false),
            Err(error) if error.code == INTEGRITY_FAILED => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut progress = self.join_progress(&join.id).await?;
        let (true, Some(sync), Some(files)) = (progress.posting, progress.sync_channel_id, progress.files_channel_id)
        else {
            return Ok(false);
        };
        let now = self.deps.clock.now();
        if join.expires_at + Duration::days(GRANT_WAIT_DAYS) <= now || self.was_member(&join.space_id).await? {
            return Ok(false);
        }
        let context = self.deps.sessions.current(&join.space_id).await?;
        let held = context
            .as_ref()
            .and_then(|context| context.member.as_ref())
            .map(|member| member.keys());
        if held
            .as_ref()
            .is_some_and(|held| held.sign_priv == secret.member.sign_priv)
        {
            return Ok(false);
        }

        // The space's own sync says when there is something new to read; without it, now and then.
        let recently = |at: DateTime<Utc>| now - at < Duration::minutes(LINK_CHECK_MINUTES);
        let due = !progress.links_checked_at.is_some_and(recently);
        let news = held.is_some() && {
            // A loop that stopped may be waiting for the very keys the grant brings.
            let parts = self.parts(&join.space_id)?;
            let cursor = parts.state.get_value(CURSOR).await?;
            self.loop_error(&parts).await?.is_some()
                || cursor
                    .and_then(|text| text.parse::<i64>().ok())
                    .is_none_or(|cursor| cursor > progress.after)
        };
        if !due && !news {
            return Ok(true);
        }
        if due {
            progress.links_checked_at = Some(now);
            self.save_join_progress(&join.id, &progress).await?;
        }
        let layout = VaultLayout {
            vault_id: join.space_id.clone(),
            files_channel_id: files,
            sync_channel_id: sync,
            inbox_channel_id: 0,
        };
        if held.is_none() && self.deps.telegram.my_role(sync).await? == ChannelRole::None {
            return Ok(true);
        }
        if held.is_some() && !progress.withdrawn && !secret.hellos.is_empty() {
            // Nobody has to answer it any more, if they did not read it yet.
            match self.deps.transport.delete_sync_messages(&layout, &secret.hellos).await {
                Ok(()) => {
                    progress.withdrawn = true;
                    self.save_join_progress(&join.id, &progress).await?;
                }
                Err(error) => tracing::info!("Could not withdraw this person's hello yet ({})", error.code),
            }
        }

        let mut scan = self.find_grant(personal, join, &secret, &mut progress, &layout).await?;
        // A grant that cannot be used, or that another device of this person got, is the only one there will be.
        let answered = |progress: &JoinProgress| progress.foreign_grant || progress.refused.is_some();
        if due && matches!(scan, GrantScan::AtEnd) && !answered(&progress) && self.links_revoked(&secret).await? {
            // The organizer gives the keys before they close the invitation: what is there now is all there will be.
            scan = self.find_grant(personal, join, &secret, &mut progress, &layout).await?;
            if matches!(scan, GrantScan::AtEnd) {
                return Ok(false);
            }
        }
        match scan {
            GrantScan::Valid(content) => {
                let version = content.member_key_version.unwrap_or(secret.member.key_version);
                let newer = held.is_none_or(|held| version > held.key_version);
                if newer && !self.install_grant(personal, join, &secret, *content).await? {
                    tracing::warn!("A late grant of a shared space contradicts the keys this device has");
                }
                Ok(false)
            }
            GrantScan::More => {
                progress.links_checked_at = None;
                self.save_join_progress(&join.id, &progress).await?;
                Ok(true)
            }
            GrantScan::AtEnd => Ok(!answered(&progress)),
        }
    }

    /// The space is mounted: tell this person's other devices, tidy the channels, wait for the first download.
    /// `waiting`: this join's hello may still be granted, so its keys stay.
    async fn finish_join(&self, join: &mut JoinRow, waiting: bool) -> Result<(), DomainError> {
        let row = match self.deps.spaces.get(&join.space_id).await? {
            Some(row) if is_mounted(row.state) => row,
            _ => return self.fail_join(join, JoinState::Failed, SPACE_ACCESS_LOST).await,
        };
        let mut progress = self.join_progress(&join.id).await?;
        if !progress.published {
            self.deps.membership.publish_membership(&join.space_id).await?;
            for channel_id in [row.sync_channel_id, row.files_channel_id].into_iter().flatten() {
                self.deps.telegram.tidy_channel(channel_id).await?;
            }
            progress.published = true;
            self.save_join_progress(&join.id, &progress).await?;
        }
        let parts = self.parts(&join.space_id)?;
        if parts.state.get_value(CURSOR).await?.is_none() || parts.state.get_value(BOOTSTRAP).await?.is_some() {
            return Ok(());
        }
        if waiting {
            progress.watching = true;
            self.save_join_progress(&join.id, &progress).await?;
            return self.set_join(join, JoinState::Completed, None).await;
        }
        let hellos = match self.join_secret(&join.id).await {
            Ok(Some(_)) if progress.withdrawn => Vec::new(),
            Ok(Some(secret)) => secret.hellos,
            Ok(None) => Vec::new(),
            Err(error) if error.code == INTEGRITY_FAILED => Vec::new(),
            Err(error) => return Err(error),
        };
        if let (false, Some(files_channel_id), Some(sync_channel_id)) =
            (hellos.is_empty(), row.files_channel_id, row.sync_channel_id)
        {
            let layout = VaultLayout {
                vault_id: join.space_id.clone(),
                files_channel_id,
                sync_channel_id,
                inbox_channel_id: 0,
            };
            // Best effort: it says nothing the member registry does not.
            if let Err(error) = self.deps.transport.delete_sync_messages(&layout, &hellos).await {
                tracing::info!("Could not delete this person's hello ({})", error.code);
            }
        }
        self.set_join(join, JoinState::Completed, None).await?;
        self.forget_join(&join.id).await
    }

    /// A cancelled join keeps its link until the invitation ends, to leave if it is let in after all; one whose hello may
    /// still be granted keeps its keys ([`SharedSpaces::watch_hello`]); the others drop what a crash left behind. Old
    /// rows go.
    async fn tidy_finished(&self, personal: &SpaceContext, join: &mut JoinRow) -> Result<(), DomainError> {
        if join.state == JoinState::Cancelled {
            if self.watch_cancelled(join).await? {
                return Ok(());
            }
        } else if self.deps.key_store.get(&join_store_name(&join.id)).await?.is_some() {
            if self.join_progress(&join.id).await?.watching {
                if self.watch_hello(personal, join).await? {
                    return Ok(());
                }
                // Its grant came: this person's other devices need the keys too.
                let progress = self.join_progress(&join.id).await?;
                if progress.granted && !progress.published && self.mounted(&join.space_id).await? {
                    self.set_join(join, JoinState::Bootstrapping, None).await?;
                    return self.finish_join(join, false).await;
                }
            }
            self.forget_join(&join.id).await?;
        }
        if join.updated_at < self.deps.clock.now() - Duration::hours(FINISHED_JOIN_HOURS) {
            self.deps.invites.delete_join(&join.id).await?;
        }
        Ok(())
    }

    /// Returns whether the invitation can still let this account in.
    async fn watch_cancelled(&self, join: &JoinRow) -> Result<bool, DomainError> {
        let secret = match self.join_secret(&join.id).await? {
            Some(secret) if secret.requested => secret,
            _ => {
                self.forget_join(&join.id).await?;
                return Ok(false);
            }
        };
        // Another device of this person joined: the account stays.
        if self.mounted(&join.space_id).await? {
            self.forget_join(&join.id).await?;
            return Ok(false);
        }
        let progress = self.join_progress(&join.id).await?;
        let mut open = false;
        for (known, hash) in [
            (progress.sync_channel_id, &secret.link.sync_hash),
            (progress.files_channel_id, &secret.link.files_hash),
        ] {
            let channel_id = match known {
                Some(channel_id) => Some(channel_id),
                None => match self.deps.telegram.check_join_link(hash).await {
                    Ok(info) => {
                        open = true;
                        info.channel_id.filter(|_| info.already_member)
                    }
                    Err(error) if is_revoked(&error) => None,
                    Err(error) => return Err(error),
                },
            };
            if let Some(channel_id) = channel_id {
                self.deps.telegram.leave_channel(channel_id).await?;
            }
        }
        if open && join.expires_at > self.deps.clock.now() {
            return Ok(true);
        }
        self.forget_join(&join.id).await?;
        Ok(false)
    }

    // Helpers

    async fn set_join(&self, join: &mut JoinRow, state: JoinState, error: Option<&str>) -> Result<(), DomainError> {
        join.state = state;
        join.error_code = error.map(str::to_string);
        join.updated_at = self.deps.clock.now();
        self.deps.invites.save_join(join).await
    }

    async fn fail_join(&self, join: &mut JoinRow, state: JoinState, code: &str) -> Result<(), DomainError> {
        self.set_join(join, state, Some(code)).await?;
        self.forget_join(&join.id).await
    }

    /// Drop the link, the member keys and the progress. The key store goes last: it is what a retry looks for.
    async fn forget_join(&self, join_id: &str) -> Result<(), DomainError> {
        self.deps.state.delete_value(&progress_key(join_id)).await?;
        self.deps.key_store.delete(&join_store_name(join_id)).await
    }

    async fn require_slot(&self) -> Result<(), DomainError> {
        if self.free_slots().await? <= 0 {
            return Err(invite_error(SPACE_LIMIT_REACHED));
        }
        Ok(())
    }

    async fn mounted(&self, space_id: &str) -> Result<bool, DomainError> {
        let row = self.deps.spaces.get(space_id).await?;
        Ok(row.is_some_and(|row| is_mounted(row.state)))
    }

    /// Whether this person's membership of `space_id` ended: its tombstone is for good on all their devices, and the
    /// space does not take the same account twice.
    async fn was_member(&self, space_id: &str) -> Result<bool, DomainError> {
        let row = self.deps.spaces.get(space_id).await?;
        if row.is_some_and(|row| !is_mounted(row.state)) {
            return Ok(true);
        }
        // The row goes once its notice is dismissed; the personal entity stays.
        let key = format!(
            "{SPACE_ENTITY_PREFIX}{}:{space_id}",
            SyncEntity::SpaceMembership.as_str()
        );
        let Some(text) = self.deps.state.get_value(&key).await? else {
            return Ok(false);
        };
        let entity: Value = serde_json::from_str(&text).map_err(|_| DomainError::integrity("space_entity_state"))?;
        Ok(entity
            .pointer("/fields/left_at")
            .is_some_and(|left_at| !left_at.is_null()))
    }

    async fn unfinished_join(&self, space_id: &str) -> Result<Option<JoinRow>, DomainError> {
        let joins = self.deps.invites.joins().await?;
        Ok(joins
            .into_iter()
            .find(|join| join.space_id == space_id && !join.state.is_finished()))
    }

    async fn join_secret(&self, join_id: &str) -> Result<Option<JoinSecret>, DomainError> {
        match self.deps.key_store.get(&join_store_name(join_id)).await? {
            Some(bytes) => Ok(Some(JoinSecret::from_bytes(&bytes)?)),
            None => Ok(None),
        }
    }

    async fn save_join_secret(&self, join_id: &str, secret: &JoinSecret) -> Result<(), DomainError> {
        self.deps
            .key_store
            .put(&join_store_name(join_id), &secret.to_bytes())
            .await
    }

    async fn join_progress(&self, join_id: &str) -> Result<JoinProgress, DomainError> {
        // Unreadable means finding out again.
        Ok(self
            .deps
            .state
            .get_value(&progress_key(join_id))
            .await?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    async fn save_join_progress(&self, join_id: &str, progress: &JoinProgress) -> Result<(), DomainError> {
        let text = serde_json::to_string(progress).map_err(|_| DomainError::integrity("space_join_progress"))?;
        self.deps.state.set_value(&progress_key(join_id), &text).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::{
        FILES_CHANNEL, FakeSpaceCrypto, OWNER_ID, SPACE_ID, SYNC_CHANNEL, member_keys, owner_anchor, space_keyring,
    };
    use super::*;
    use crate::sync::test_support::start;
    use bento_domain::space_crypto::{SIG_FIELD, document_signing_message};
    use bento_domain::sync_codec::b64url_encode;
    use bento_domain::vault::canonical_json;

    const CARLOS: i64 = 7;
    const CHANNELS: (i64, i64) = (FILES_CHANNEL, SYNC_CHANNEL);

    /// The keys `owner_anchor` is made of.
    fn owner_keys() -> MemberKeys {
        member_keys(1, 0x42)
    }

    fn secret() -> JoinSecret {
        JoinSecret {
            link: InviteLink {
                invite_id: "inv_a".into(),
                space_id: SPACE_ID.into(),
                secret: vec![5; 32],
                sync_hash: "SyncHash".into(),
                files_hash: "FilesHash".into(),
                owner_user_id: OWNER_ID,
                owner_key_version: 1,
                owner_sign_pub: FakeSpaceCrypto.sign_public_key(&owner_keys()).unwrap(),
                owner_name: "Ana".into(),
                name: "Familia".into(),
                color: None,
                expires_at: start(),
            },
            member: member_keys(1, 0x20),
            requested: true,
            hellos: vec![4],
        }
    }

    fn content() -> GrantSecrets {
        GrantSecrets {
            keyring: space_keyring(&[1, 2]),
            files_channel_id: FILES_CHANNEL,
            sync_channel_id: SYNC_CHANNEL,
            created_at: start(),
            name: Some("Familia".into()),
            color: None,
            owner: owner_anchor(),
            member_key_version: None,
        }
    }

    fn grant(content: &GrantSecrets, signer: &MemberKeys, to: &MemberKeys) -> SpaceGrantDocument {
        let crypto = FakeSpaceCrypto;
        let sealed = crypto
            .seal_for_member(
                &crypto.box_public_key(to).unwrap(),
                &content.to_bytes(),
                &invite_grant_aad(SPACE_ID, "inv_a"),
            )
            .unwrap();
        let mut document = SpaceGrantDocument::unsigned_document(SPACE_ID, "inv_a", CARLOS, 2, &sealed);
        let signature = crypto.sign(signer, &document_signing_message(&document)).unwrap();
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        SpaceGrantDocument::parse(&canonical_json(&Value::Object(document))).unwrap()
    }

    fn check(grant: &SpaceGrantDocument) -> GrantCheck {
        check_grant(&FakeSpaceCrypto, grant, &secret(), CARLOS, CHANNELS)
    }

    fn reason(check: GrantCheck) -> String {
        match check {
            GrantCheck::Invalid(error) => error.details["reason"].as_str().unwrap().to_string(),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_grant_needs_the_organizers_signature_and_this_joins_keys() {
        let mine = secret().member;
        assert!(matches!(
            check(&grant(&content(), &owner_keys(), &mine)),
            GrantCheck::Valid(_)
        ));
        // Another member can seal to this person's keys, but not sign as the organizer.
        assert!(matches!(
            check(&grant(&content(), &member_keys(1, 0x60), &mine)),
            GrantCheck::Ignored
        ));
        // The same invitation, used by another device of this person.
        assert!(matches!(
            check(&grant(&content(), &owner_keys(), &member_keys(1, 0x30))),
            GrantCheck::Foreign
        ));
        let someone_else = check_grant(
            &FakeSpaceCrypto,
            &grant(&content(), &owner_keys(), &mine),
            &secret(),
            CARLOS + 1,
            CHANNELS,
        );
        assert!(matches!(someone_else, GrantCheck::Ignored));
    }

    #[test]
    fn a_grant_for_other_channels_or_another_space_is_refused() {
        let mine = secret().member;
        let other_channels = GrantSecrets {
            files_channel_id: -9,
            ..content()
        };
        assert_eq!(reason(check(&grant(&other_channels, &owner_keys(), &mine))), "layout");
        let old_keyring = GrantSecrets {
            keyring: space_keyring(&[1]),
            ..content()
        };
        assert_eq!(reason(check(&grant(&old_keyring, &owner_keys(), &mine))), "keyring");
        let mut other_owner = content();
        other_owner.owner.user_id = OWNER_ID + 1;
        assert_eq!(reason(check(&grant(&other_owner, &owner_keys(), &mine))), "owner");
    }

    #[test]
    fn only_the_links_organizer_can_say_that_the_link_is_stale() {
        let new_keys = member_keys(2, 0x50);
        let mut rekeyed = content();
        rekeyed.owner.key_version = 2;
        rekeyed
            .owner
            .keys
            .insert(2, FakeSpaceCrypto.sign_public_key(&new_keys).unwrap());
        assert!(matches!(
            check(&grant(&rekeyed, &owner_keys(), &secret().member)),
            GrantCheck::Stale
        ));
        // Any member could have written these: a later key version is no excuse for a missing signature.
        for signer in [new_keys, member_keys(1, 0x60)] {
            assert!(matches!(
                check(&grant(&rekeyed, &signer, &secret().member)),
                GrantCheck::Ignored
            ));
        }
    }

    #[test]
    fn a_grant_may_say_which_version_the_member_keys_have() {
        for member_key_version in [None, Some(3)] {
            let content = GrantSecrets {
                member_key_version,
                ..content()
            };
            match check(&grant(&content, &owner_keys(), &secret().member)) {
                GrantCheck::Valid(opened) => assert_eq!(*opened, content),
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}
