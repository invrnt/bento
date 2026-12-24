//! The organizer's side of invitations (architecture `shared-spaces.md` § Invitations): links, requests, admission.
//!
//! An invitation's secret and Telegram links are in the key store before its row exists, and leave it last: a finished
//! invitation that still has them is one whose links may still be open, so the next pass closes it again.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::space_crypto::{SIG_FIELD, document_signing_message, invite_grant_aad, verify_document};
use bento_domain::space_invites::{
    GrantSecrets, INVITE_ID_PREFIX, INVITE_OUTCOME_DAYS, InviteLink, InviteOutcome, InviteRequestRow, InviteResult,
    InviteRow, InviteSecret, InviteState, RequestState, SPACE_ALREADY_MEMBER, SPACE_FORMER_MEMBER,
    SPACE_INVITE_EXPIRED, SPACE_INVITE_REVOKED, SPACE_INVITE_USED, SPACE_INVITES_LIMIT, SPACE_MEMBERS_LIMIT,
    SPACE_READMISSION_UNCONFIRMED, SPACE_REQUEST_CHANGED, SPACE_REQUEST_NOT_FOUND, SpaceGrantDocument, SpaceHello,
    TAG_FIELD, invite_error, telegram_invite_hash,
};
use bento_domain::space_membership::{InviteFields, MemberKeys, OwnerKeys, invite_store_name};
use bento_domain::space_rules::{MemberEntry, MemberRecord, Readmission, Registry, Rekey, SpaceKeysMessage};
use bento_domain::spaces::{INVITE_LIFETIME_DAYS, MAX_OPEN_INVITES, MAX_SPACE_MEMBERS, SpaceRole};
use bento_domain::sync::{SYNC_MESSAGE_MISSING, SyncMessageKind};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{CURSOR, SPACE_HELLO_PREFIX, SPACE_INVITE_OUTCOMES, SPACE_OWNER_RETIRED};
use bento_domain::vault::{VaultLayout, canonical_json, isoformat};
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{ChannelRole, SpaceContext};
use chrono::{DateTime, Duration, Utc};

use super::super::keys::{SPACE_SYNC_PENDING, safety_emojis};
use super::{ReconcileReport, SharedSpaces, SpaceParts};
use crate::sync::shared::{epoch_gap, signed_after, space_keys_missing};

/// Sync messages listed at a time while looking for invitation documents, and pages read per pass.
const SCAN_PAGE: i64 = 100;
pub(super) const SCAN_PAGES: usize = 20;
/// Largest hello or grant worth downloading.
const MAX_INVITE_DOCUMENT_BYTES: i64 = 256 * 1024;
/// What the space's own sync takes for a keys message (`SyncPolicy::max_keys_document_bytes`).
const MAX_KEYS_DOCUMENT_BYTES: i64 = 1024 * 1024;
/// People whose hello for one invitation is remembered. Members and the approved account take the place of others: anyone
/// with the link can claim any account.
const MAX_HELLOS: usize = 50;
/// How long after its expiry a cancelled invitation is still watched for a member another device of the organizer
/// registered with it.
const SHUT_OUT_WATCH_DAYS: i64 = 7;
/// How long Telegram keeps out someone who may come back when their ban could not be lifted at once. Far more than the
/// half minute below which it would be for ever, for a clock that is behind.
const PUT_OUT_MINUTES: i64 = 10;
/// Looks at the channels for an approved account at the reconciler's own pace, before they are spaced out.
const ADMISSION_QUICK_LOOKS: u32 = 5;
/// Longest wait between two looks, and the wait once the account is in both channels.
const ADMISSION_MAX_MINUTES: i64 = 30;

/// The keys someone introduced themselves with, as the organizer is shown them. Public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestKeys {
    pub user_id: i64,
    pub sign_pub: Vec<u8>,
    /// Those of `sign_pub` and the organizer's own key; the guest's side is [`SharedSpaces::join_safety_emojis`].
    pub safety_emojis: Vec<String>,
}

/// The organizer's decision to admit someone ([`SharedSpaces::approve_request`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestApproval {
    pub user_id: i64,
    /// `RequestKeys::sign_pub` as it was shown; `None` when the request had no keys yet.
    pub sign_pub: Option<Vec<u8>>,
    /// The organizer compared the safety emojis with that person and they are the same. Needed for a readmission.
    pub emojis_match: bool,
}

/// An invitation as its organizer sees it. The links are there only while it is open.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteView {
    pub invite: InviteRow,
    pub requests: Vec<InviteRequestRow>,
    /// Those of `requests` who are active members already: approving one replaces the keys of their other devices, so
    /// the emojis have to be compared first.
    pub readmissions: Vec<RequestKeys>,
    /// Those of the other `requests` whose device introduced itself already.
    pub introduced: Vec<RequestKeys>,
    /// `bento://invite?...`
    pub deep_link: Option<String>,
    /// `https://<site>/invite#...`; also absent without a public site.
    pub web_link: Option<String>,
    /// How it ended; `None` while it is open or approved.
    pub outcome: Option<InviteOutcome>,
}

impl std::fmt::Debug for InviteView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteView")
            .field("invite", &self.invite)
            .field("requests", &self.requests)
            .field("readmissions", &self.readmissions)
            .field("introduced", &self.introduced)
            .field("has_link", &self.deep_link.is_some())
            .field("outcome", &self.outcome)
            .finish()
    }
}

/// The keys someone who holds the link introduced. Public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HelloKeys {
    message_id: i64,
    name: String,
    username: Option<String>,
    key_version: i64,
    sign_pub: Vec<u8>,
    box_pub: Vec<u8>,
}

/// The keys the organizer approved on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ApprovedKeys {
    user_id: i64,
    sign_pub: Vec<u8>,
    /// They compared the emojis of these keys to replace a member's.
    readmission: bool,
}

/// How often this device asks Telegram whether an approved account, which has not introduced itself yet, needs to be let
/// into the channels: that takes a list of each channel, and the person may take the week the invitation lasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AdmissionPace {
    user_id: i64,
    looks: u32,
    last: DateTime<Utc>,
    /// The last look left them in both channels with the right to post: only their hello is missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    inside: bool,
}

impl AdmissionPace {
    /// The pace after one more look at `now`.
    fn next(before: Option<&Self>, user_id: i64, now: DateTime<Utc>) -> Self {
        let looks = before
            .filter(|pace| pace.user_id == user_id)
            .map_or(0, |pace| pace.looks);
        Self {
            user_id,
            looks: looks.saturating_add(1),
            last: now,
            inside: false,
        }
    }

    fn wait(&self) -> Duration {
        if self.inside {
            return Duration::minutes(ADMISSION_MAX_MINUTES);
        }
        match self.looks.checked_sub(ADMISSION_QUICK_LOOKS) {
            None => Duration::zero(),
            Some(doublings) => Duration::minutes((1_i64 << doublings.min(10)).min(ADMISSION_MAX_MINUTES)),
        }
    }

    /// Whether it is time to look for `user_id` again. A clock that went back never makes it wait longer.
    fn is_due(&self, user_id: i64, now: DateTime<Utc>) -> bool {
        self.user_id != user_id || now < self.last || now - self.last >= self.wait()
    }
}

/// What this device read about one invitation (`SPACE_HELLO_PREFIX + invite_id`, space sync state). It goes last when
/// the invitation is closed: while it is there, closing is not done.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct InviteProgress {
    /// The channel's last message when the invitation was made (0: unknown).
    from: i64,
    /// Every message up to this one was looked at.
    after: i64,
    /// The first authentic hello of each account: a later one with other keys changes nothing.
    hellos: BTreeMap<i64, HelloKeys>,
    /// Whom the first grant signed by the organizer is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    granted: Option<i64>,
    /// Accounts put out of the channels without being members. A `member` row of theirs that arrives later is another
    /// device of the organizer that did not know.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    shut_out: BTreeSet<i64>,
    /// Without it, an approval is for whatever keys the account introduces first, and never replaces a member's.
    #[serde(skip_serializing_if = "Option::is_none")]
    approved_keys: Option<ApprovedKeys>,
    /// Some hello was not kept for lack of room.
    overflowed: bool,
    /// The channel was read again because the hello of this approved account may have been one of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    read_again_for: Option<i64>,
    /// The keys message with which the organizer retired the key of the link: no later grant signed with that key counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    link_key_retired_at: Option<i64>,
    /// When the approved account was last looked for; `None` to look at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    admission: Option<AdmissionPace>,
    /// The invitation is finished, but not what it leaves open: see [`SharedSpaces::settle_others`].
    settling: bool,
}

impl InviteProgress {
    /// `known`: the active members and the approved account, far fewer than [`MAX_HELLOS`].
    fn note_hello(&mut self, message_id: i64, hello: SpaceHello, known: &BTreeSet<i64>) {
        if self.hellos.contains_key(&hello.user_id) {
            return;
        }
        if self.hellos.len() >= MAX_HELLOS {
            self.overflowed = true;
            if !known.contains(&hello.user_id) {
                return;
            }
            let strangers = self.hellos.iter().filter(|(user_id, _)| !known.contains(*user_id));
            let last = strangers
                .max_by_key(|(_, hello)| hello.message_id)
                .map(|(user_id, _)| *user_id);
            let Some(last) = last else {
                return;
            };
            self.hellos.remove(&last);
        }
        let keys = HelloKeys {
            message_id,
            name: hello.name,
            username: hello.username,
            key_version: hello.key_version,
            sign_pub: hello.sign_pub,
            box_pub: hello.box_pub,
        };
        self.hellos.insert(hello.user_id, keys);
        // Somebody holds the link and is there now.
        self.admission = None;
    }

    fn admission_is_due(&self, user_id: i64, now: DateTime<Utc>) -> bool {
        self.admission.as_ref().is_none_or(|pace| pace.is_due(user_id, now))
    }

    /// Whether an active member introduced keys that are not theirs in the space: only a readmission makes them so.
    fn asks_for_new_keys(&self, registry: &Registry, user_id: i64) -> bool {
        self.hellos.contains_key(&user_id)
            && is_active(registry, user_id)
            && !registry.is_owner(user_id)
            && !self.registered(registry, user_id)
    }

    /// What the organizer decided about the keys of `user_id` on this device.
    fn approved_keys(&self, user_id: i64) -> Option<&ApprovedKeys> {
        self.approved_keys.as_ref().filter(|keys| keys.user_id == user_id)
    }

    /// Whether `user_id` is an active member with the keys they introduced with this invitation.
    fn registered(&self, registry: &Registry, user_id: i64) -> bool {
        let member = registry.member(user_id).filter(|member| member.is_active());
        member
            .zip(self.hellos.get(&user_id))
            .is_some_and(|(member, hello)| member.sign_pub == hello.sign_pub && member.box_pub == hello.box_pub)
    }

    fn registered_users(&self, registry: &Registry) -> impl Iterator<Item = i64> {
        self.hellos
            .keys()
            .copied()
            .filter(move |user_id| self.registered(registry, *user_id))
    }

    /// Whom the invitation is for when two devices of the organizer approved different people: the first who got the
    /// keys, else the first registered with it, else the approval that won in personal sync. Every device reads the
    /// same channel, so all of them end up with the same person.
    fn winner(&self, registry: &Registry, approved: Option<i64>) -> Option<i64> {
        let first_registered = || {
            self.registered_users(registry)
                .min_by_key(|user_id| self.hellos[user_id].message_id)
        };
        self.granted.or_else(first_registered).or(approved)
    }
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

/// Whether `hello` comes from someone who holds the link: right space and invitation, `tag` made with the link's
/// secret, `sig` made with the keys it announces.
fn authentic_hello(
    crypto: &dyn SpaceCryptoPort,
    hello: &SpaceHello,
    invite: &InviteRow,
    secret: &[u8],
) -> Result<bool, DomainError> {
    if hello.space_id != invite.space_id || hello.invite_id != invite.id {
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

/// Whether `member` was in the space before `invite`: nothing the invitation ends in may take them out. Two
/// invitations may be open at once, so a member it only gave new keys to counts too, whenever they were added.
fn was_member_before(invite: &InviteRow, member: &MemberRecord, hello: Option<&HelloKeys>) -> bool {
    member.added_at < invite.created_at || hello.is_some_and(|hello| member.key_version > hello.key_version)
}

/// The keys message as the one with which the organizer replaced their key `version` (`key`) by the next one: the new key,
/// if it is that.
fn retires_owner_key<'a>(
    crypto: &dyn SpaceCryptoPort,
    message: &'a SpaceKeysMessage,
    context: &SpaceContext,
    version: i64,
    key: &[u8],
) -> Option<&'a Rekey> {
    let rekey = message.rekey.as_ref()?;
    let is_next = message.space_id == context.space_id
        && message.sender_user_id == context.account.user_id
        && message.sender_key_version == version
        && rekey.key_version == version + 1;
    (is_next && verify_document(crypto.verifier(), key, &message.document)).then_some(rekey)
}

/// A keys message that retires the key of a link, as read from the channel.
struct SeenRetirement {
    message_id: i64,
    epoch: i64,
    /// The keys it brings are the organizer's next ones.
    trusted: bool,
}

/// When the owner key of `version` was retired: at the keys message this device's sync accepted (`recorded`). The one
/// `seen` may be another that was refused, and posted again later with the same keys. A device that started from a later
/// snapshot accepted none, and takes the one it sees once the channel (`epoch`) is past it.
fn retired_at(recorded: Option<&str>, version: i64, epoch: i64, seen: &SeenRetirement) -> Option<i64> {
    let recorded: Option<BTreeMap<i64, i64>> = recorded.and_then(|text| serde_json::from_str(text).ok());
    match recorded.and_then(|retired| retired.get(&version).copied()) {
        Some(message_id) => Some(message_id),
        None => (seen.trusted && epoch >= seen.epoch).then_some(seen.message_id),
    }
}

/// Whether the organizer may approve these keys: exactly the ones they were shown, and for a readmission only after
/// comparing the emojis.
fn check_approval(approval: &RequestApproval, hello: Option<&HelloKeys>, readmission: bool) -> Result<(), DomainError> {
    let shown = approval.sign_pub.as_deref();
    let current = hello.map(|hello| hello.sign_pub.as_slice());
    if readmission && (shown.is_none() || current.is_none()) {
        return Err(invite_error(SPACE_READMISSION_UNCONFIRMED));
    }
    if shown != current {
        return Err(invite_error(SPACE_REQUEST_CHANGED));
    }
    if readmission && !approval.emojis_match {
        return Err(invite_error(SPACE_READMISSION_UNCONFIRMED));
    }
    Ok(())
}

impl SharedSpaces {
    // What the organizer asks for

    /// A new invitation for one person, valid for [`INVITE_LIFETIME_DAYS`] days.
    pub async fn create_invite(&self, space_id: &str) -> Result<InviteView, DomainError> {
        let _guard = self.locks.space(space_id).await;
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
            owner_key_version: Some(member_keys(&context)?.key_version),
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
        let after = self.cursor(&parts).await?;
        let progress = InviteProgress {
            from: after,
            after,
            ..InviteProgress::default()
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
        let context = self.owned(space_id).await?;
        let mut views = Vec::new();
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            if !invite.state.is_finished() {
                views.push(self.invite_view(&context, invite).await?);
            }
        }
        Ok(views)
    }

    /// [`SharedSpaces::invites`] and those that ended in the last [`INVITE_OUTCOME_DAYS`] days, newest first.
    pub async fn recent_invites(&self, space_id: &str) -> Result<Vec<InviteView>, DomainError> {
        let context = self.owned(space_id).await?;
        let since = self.deps.clock.now() - Duration::days(INVITE_OUTCOME_DAYS);
        let outcomes = self.outcomes(&self.parts(space_id)?).await?;
        let mut recent = self.deps.invites.invites(Some(space_id)).await?;
        // Before building any view: a space keeps the row of every invitation it ever had.
        recent.retain(|invite| {
            let written = outcomes
                .get(&invite.id)
                .filter(|outcome| outcome.explains(invite.state));
            let ended = written.map_or(invite.completed_at, |outcome| outcome.finished_at);
            // When another device ended it, nobody here knows when: not before it was made.
            !invite.state.is_finished() || ended.unwrap_or(invite.created_at) >= since
        });
        let mut views = Vec::with_capacity(recent.len());
        for invite in recent {
            views.push(self.invite_view(&context, invite).await?);
        }
        Ok(views)
    }

    /// One invitation, whatever its state.
    pub async fn invite(&self, space_id: &str, invite_id: &str) -> Result<InviteView, DomainError> {
        let context = self.owned(space_id).await?;
        let invite = self.invite_of(space_id, invite_id).await?;
        self.invite_view(&context, invite).await
    }

    /// Cancel an invitation. One already used stays so (`space_invite_used`).
    pub async fn revoke_invite(&self, space_id: &str, invite_id: &str) -> Result<InviteView, DomainError> {
        let _guard = self.locks.space(space_id).await;
        let context = self.owned(space_id).await?;
        let mut invite = self.invite_of(space_id, invite_id).await?;
        if invite.state == InviteState::Completed {
            return Err(invite_error(SPACE_INVITE_USED));
        }
        if !invite.state.is_finished() {
            let registry = self.deps.registry.registry(space_id).await?;
            let parts = self.parts(space_id)?;
            let progress = self.progress(&parts, invite_id).await?.unwrap_or_default();
            // Admitted: only the grant is missing, and taking that away is removing a member.
            if invite
                .approved_user_id
                .is_some_and(|user_id| progress.registered(&registry, user_id))
            {
                return Err(invite_error(SPACE_INVITE_USED));
            }
            self.mark_finished(&parts, &mut invite, &progress, InviteResult::Cancelled)
                .await?;
            // Cancelled from here on; what Telegram did not take now, the next pass repeats.
            if let Err(error) = self.close_invite(&context, &parts, &invite).await {
                tracing::warn!("Could not close a cancelled invitation yet ({})", error.code);
            }
        }
        self.invite_view(&context, invite).await
    }

    /// Admit an account that asked to join with this invitation. The keys follow by themselves once that person's device
    /// introduces itself; if it did already, the approval is for exactly those keys (`space_request_changed` when they
    /// are not the ones in `approval`).
    ///
    /// An active member who asks again (`InviteView::readmissions`) lost their keys: approving them replaces the keys
    /// the space has for them with those of the device that asks. Any member who holds the link can claim to be another
    /// one, so this needs the organizer to have compared the emojis (`space_readmission_unconfirmed`). Nothing else lets
    /// anybody's keys be replaced.
    pub async fn approve_request(
        &self,
        space_id: &str,
        invite_id: &str,
        approval: &RequestApproval,
    ) -> Result<InviteView, DomainError> {
        let _guard = self.locks.space(space_id).await;
        let user_id = approval.user_id;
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
            Some(_) if registry.is_owner(user_id) => return Err(invite_error(SPACE_ALREADY_MEMBER)),
            Some(member) if member.is_active() && !self.removal_pending(space_id, user_id).await? => {}
            Some(_) => return Err(invite_error(SPACE_FORMER_MEMBER)),
            None => {}
        }
        let mut progress = self.progress(&parts, invite_id).await?.unwrap_or_default();
        let readmission = is_active(&registry, user_id) && !progress.registered(&registry, user_id);
        let hello = progress.hellos.get(&user_id);
        if readmission
            && let Some(hello) = hello
            && self.still_signs(&parts, &registry, user_id, hello).await?
        {
            return Err(invite_error(SPACE_REQUEST_NOT_FOUND));
        }
        // Asking again for what was approved, without keys, changes nothing.
        let repeated = invite.approved_user_id == Some(user_id) && approval.sign_pub.is_none();
        if readmission || !repeated {
            check_approval(approval, hello, readmission)?;
        }
        if invite.approved_user_id.is_none() && !is_active(&registry, user_id) {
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
        if let Some(sign_pub) = &approval.sign_pub {
            // Before the decision: approved without them, a readmission would wait for keys nobody approved.
            progress.approved_keys = Some(ApprovedKeys {
                user_id,
                sign_pub: sign_pub.clone(),
                readmission,
            });
            self.save_progress(&parts, invite_id, &progress).await?;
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
        // The decision is taken; the reconciler repeats what Telegram did not take now, beginning at once.
        progress.admission = None;
        if let Err(error) = self
            .look_for_account(&context, &parts, &invite, &mut progress, user_id)
            .await
        {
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
        let _guard = self.locks.space(space_id).await;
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
        // Once, however it goes: asked for again after a refusal, Telegram would only refuse for longer.
        let hurried = self.locks.hurried.lock().remove(space_id);
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            let id = invite.id.clone();
            match self.step_invite(&context, &parts, invite, hurried).await {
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
                // Nobody is left to ask how it ended.
                invite.state = InviteState::Revoked;
                self.deps.invites.save_invite(&invite).await?;
            }
            self.deps
                .membership
                .publish_invite(&invite.id, &invite_fields(&invite))
                .await?;
        }
        Ok(())
    }

    /// Returns whether someone is on the way in (an open invitation just waits for a person). `hurried`: the person asked
    /// for this space to be looked at now.
    async fn step_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        mut invite: InviteRow,
        hurried: bool,
    ) -> Result<bool, DomainError> {
        let now = self.deps.clock.now();
        let secret = self.invite_secret(&invite.id).await?;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        let progress = self.progress(parts, &invite.id).await?;
        if invite.state.is_finished() {
            match progress {
                Some(progress) if secret.is_none() && !progress.shut_out.is_empty() && !progress.settling => {
                    self.watch_shut_out(context, parts, &registry, &invite, &progress)
                        .await?;
                }
                progress if secret.is_some() || progress.is_some() => {
                    return Ok(!self.close_invite(context, parts, &invite).await?);
                }
                _ => {}
            }
            return Ok(false);
        }
        let mut progress = progress.unwrap_or_default();
        let expired = invite.expires_at <= now;
        // The invitee would refuse a grant signed with any key but the link's.
        let stale = secret
            .as_ref()
            .and_then(|secret| secret.owner_key_version)
            .zip(context.member.as_ref())
            .is_some_and(|(version, member)| member.keys().key_version != version);

        let approved = invite
            .approved_user_id
            .filter(|_| invite.state == InviteState::Approved);
        let Some(approved) = approved else {
            if expired || stale {
                let result = if expired {
                    InviteResult::Expired
                } else {
                    InviteResult::KeysChanged
                };
                return self.finish_invite(context, parts, &mut invite, &progress, result).await;
            } else if let Some(secret) = &secret {
                self.refresh_requests(context, &registry, &invite, secret).await?;
                self.find_readmissions(context, parts, &registry, &invite, secret, &mut progress)
                    .await?;
            }
            return Ok(false);
        };

        if self.admission_block(&context.space_id, parts).await?.is_some() {
            // Nobody new until every key is here (S35-R3), not even to say the time is up: a hello may be waiting.
            return Ok(true);
        }
        let Some(secret) = secret else {
            // On its way from the device that made the invitation.
            if expired {
                return self
                    .finish_invite(context, parts, &mut invite, &progress, InviteResult::Expired)
                    .await;
            }
            return Ok(true);
        };
        if progress.overflowed && !progress.hellos.contains_key(&approved) && progress.read_again_for != Some(approved)
        {
            progress.after = progress.from;
            progress.read_again_for = Some(approved);
        }
        if !self
            .scan_invite(context, parts, &registry, &invite, &secret, &mut progress)
            .await?
        {
            return Ok(true);
        }

        let user_id = progress.winner(&registry, Some(approved)).unwrap_or(approved);
        if user_id != approved {
            tracing::warn!("Another device let someone else in with the same invitation; that one stays");
            invite.approved_user_id = Some(user_id);
            self.deps.invites.save_invite(&invite).await?;
            self.deps
                .membership
                .publish_invite(&invite.id, &invite_fields(&invite))
                .await?;
        }
        if !self
            .settle_others(context, parts, &registry, &invite, &mut progress, Some(user_id))
            .await?
        {
            return Ok(true);
        }
        // This device's grant whose reply was lost, or another device's.
        if progress.granted == Some(user_id) {
            return self
                .finish_invite(context, parts, &mut invite, &progress, InviteResult::Granted)
                .await;
        }

        let member = registry.member(user_id);
        let gone = match member {
            Some(member) => !member.is_active() || self.removal_pending(&context.space_id, user_id).await?,
            None => false,
        };
        // A member registered already stays one: a new invitation gives them the keys.
        if gone || stale {
            let result = if gone {
                InviteResult::MemberGone
            } else {
                InviteResult::KeysChanged
            };
            return self.finish_invite(context, parts, &mut invite, &progress, result).await;
        }
        let approved_keys = progress.approved_keys(user_id);
        let hello = progress
            .hellos
            .get(&user_id)
            .filter(|hello| approved_keys.is_none_or(|keys| keys.sign_pub == hello.sign_pub));
        let Some(hello) = hello else {
            if expired {
                return self
                    .finish_invite(context, parts, &mut invite, &progress, InviteResult::Expired)
                    .await;
            }
            if hurried || progress.admission_is_due(user_id, now) {
                self.look_for_account(context, parts, &invite, &mut progress, user_id)
                    .await?;
            }
            return Ok(true);
        };
        match member {
            None => {
                self.record_member(context, parts, &registry, &invite, user_id, hello)
                    .await?
            }
            Some(member) if !progress.registered(&registry, user_id) => {
                if !approved_keys.is_some_and(|keys| keys.readmission) {
                    // Approved as someone new, or on another device. That one goes on with it, or the organizer
                    // compares the emojis here.
                    if expired {
                        return self
                            .finish_invite(context, parts, &mut invite, &progress, InviteResult::Expired)
                            .await;
                    }
                    return Ok(false);
                }
                if !self.readmit(context, parts, &registry, member, hello).await? {
                    return self
                        .finish_invite(context, parts, &mut invite, &progress, InviteResult::KeysInUse)
                        .await;
                }
            }
            Some(member) => {
                if self.grant(context, parts, &invite, member).await? {
                    return self
                        .finish_invite(context, parts, &mut invite, &progress, InviteResult::Granted)
                        .await;
                }
            }
        }
        Ok(true)
    }

    /// Members who introduce themselves again with an open invitation: Telegram has no request of theirs to list,
    /// because they never left the channels. They wait for the organizer's decision like anyone else.
    async fn find_readmissions(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        secret: &InviteSecret,
        progress: &mut InviteProgress,
    ) -> Result<(), DomainError> {
        // Otherwise there is nothing new in the channel, as far as the space's own sync knows.
        if self.cursor(parts).await? > progress.after {
            self.scan_invite(context, parts, registry, invite, secret, progress)
                .await?;
        }
        for (user_id, hello) in &progress.hellos {
            if !progress.asks_for_new_keys(registry, *user_id) {
                continue;
            }
            let request = self.find_request(&invite.id, *user_id).await?;
            if self.still_signs(parts, registry, *user_id, hello).await? {
                if let Some(mut request) = request.filter(|request| request.state == RequestState::Pending) {
                    tracing::info!("A member who asked for new keys still has the old ones; the request is dropped");
                    request.state = RequestState::Dismissed;
                    self.deps.invites.save_request(&request).await?;
                }
                continue;
            }
            if request.is_some() {
                continue;
            }
            // The name the space knows them by, not the one they claim now.
            let known = self.deps.registry.member(&invite.space_id, *user_id).await?;
            let (name, username) = match known {
                Some(member) => (member.name, member.username),
                None => (hello.name.clone(), hello.username.clone()),
            };
            self.deps
                .invites
                .save_request(&InviteRequestRow {
                    invite_id: invite.id.clone(),
                    user_id: *user_id,
                    name,
                    username,
                    // Telegram has no request of theirs to say it with.
                    is_contact: None,
                    requested_at: self.deps.clock.now(),
                    state: RequestState::Pending,
                })
                .await?;
        }
        Ok(())
    }

    /// Whether `user_id` signed something with the keys the space knows after posting `hello`: they have not lost them,
    /// and their other devices get them by personal sync.
    async fn still_signs(
        &self,
        parts: &SpaceParts,
        registry: &Registry,
        user_id: i64,
        hello: &HelloKeys,
    ) -> Result<bool, DomainError> {
        let Some(member) = registry.member(user_id) else {
            return Ok(false);
        };
        signed_after(parts.state.as_ref(), user_id, member.key_version, hello.message_id).await
    }

    /// Whether `registry` has everyone the channel names: another device of the organizer may have registered someone
    /// this one does not know yet.
    async fn knows_everyone(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
    ) -> Result<bool, DomainError> {
        if self.admission_block(&context.space_id, parts).await?.is_some() || !self.caught_up(parts).await? {
            return Ok(false);
        }
        let cursor = self.cursor(parts).await?;
        let unread = self
            .deps
            .transport
            .list_sync_messages(&context.layout, cursor, 1)
            .await?;
        Ok(unread.is_empty() && self.deps.registry.registry(&context.space_id).await? == *registry)
    }

    /// Whether `user_id`, who is not in the registry of a channel this device read to its end, may still have been given
    /// a key, or be about to be: keys are only sealed to someone who introduced themselves. When it cannot be told, yes.
    async fn may_hold_keys(
        &self,
        context: &SpaceContext,
        invite: &InviteRow,
        progress: &InviteProgress,
        user_id: i64,
    ) -> Result<bool, DomainError> {
        if progress.overflowed || progress.granted == Some(user_id) || progress.hellos.contains_key(&user_id) {
            return Ok(true);
        }
        // What came after the last look. Without the link's secret, which may be gone, a claim to be them is enough.
        let mut after = progress.after;
        for _ in 0..SCAN_PAGES {
            let page = self.invite_documents(&context.layout, after).await?;
            for (_, bytes) in &page.documents {
                let hello = SpaceHello::parse(bytes).map(|hello| (hello.invite_id, hello.user_id));
                let grant = || SpaceGrantDocument::parse(bytes).map(|grant| (grant.invite_id, grant.user_id));
                if hello
                    .or_else(grant)
                    .is_some_and(|named| named == (invite.id.clone(), user_id))
                {
                    return Ok(true);
                }
            }
            if !page.more {
                return Ok(false);
            }
            after = page.through;
        }
        Ok(true)
    }

    /// Whether another invitation of the space, still under way, was approved for `user_id`.
    async fn approved_elsewhere(&self, invite: &InviteRow, user_id: i64) -> Result<bool, DomainError> {
        let invites = self.deps.invites.invites(Some(&invite.space_id)).await?;
        Ok(invites.iter().any(|other| {
            other.id != invite.id && other.state == InviteState::Approved && other.approved_user_id == Some(user_id)
        }))
    }

    /// Everyone this invitation touched but `winner`. Whoever is not a member is put out of the channels: for good if
    /// they may hold a key ([`SharedSpaces::may_hold_keys`]), otherwise a new invitation lets them ask again. Whoever
    /// was registered with it is removed like any member, unless nobody won and they are still in the channels: then they
    /// only lack the keys, and a new invitation gives them. A member from before the invitation always stays.
    ///
    /// Nobody gets back in by themselves, so nobody is put out until this device read the whole channel;
    /// `false` while it did not.
    async fn settle_others(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        progress: &mut InviteProgress,
        winner: Option<i64>,
    ) -> Result<bool, DomainError> {
        let requests = self.deps.invites.requests(&invite.id).await?;
        let mut others: BTreeSet<i64> = progress.registered_users(registry).collect();
        others.extend(invite.approved_user_id);
        others.extend(
            requests
                .iter()
                .filter(|request| request.state == RequestState::Approved)
                .map(|request| request.user_id),
        );
        others.retain(|user_id| Some(*user_id) != winner);
        if others.is_empty() {
            return Ok(true);
        }
        if !self.knows_everyone(context, parts, registry).await? {
            self.request_sync(parts).await?;
            return Ok(false);
        }
        for user_id in others {
            if registry.member(user_id).is_none() && self.approved_elsewhere(invite, user_id).await? {
                tracing::info!("Someone an invitation ended for has another one under way; they stay in the channels");
            } else if registry.member(user_id).is_none() {
                let present = self.present_in(context, user_id).await?;
                let for_good = !present.is_empty() && self.may_hold_keys(context, invite, progress, user_id).await?;
                for channel_id in present {
                    if for_good {
                        self.deps.telegram.remove_member(channel_id, user_id).await?;
                    } else {
                        let until = self.deps.clock.now() + Duration::minutes(PUT_OUT_MINUTES);
                        self.deps.telegram.put_out_member(channel_id, user_id, until).await?;
                    }
                }
                if progress.shut_out.insert(user_id) {
                    self.save_progress(parts, &invite.id, progress).await?;
                }
            } else if progress.registered(registry, user_id)
                && !self.member_before(invite, user_id, progress).await?
                && (winner.is_some() || self.present_in(context, user_id).await?.is_empty())
            {
                let (floor, _) = self.position(parts).await?;
                self.add_removal(&invite.space_id, user_id, floor).await?;
            }
            // Last: while it says approved, a crash finds this work again.
            let request = requests
                .iter()
                .find(|request| request.user_id == user_id && request.state == RequestState::Approved);
            if let Some(request) = request {
                let mut request = request.clone();
                request.state = RequestState::Dismissed;
                self.deps.invites.save_request(&request).await?;
            }
        }
        Ok(true)
    }

    async fn member_before(
        &self,
        invite: &InviteRow,
        user_id: i64,
        progress: &InviteProgress,
    ) -> Result<bool, DomainError> {
        let member = self.deps.registry.member(&invite.space_id, user_id).await?;
        Ok(member.is_some_and(|member| was_member_before(invite, &member, progress.hellos.get(&user_id))))
    }

    /// The channels of the space `user_id` is in.
    async fn present_in(&self, context: &SpaceContext, user_id: i64) -> Result<Vec<i64>, DomainError> {
        let mut found = Vec::new();
        for channel_id in channels(context) {
            let participants = self.deps.telegram.participants(channel_id).await?;
            if participants.iter().any(|participant| participant.user_id == user_id) {
                found.push(channel_id);
            }
        }
        Ok(found)
    }

    /// Another device of the organizer may register someone this one put out of the channels, if it had not heard:
    /// that member can never open the space, so they are removed. Asks Telegram only once there is such a member.
    ///
    /// One who is in the channels stays, and the watch ends: somebody let them in, normally with a newer invitation,
    /// and what this device still has of the old one cannot prove otherwise (its secret is gone, so a hello that names
    /// it could be anyone's). What keeps a cancelled person out is [`SharedSpaces::admit_account`], not this.
    async fn watch_shut_out(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        progress: &InviteProgress,
    ) -> Result<(), DomainError> {
        for user_id in &progress.shut_out {
            if is_active(registry, *user_id) {
                if !self.member_before(invite, *user_id, progress).await?
                    && self.present_in(context, *user_id).await?.is_empty()
                {
                    let (floor, _) = self.position(parts).await?;
                    self.add_removal(&invite.space_id, *user_id, floor).await?;
                }
                return self.forget_progress(parts, &invite.id).await;
            }
        }
        if invite.expires_at + Duration::days(SHUT_OUT_WATCH_DAYS) <= self.deps.clock.now() {
            self.forget_progress(parts, &invite.id).await?;
        }
        Ok(())
    }

    /// Whom Telegram lists as waiting. People who cannot be admitted are turned down at once; an active member who asks
    /// again waits for the organizer (see [`SharedSpaces::approve_request`]).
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
                    || registry.is_owner(user_id)
                    || registry.member(user_id).is_some_and(|member| !member.is_active());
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
                    is_contact: Some(requester.is_contact),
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

    /// [`SharedSpaces::admit_account`], written down before it asks Telegram anything: a refusal (a flood wait, no
    /// network) is spaced out like an answer, also across a restart.
    async fn look_for_account(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &InviteRow,
        progress: &mut InviteProgress,
        user_id: i64,
    ) -> Result<(), DomainError> {
        let mut pace = AdmissionPace::next(progress.admission.as_ref(), user_id, self.deps.clock.now());
        progress.admission = Some(pace.clone());
        self.save_progress(parts, &invite.id, progress).await?;
        if self.admit_account(context, invite, user_id).await? {
            pace.inside = true;
            progress.admission = Some(pace);
            self.save_progress(parts, &invite.id, progress).await?;
        }
        Ok(())
    }

    /// Let an account approved for `invite` into both channels, with the right to post. Whatever has not reached a
    /// channel yet is left for a later look; `true` once nothing is.
    ///
    /// Another device of the organizer may have cancelled the invitation and put this account out without this one
    /// knowing. So it only lets in through a link Telegram still takes, and never promotes someone who is not there.
    async fn admit_account(
        &self,
        context: &SpaceContext,
        invite: &InviteRow,
        user_id: i64,
    ) -> Result<bool, DomainError> {
        let Some(secret) = self.invite_secret(&invite.id).await? else {
            // On its way from the device that made the invitation, or gone because another one ended it.
            return Ok(false);
        };
        let mut inside = true;
        for (channel_id, link) in channels_and_links(context, &secret) {
            let participants = self.deps.telegram.participants(channel_id).await?;
            let role = participants
                .iter()
                .find(|participant| participant.user_id == user_id)
                .map_or(ChannelRole::None, |participant| participant.role);
            match role {
                ChannelRole::Admin | ChannelRole::Creator => continue,
                ChannelRole::Subscriber => {}
                ChannelRole::None => {
                    if self.is_revoked(link).await? {
                        tracing::info!("The link of an approved invitation is revoked; nobody is let in with it");
                        return Ok(false);
                    }
                    // `false`: no request reached this channel yet, or the reply to its approval was lost; then they
                    // are in the list next time.
                    if !self
                        .deps
                        .telegram
                        .decide_join_request(channel_id, user_id, true)
                        .await?
                    {
                        inside = false;
                        continue;
                    }
                }
            }
            if !self.deps.telegram.promote_member(channel_id, user_id).await? {
                inside = false;
                tracing::info!("An approved account does not show in a channel yet; it is promoted later");
            }
        }
        Ok(inside)
    }

    /// Whether Telegram says that nobody can join with `link` any more.
    async fn is_revoked(&self, link: &str) -> Result<bool, DomainError> {
        let Some(hash) = telegram_invite_hash(link) else {
            return Ok(false);
        };
        match self.deps.telegram.check_join_link(&hash).await {
            Ok(_) => Ok(false),
            Err(error) if error.code == SPACE_INVITE_REVOKED => Ok(true),
            Err(error) => Err(error),
        }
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

    /// Read what was posted since the last pass into `progress`: who introduced themselves with this invitation and
    /// whom the organizer gave the keys. `false` when the pass ended before the channel did.
    ///
    /// Only the organizer's key that the link carries signs its grant, and only until the keys message that retires it:
    /// whoever keeps that key (a device that was removed) can post one for another account later. The channel's order
    /// decides, so a device that reads everything from the start takes the same grants as one that was there.
    async fn scan_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        secret: &InviteSecret,
        progress: &mut InviteProgress,
    ) -> Result<bool, DomainError> {
        let mut known: BTreeSet<i64> = registry.active_members().map(|member| member.user_id).collect();
        known.extend(invite.approved_user_id);
        let crypto = self.deps.crypto.as_ref();
        let mine = member_keys(context)?;
        let link_version = secret.owner_key_version.unwrap_or(mine.key_version);
        let link_key = if link_version == mine.key_version {
            Some(crypto.sign_public_key(&mine)?)
        } else {
            self.owner_key(&context.space_id, link_version).await?
        };
        for _ in 0..SCAN_PAGES {
            let with_keys = progress.link_key_retired_at.is_none();
            let page = self.documents(&context.layout, progress.after, with_keys).await?;
            let before = progress.clone();
            for (message_id, bytes) in &page.documents {
                if let Some(hello) = SpaceHello::parse(bytes) {
                    if hello.invite_id != invite.id {
                        continue;
                    }
                    if authentic_hello(crypto, &hello, invite, &secret.secret)? {
                        progress.note_hello(*message_id, hello, &known);
                    } else {
                        tracing::warn!("Ignored a hello that does not prove it holds the invitation");
                    }
                } else if let Some(grant) = SpaceGrantDocument::parse(bytes) {
                    if progress.granted.is_none()
                        && progress.link_key_retired_at.is_none_or(|at| *message_id < at)
                        && grant.space_id == invite.space_id
                        && grant.invite_id == invite.id
                        && link_key
                            .as_ref()
                            .is_some_and(|key| verify_document(crypto.verifier(), key, &grant.document))
                    {
                        progress.granted = Some(grant.user_id);
                    }
                } else if progress.link_key_retired_at.is_none()
                    && let Some(key) = &link_key
                    && let Ok(message) = SpaceKeysMessage::parse(bytes)
                    && let Some(rekey) = retires_owner_key(crypto, &message, context, link_version, key)
                {
                    // Another keys message may have taken its epoch. The space's own sync tells, once it is past it.
                    if self.cursor(parts).await? < *message_id {
                        progress.after = progress.after.max(*message_id - 1);
                        if *progress != before {
                            self.save_progress(parts, &invite.id, progress).await?;
                        }
                        self.request_sync(parts).await?;
                        return Ok(false);
                    }
                    let recorded = parts.state.get_value(SPACE_OWNER_RETIRED).await?;
                    let next = self.owner_key(&context.space_id, link_version + 1).await?;
                    let seen = SeenRetirement {
                        message_id: *message_id,
                        epoch: message.epoch,
                        trusted: next.is_some_and(|next| next == rekey.sign_pub),
                    };
                    let epoch = self.position(parts).await?.0;
                    progress.link_key_retired_at = retired_at(recorded.as_deref(), link_version, epoch, &seen);
                }
            }
            progress.after = progress.after.max(page.through);
            if *progress != before {
                self.save_progress(parts, &invite.id, progress).await?;
            }
            if !page.more {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The organizer's signing key of `version`, as this person trusts it.
    async fn owner_key(&self, space_id: &str, version: i64) -> Result<Option<Vec<u8>>, DomainError> {
        let anchor = self.deps.registry.owner_keys(space_id).await?;
        Ok(anchor.and_then(|mut anchor| anchor.keys.remove(&version)))
    }

    /// Publish the `member` row of `user_id`, who wrote `hello`.
    #[allow(clippy::too_many_arguments)]
    async fn record_member(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        invite: &InviteRow,
        user_id: i64,
        hello: &HelloKeys,
    ) -> Result<(), DomainError> {
        if registry.active_members().count() as i64 >= MAX_SPACE_MEMBERS {
            return Err(invite_error(SPACE_MEMBERS_LIMIT));
        }
        // The name Telegram showed when they were approved, not the one they claim.
        let request = self.find_request(&invite.id, user_id).await?;
        let (name, username) = match &request {
            Some(request) => (request.name.as_str(), request.username.as_deref()),
            None => (hello.name.as_str(), hello.username.as_deref()),
        };
        let op = parts
            .writer
            .add_member_op(
                context,
                user_id,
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

    /// Replace the keys of an active member with the ones their device introduced with this invitation, which the
    /// organizer approved. Posted again until this device meets it in the channel (another keys message may take the
    /// epoch); the grant comes after that. `false` when that member still signs with the old ones.
    async fn readmit(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        registry: &Registry,
        member: &MemberEntry,
        hello: &HelloKeys,
    ) -> Result<bool, DomainError> {
        let (floor, _) = self.position(parts).await?;
        if !self.registry_settled(parts).await? || self.keys_in_flight(parts, floor).await? {
            self.request_sync(parts).await?;
            return Ok(true);
        }
        if self.still_signs(parts, registry, member.user_id, hello).await? {
            return Ok(false);
        }
        let readmission = Readmission {
            user_id: member.user_id,
            key_version: member.key_version + 1,
            sign_pub: hello.sign_pub.clone(),
            box_pub: hello.box_pub.clone(),
        };
        let posted = parts.writer.readmit(context, &readmission).await;
        self.note_posted(parts, posted).await?;
        Ok(true)
    }

    /// Give an admitted member the space's keys, after a scan found no grant yet. `false` while their `member` row is
    /// not in the channel yet.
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
            member_key_version: (member.key_version > 1).then_some(member.key_version),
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

    /// Returns whether closing it is still under way.
    async fn finish_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &mut InviteRow,
        progress: &InviteProgress,
        result: InviteResult,
    ) -> Result<bool, DomainError> {
        self.mark_finished(parts, invite, progress, result).await?;
        Ok(!self.close_invite(context, parts, invite).await?)
    }

    /// Say how `invite` ended, then that it did: a crash in between leaves it as it was, to be ended again.
    async fn mark_finished(
        &self,
        parts: &SpaceParts,
        invite: &mut InviteRow,
        progress: &InviteProgress,
        result: InviteResult,
    ) -> Result<(), DomainError> {
        let now = self.deps.clock.now();
        let outcome = InviteOutcome {
            result,
            user_id: invite.approved_user_id,
            readmission: self.is_readmission(invite, progress).await?,
            finished_at: Some(now),
        };
        let mut outcomes = self.outcomes(parts).await?;
        let since = now - Duration::days(INVITE_OUTCOME_DAYS);
        outcomes.retain(|_, outcome| outcome.finished_at.is_some_and(|at| at >= since));
        outcomes.insert(invite.id.clone(), outcome);
        let text = serde_json::to_string(&outcomes).map_err(|_| DomainError::integrity("space_invite_outcomes"))?;
        parts.state.set_value(SPACE_INVITE_OUTCOMES, &text).await?;

        invite.state = match result {
            InviteResult::Granted => InviteState::Completed,
            InviteResult::Expired => InviteState::Expired,
            _ => InviteState::Revoked,
        };
        invite.completed_at = (invite.state == InviteState::Completed).then_some(now);
        self.deps.invites.save_invite(invite).await
    }

    async fn outcomes(&self, parts: &SpaceParts) -> Result<BTreeMap<String, InviteOutcome>, DomainError> {
        // Unreadable ones are only forgotten: the state of the invitation says the rest.
        Ok(parts
            .state
            .get_value(SPACE_INVITE_OUTCOMES)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// Whether whoever `invite` was approved for was in the space before it.
    async fn is_readmission(&self, invite: &InviteRow, progress: &InviteProgress) -> Result<bool, DomainError> {
        let Some(user_id) = invite.approved_user_id else {
            return Ok(false);
        };
        Ok(progress.approved_keys(user_id).is_some_and(|keys| keys.readmission)
            || self.member_before(invite, user_id, progress).await?)
    }

    /// How a finished invitation ended, as far as this device knows.
    async fn outcome_of(
        &self,
        parts: &SpaceParts,
        invite: &InviteRow,
        progress: &InviteProgress,
    ) -> Result<Option<InviteOutcome>, DomainError> {
        if !invite.state.is_finished() {
            return Ok(None);
        }
        let written = self.outcomes(parts).await?.remove(&invite.id);
        if let Some(outcome) = written.filter(|outcome| outcome.explains(invite.state)) {
            return Ok(Some(outcome));
        }
        Ok(Some(InviteOutcome {
            result: match invite.state {
                InviteState::Completed => InviteResult::Granted,
                InviteState::Expired => InviteResult::Expired,
                _ => InviteResult::Ended,
            },
            user_id: invite.approved_user_id,
            readmission: self.is_readmission(invite, progress).await?,
            finished_at: invite.completed_at,
        }))
    }

    /// Everything a finished invitation leaves open: its links and requests, the people it let in for nothing, then its
    /// secret and its progress (the marks that this was not done; the secret alone leaves with personal sync when
    /// another device finished it). `false` while the last of it waits for this device to read the channel.
    async fn close_invite(
        &self,
        context: &SpaceContext,
        parts: &SpaceParts,
        invite: &InviteRow,
    ) -> Result<bool, DomainError> {
        let secret = self.invite_secret(&invite.id).await?;
        if let Some(secret) = &secret {
            for (channel_id, link) in channels_and_links(context, secret) {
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
        let mut progress = self.progress(parts, &invite.id).await?.unwrap_or_default();
        let winner = progress
            .granted
            .or(invite.approved_user_id)
            .filter(|_| invite.state == InviteState::Completed);
        let registry = self.deps.registry.registry(&invite.space_id).await?;
        let settled = self
            .settle_others(context, parts, &registry, invite, &mut progress, winner)
            .await?;
        if progress.settling == settled {
            progress.settling = !settled;
            self.save_progress(parts, &invite.id, &progress).await?;
        }
        if settled || secret.is_some() {
            // It is over for this person's other devices too, whatever is left to do here.
            self.deps
                .membership
                .publish_invite(&invite.id, &invite_fields(invite))
                .await?;
        }
        if settled && progress.shut_out.is_empty() {
            self.forget_progress(parts, &invite.id).await?;
        }
        Ok(settled)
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
        let registry = self.deps.registry.registry(&invite.space_id).await?;
        let parts = self.parts(&invite.space_id)?;
        let progress = self.progress(&parts, &invite.id).await?.unwrap_or_default();
        let crypto = self.deps.crypto.as_ref();
        let mine = crypto.sign_public_key(&member_keys(context)?)?;
        let (mut readmissions, mut introduced) = (Vec::new(), Vec::new());
        for request in requests
            .iter()
            .filter(|request| request.state != RequestState::Dismissed)
        {
            let user_id = request.user_id;
            let Some(hello) = progress.hellos.get(&user_id) else {
                continue;
            };
            let keys = RequestKeys {
                user_id,
                sign_pub: hello.sign_pub.clone(),
                safety_emojis: safety_emojis(crypto, &invite.space_id, &mine, &hello.sign_pub)?,
            };
            if !progress.asks_for_new_keys(&registry, user_id) {
                introduced.push(keys);
            } else if !self.still_signs(&parts, &registry, user_id, hello).await? {
                readmissions.push(keys);
            }
        }
        let usable = invite.state == InviteState::Open && invite.expires_at > self.deps.clock.now();
        let link = if usable {
            self.invite_link(context, &invite).await?
        } else {
            None
        };
        let outcome = self.outcome_of(&parts, &invite, &progress).await?;
        let site = self.deps.site_url.trim();
        Ok(InviteView {
            invite,
            requests,
            readmissions,
            introduced,
            deep_link: link.as_ref().map(InviteLink::deep_link),
            web_link: link
                .as_ref()
                .filter(|_| !site.is_empty())
                .map(|link| link.site_link(site)),
            outcome,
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

    async fn progress(&self, parts: &SpaceParts, invite_id: &str) -> Result<Option<InviteProgress>, DomainError> {
        // Unreadable means looking at everything again.
        Ok(parts
            .state
            .get_value(&progress_key(invite_id))
            .await?
            .map(|text| serde_json::from_str(&text).unwrap_or_default()))
    }

    /// The last message the space's own sync read.
    async fn cursor(&self, parts: &SpaceParts) -> Result<i64, DomainError> {
        let text = parts.state.get_value(CURSOR).await?;
        Ok(text.and_then(|text| text.parse().ok()).unwrap_or(0))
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
        self.documents(layout, after, false).await
    }

    /// [`SharedSpaces::invite_documents`], with the keys messages in their place among them if `with_keys`.
    async fn documents(&self, layout: &VaultLayout, after: i64, with_keys: bool) -> Result<DocumentPage, DomainError> {
        let messages = self.deps.transport.list_sync_messages(layout, after, SCAN_PAGE).await?;
        let mut page = DocumentPage {
            documents: Vec::new(),
            through: after,
            more: messages.len() as i64 >= SCAN_PAGE,
        };
        for message in messages {
            page.through = page.through.max(message.message_id);
            let limit = match message.kind {
                SyncMessageKind::Invite => MAX_INVITE_DOCUMENT_BYTES,
                SyncMessageKind::Keys if with_keys => MAX_KEYS_DOCUMENT_BYTES,
                _ => continue,
            };
            if message.edited || message.size_bytes > limit {
                continue;
            }
            let document = self
                .deps
                .transport
                .download_sync_document(layout, message.message_id, Some(limit))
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
    fn a_hello_needs_the_link_secret_and_its_own_signature() {
        let invite = invite_row(InviteState::Approved, Some(CARLOS), start());
        let authentic = |hello: &SpaceHello| authentic_hello(&FakeSpaceCrypto, hello, &invite, &[5; 32]).unwrap();
        assert!(authentic(&hello(&link(), CARLOS)));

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

    fn member(user_id: i64, keys: &MemberKeys, active: bool) -> MemberEntry {
        MemberEntry {
            user_id,
            role: SpaceRole::Member,
            sign_pub: FakeSpaceCrypto.sign_public_key(keys).unwrap(),
            box_pub: FakeSpaceCrypto.box_public_key(keys).unwrap(),
            key_version: keys.key_version,
            removed: !active,
            left: false,
        }
    }

    #[test]
    fn every_device_of_the_organizer_picks_the_same_person_for_an_invitation() {
        const BETO: i64 = 9;
        let keys = member_keys(1, 0x20);
        let mut progress = InviteProgress::default();
        progress.note_hello(30, hello(&link(), BETO), &BTreeSet::new());
        progress.note_hello(20, hello(&link(), CARLOS), &BTreeSet::new());
        let mut registry = Registry {
            space_id: SPACE_ID.into(),
            owner_user_id: OWNER_ID,
            ..Registry::default()
        };
        // Nobody is registered: the approval that won in personal sync.
        assert_eq!(progress.winner(&registry, Some(BETO)), Some(BETO));
        registry.members.insert(BETO, member(BETO, &keys, true));
        assert_eq!(progress.winner(&registry, Some(CARLOS)), Some(BETO));
        // Both are: whoever introduced themselves first.
        registry.members.insert(CARLOS, member(CARLOS, &keys, true));
        assert_eq!(progress.winner(&registry, Some(BETO)), Some(CARLOS));
        // Members with other keys were not registered with this invitation, and former ones do not count.
        registry
            .members
            .insert(CARLOS, member(CARLOS, &member_keys(1, 0x30), true));
        assert_eq!(progress.winner(&registry, None), Some(BETO));
        registry.members.insert(BETO, member(BETO, &keys, false));
        assert_eq!(progress.winner(&registry, None), None);
        // Whoever has the keys, whatever else happened.
        progress.granted = Some(CARLOS);
        assert_eq!(progress.winner(&registry, Some(BETO)), Some(CARLOS));
    }

    #[test]
    fn only_the_first_hello_of_an_account_counts_and_few_are_kept() {
        let known = BTreeSet::from([CARLOS, 500]);
        let mut progress = InviteProgress::default();
        // A member who holds the link claims a hundred accounts before anybody else says anything.
        for user_id in 100..200 {
            progress.note_hello(user_id, hello(&link(), user_id), &known);
        }
        assert_eq!(progress.hellos.len(), MAX_HELLOS);
        assert!(progress.overflowed);
        progress.note_hello(201, hello(&link(), CARLOS), &known);
        progress.note_hello(202, hello(&link(), 500), &known);
        for user_id in [CARLOS, 500] {
            assert!(
                progress.hellos.contains_key(&user_id),
                "members and the approved account always fit"
            );
        }
        assert_eq!(progress.hellos.len(), MAX_HELLOS);
        progress.note_hello(203, hello(&link(), CARLOS), &known);
        assert_eq!(progress.hellos[&CARLOS].message_id, 201);
    }

    fn hello_keys(byte: u8) -> HelloKeys {
        HelloKeys {
            message_id: 5,
            name: "Carlos".into(),
            username: None,
            key_version: 1,
            sign_pub: vec![byte; 32],
            box_pub: vec![byte; 32],
        }
    }

    #[test]
    fn an_approval_is_for_the_keys_that_were_shown() {
        let hello = hello_keys(3);
        let refused = |sign_pub: Option<u8>, emojis_match: bool, hello: Option<&HelloKeys>, readmission: bool| {
            let approval = RequestApproval {
                user_id: CARLOS,
                sign_pub: sign_pub.map(|byte| vec![byte; 32]),
                emojis_match,
            };
            check_approval(&approval, hello, readmission)
                .err()
                .map(|error| error.code)
        };
        let changed = Some(SPACE_REQUEST_CHANGED.to_string());
        let unconfirmed = Some(SPACE_READMISSION_UNCONFIRMED.to_string());
        // Someone new: the emojis are optional, but not whose keys they are.
        assert_eq!(refused(None, false, None, false), None);
        assert_eq!(refused(Some(3), false, Some(&hello), false), None);
        assert_eq!(
            refused(None, false, Some(&hello), false),
            changed,
            "they came after it was shown"
        );
        assert_eq!(refused(Some(4), true, Some(&hello), false), changed);
        assert_eq!(refused(Some(3), true, None, false), changed);
        // A member: never without comparing.
        assert_eq!(refused(Some(3), true, Some(&hello), true), None);
        assert_eq!(refused(Some(3), false, Some(&hello), true), unconfirmed);
        assert_eq!(refused(None, true, Some(&hello), true), unconfirmed);
        assert_eq!(refused(None, true, None, true), unconfirmed);
        assert_eq!(refused(Some(4), true, Some(&hello), true), changed);
    }

    #[test]
    fn an_invitation_takes_out_nobody_who_was_there_before_it() {
        let invite = invite_row(InviteState::Approved, Some(CARLOS), start());
        let record = |added_at: DateTime<Utc>, key_version: i64| MemberRecord {
            space_id: SPACE_ID.into(),
            user_id: CARLOS,
            name: "Carlos".into(),
            username: None,
            role: SpaceRole::Member,
            sign_pub: vec![3; 32],
            box_pub: vec![3; 32],
            key_version,
            added_at,
            removed_at: None,
            left_at: None,
            verified_fingerprint: None,
        };
        let hello = hello_keys(3);
        let before = |added_at, key_version| was_member_before(&invite, &record(added_at, key_version), Some(&hello));
        assert!(before(start() - Duration::days(1), 1));
        // Registered with another invitation open at the same time; this one only gave them new keys.
        assert!(before(start() + Duration::hours(1), 2));
        assert!(!before(start() + Duration::hours(1), 1));
    }

    #[test]
    fn looks_for_an_approved_account_are_spaced_out() {
        let after = |looks: u32| {
            (0..looks).fold(None, |pace: Option<AdmissionPace>, _| {
                Some(AdmissionPace::next(pace.as_ref(), CARLOS, start()))
            })
        };
        let minutes = |looks: u32| after(looks).unwrap().wait().num_minutes();
        assert!((1..ADMISSION_QUICK_LOOKS).all(|looks| minutes(looks) == 0));
        let first = ADMISSION_QUICK_LOOKS;
        let waits: Vec<i64> = (first..first + 7).map(minutes).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(minutes(200), ADMISSION_MAX_MINUTES);

        let progress = InviteProgress {
            admission: after(first + 1),
            ..InviteProgress::default()
        };
        // As another process finds it.
        let text = serde_json::to_string(&progress).unwrap();
        let mut progress: InviteProgress = serde_json::from_str(&text).unwrap();
        let due = |progress: &InviteProgress, user_id, seconds| {
            progress.admission_is_due(user_id, start() + Duration::seconds(seconds))
        };
        assert!(!due(&progress, CARLOS, 119));
        assert!(due(&progress, CARLOS, 120));
        assert!(due(&progress, CARLOS, -1), "the clock went back");
        assert!(due(&progress, 9, 1), "somebody else was approved");
        progress.note_hello(30, hello(&link(), 9), &BTreeSet::new());
        assert!(due(&progress, CARLOS, 1), "somebody with the link is there");
    }

    #[test]
    fn what_an_earlier_release_read_of_an_invitation_is_still_read() {
        let progress: InviteProgress = serde_json::from_str(r#"{"from": 3, "after": 9, "granted": 7}"#).unwrap();
        assert_eq!((progress.after, progress.granted), (9, Some(CARLOS)));
        assert!(progress.admission_is_due(CARLOS, start()));
        assert_eq!(progress.link_key_retired_at, None);
    }

    #[test]
    fn a_key_is_retired_by_the_message_that_was_accepted() {
        let seen = |message_id| SeenRetirement {
            message_id,
            epoch: 4,
            trusted: true,
        };
        // Refused at 20 and posted again, with the same keys, at 30.
        assert_eq!(retired_at(Some(r#"{"1": 30}"#), 1, 4, &seen(20)), Some(30));
        assert_eq!(
            retired_at(Some(r#"{"2": 30}"#), 1, 3, &seen(20)),
            None,
            "refused, and not accepted yet"
        );
        // From a snapshot past it.
        assert_eq!(retired_at(None, 1, 4, &seen(20)), Some(20));
        let other = SeenRetirement {
            trusted: false,
            ..seen(20)
        };
        assert_eq!(retired_at(None, 1, 4, &other), None);
    }

    #[test]
    fn a_view_never_prints_its_links() {
        let view = InviteView {
            invite: invite_row(InviteState::Open, None, start()),
            requests: Vec::new(),
            readmissions: Vec::new(),
            introduced: Vec::new(),
            deep_link: Some(link().deep_link()),
            web_link: None,
            outcome: None,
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
