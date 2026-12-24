//! Invitations of shared spaces (architecture `shared-spaces.md` § Invitations): the link, the two documents exchanged
//! through the space's Sync channel (`space-hello`, `space-grant`) and the rows both sides keep.
//!
//! The link secret, the Telegram links and the invitee's fresh member keys never reach SQLite or a log: they live in
//! the key store (`space.invite.<id>`, `space.join.<id>`) and their types do not print them.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::details;
use crate::errors::DomainError;
use crate::security::VaultKeyring;
use crate::space_crypto::{SIG_FIELD, unsigned_document};
use crate::space_membership::{MemberKeys, OwnerKeys, keyring_from_json, keyring_to_json};
use crate::spaces::{SPACE_NAME_MAX_CHARS, SpaceInfo, SpacePerson, is_shared_space_id};
use crate::str_enum;
use crate::sync::BootstrapProgress;
use crate::sync_codec::{b64url_decode, b64url_encode};
use crate::vault::{VaultUsage, canonical_json, isoformat, parse_aware_isoformat};

pub const INVITE_LINK_VERSION: &str = "1";
pub const INVITE_ID_PREFIX: &str = "inv_";
pub const JOIN_ID_PREFIX: &str = "join_";
pub const HELLO_DOCUMENT_KIND: &str = "space-hello";
pub const GRANT_DOCUMENT_KIND: &str = "space-grant";
/// HKDF `info` of the key that authenticates a hello with the link secret (salt: the invite id).
pub const INVITE_AUTH_INFO: &[u8] = b"bento/v1/space-invite-auth";
pub const INVITE_SECRET_BYTES: usize = 32;
pub const CREATION_ID_MAX_CHARS: usize = 64;
/// Colors a space may have.
pub const SPACE_COLORS: [&str; 4] = ["indigo", "shu", "green", "amber"];

pub const SPACES_DISABLED: &str = "spaces_disabled";
pub const SPACE_LIMIT_REACHED: &str = "space_limit_reached";
pub const SPACE_MEMBERS_LIMIT: &str = "space_members_limit";
pub const SPACE_INVITES_LIMIT: &str = "space_invites_limit";
pub const SPACE_CONFIRM_MISMATCH: &str = "space_confirm_mismatch";
pub const SPACE_INVITE_INVALID: &str = "space_invite_invalid";
pub const SPACE_INVITE_EXPIRED: &str = "space_invite_expired";
pub const SPACE_INVITE_REVOKED: &str = "space_invite_revoked";
pub const SPACE_INVITE_USED: &str = "space_invite_used";
pub const SPACE_INVITE_STALE: &str = "space_invite_stale";
pub const SPACE_REQUEST_NOT_FOUND: &str = "space_request_not_found";
/// The keys of a request are not the ones the organizer was shown.
pub const SPACE_REQUEST_CHANGED: &str = "space_request_changed";
/// Replacing the keys of a member needs the organizer to compare the safety emojis first.
pub const SPACE_READMISSION_UNCONFIRMED: &str = "space_readmission_unconfirmed";
pub const SPACE_ALREADY_MEMBER: &str = "space_already_member";
pub const SPACE_FORMER_MEMBER: &str = "space_former_member";
pub const SPACE_GRANT_INVALID: &str = "space_grant_invalid";
pub const SPACE_ACCESS_LOST: &str = "space_access_lost";
/// Leaving now would lose what this device has not sent to the space yet (`details`: `pending`, the sum of `uploads`,
/// originals that are only here, and `changes`, edits waiting to be sent).
pub const SPACE_UPLOADS_PENDING: &str = "space_uploads_pending";

str_enum! {
    pub enum InviteState {
        Open = "open",
        Approved = "approved",
        Completed = "completed",
        Revoked = "revoked",
        Expired = "expired",
    }
}

impl InviteState {
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Completed | Self::Revoked | Self::Expired)
    }
}

str_enum! {
    /// How an invitation ended.
    pub enum InviteResult {
        /// The space's keys were posted for `InviteOutcome::user_id`.
        Granted = "granted",
        /// The organizer cancelled it.
        Cancelled = "cancelled",
        /// Its time was up and nobody had been given the keys.
        Expired = "expired",
        /// The organizer's keys changed after the link was sent.
        KeysChanged = "keys_changed",
        /// The member who asked for new keys still signs with the ones they have.
        KeysInUse = "keys_in_use",
        /// The approved person had left the space or was removed from it.
        MemberGone = "member_gone",
        /// Another device of the organizer ended it without the keys being given, and does not say why.
        Ended = "ended",
    }
}

/// How long the reason an invitation ended is kept.
pub const INVITE_OUTCOME_DAYS: i64 = 30;

/// The end of an invitation, as the organizer is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteOutcome {
    pub result: InviteResult,
    /// Whom it was for in the end: with `Granted`, who got the keys, perhaps not the one approved on this device.
    pub user_id: Option<i64>,
    /// That person was in the space already.
    pub readmission: bool,
    /// `None` when another device of the organizer ended it without the keys being given.
    pub finished_at: Option<DateTime<Utc>>,
}

impl InviteOutcome {
    /// Whether it can be how an invitation that ended as `state` did.
    pub fn explains(&self, state: InviteState) -> bool {
        match state {
            InviteState::Completed => self.result == InviteResult::Granted,
            InviteState::Revoked | InviteState::Expired => self.result != InviteResult::Granted,
            InviteState::Open | InviteState::Approved => false,
        }
    }
}

str_enum! {
    pub enum RequestState {
        Pending = "pending",
        Approved = "approved",
        Dismissed = "dismissed",
    }
}

str_enum! {
    pub enum JoinState {
        WaitingApproval = "waiting_approval",
        Joining = "joining",
        Bootstrapping = "bootstrapping",
        Completed = "completed",
        Rejected = "rejected",
        Expired = "expired",
        Cancelled = "cancelled",
        Failed = "failed",
    }
}

impl JoinState {
    /// Nothing more happens to this join (a cancelled one is still watched until its invitation expires).
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Rejected | Self::Expired | Self::Cancelled | Self::Failed
        )
    }
}

str_enum! {
    /// Why a link cannot be joined from here.
    pub enum JoinBlock {
        Limit = "limit",
        Expired = "expired",
        VaultNotReady = "vault_not_ready",
        OwnSpace = "own_space",
        FormerMember = "former_member",
    }
}

/// A `space_invites` row. Its Telegram links are not here: they are in [`InviteSecret`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRow {
    pub id: String,
    pub space_id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub state: InviteState,
    pub approved_user_id: Option<i64>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// A `space_invite_requests` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRequestRow {
    pub invite_id: String,
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    /// Whether Telegram says they are one of the organizer's contacts; `None` when it was not asked.
    pub is_contact: Option<bool>,
    pub requested_at: DateTime<Utc>,
    pub state: RequestState,
}

/// A `space_joins` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRow {
    pub id: String,
    pub space_id: String,
    pub invite_id: String,
    pub name: String,
    pub color: Option<String>,
    pub owner_name: Option<String>,
    pub owner_user_id: Option<i64>,
    pub state: JoinState,
    pub error_code: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What a link offers before joining (`POST /spaces/joins/preview`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPreview {
    pub space_id: String,
    pub name: String,
    pub color: Option<String>,
    pub owner_user_id: i64,
    pub owner_name: String,
    pub expires_at: DateTime<Utc>,
    pub already_member: bool,
    pub can_join: bool,
    pub reason: Option<JoinBlock>,
}

/// A space as the clients list it, with what is still under way on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceOverview {
    pub info: SpaceInfo,
    pub created_at: DateTime<Utc>,
    pub joined_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    /// This device's preference (`spaces.notify`).
    pub notify: bool,
    pub owner_user_id: Option<i64>,
    /// `None` until the member registry arrives.
    pub owner_name: Option<String>,
    pub usage: VaultUsage,
    /// The first download of the space, while it lasts.
    pub bootstrap: Option<BootstrapProgress>,
    /// Join requests this person has to decide (owner only).
    pub pending_requests: i64,
    pub members: i64,
    /// Removals not confirmed yet: never shown as done (S35-R7).
    pub pending_removals: Vec<i64>,
    pub leaving: bool,
    pub deleting: bool,
    pub repairing: bool,
    /// The error that stops this space's sync, if any (`space_keys_missing`, `space_keys_unreadable`, ...).
    pub sync_error: Option<String>,
    /// What "Reparar acceso" would do now, for its organizer while a key is missing.
    pub repair: Option<RepairForecast>,
}

/// What a repair ("Reparar acceso") does to a space whose organizer lacks a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairForecast {
    /// The epoch whose key is missing.
    pub epoch: i64,
    /// Who posted that epoch: the repair removes them from the space. `None`: it removes nobody.
    pub removes: Option<SpacePerson>,
}

fn invite_invalid() -> DomainError {
    DomainError::simple(SPACE_INVITE_INVALID, "This invitation link is not valid")
}

pub fn grant_invalid(reason: &str) -> DomainError {
    DomainError::new(
        SPACE_GRANT_INVALID,
        "The keys received for this space are not valid",
        details! {"reason" => reason},
    )
}

pub fn uploads_pending(uploads: i64, changes: i64) -> DomainError {
    DomainError::new(
        SPACE_UPLOADS_PENDING,
        "Some of what was added on this device has not reached the space yet",
        details! {"pending" => uploads + changes, "uploads" => uploads, "changes" => changes},
    )
}

pub fn invite_error(code: &str) -> DomainError {
    let message = match code {
        SPACE_INVITE_EXPIRED => "This invitation has expired",
        SPACE_INVITE_REVOKED => "This invitation was cancelled",
        SPACE_INVITE_USED => "This invitation was already used",
        SPACE_INVITE_STALE => "The organizer changed keys after sending this invitation",
        SPACE_REQUEST_NOT_FOUND => "Join request not found",
        SPACE_REQUEST_CHANGED => "The keys of this request changed since it was shown",
        SPACE_READMISSION_UNCONFIRMED => "Compare the safety emojis before giving a member new keys",
        SPACE_ALREADY_MEMBER => "Already a member of this space",
        SPACE_FORMER_MEMBER => "Someone who left or was removed cannot come back to the same space",
        SPACE_LIMIT_REACHED => "This device already has the maximum number of shared spaces",
        SPACE_MEMBERS_LIMIT => "This space already has the maximum number of members",
        SPACE_INVITES_LIMIT => "This space already has the maximum number of open invitations",
        SPACE_CONFIRM_MISMATCH => "The confirmation does not match the space name",
        SPACE_ACCESS_LOST => "This account can no longer open the space in Telegram",
        SPACES_DISABLED => "Shared spaces are disabled",
        _ => return invite_invalid(),
    };
    DomainError::simple(code, message)
}

/// A trimmed space name of 1 to [`SPACE_NAME_MAX_CHARS`] characters without control characters.
pub fn valid_space_name(name: &str) -> Result<String, DomainError> {
    let name = name.trim();
    let count = name.chars().count();
    if count == 0 || count > SPACE_NAME_MAX_CHARS || name.chars().any(char::is_control) {
        return Err(DomainError::validation_failed(
            "Invalid space name",
            details! {"field" => "name", "max_chars" => SPACE_NAME_MAX_CHARS},
        ));
    }
    Ok(name.to_string())
}

pub fn valid_space_color(color: &str) -> Result<String, DomainError> {
    if SPACE_COLORS.contains(&color) {
        Ok(color.to_string())
    } else {
        Err(DomainError::validation_failed(
            "Invalid space color",
            details! {"field" => "color"},
        ))
    }
}

/// The id a client gives a creation so that asking again never creates a second space.
pub fn valid_creation_id(id: &str) -> Result<String, DomainError> {
    let valid = (1..=CREATION_ID_MAX_CHARS).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if !valid {
        return Err(DomainError::validation_failed(
            "Invalid creation id",
            details! {"field" => "creation_id", "max_chars" => CREATION_ID_MAX_CHARS},
        ));
    }
    Ok(id.to_string())
}

// Link -------------------------------------------------------------------------------------------------------

/// The hash of a `t.me/+HASH` / `t.me/joinchat/HASH` link.
pub fn telegram_invite_hash(link: &str) -> Option<String> {
    let rest = link
        .strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"))
        .unwrap_or(link);
    let rest = rest
        .strip_prefix("t.me/")
        .or_else(|| rest.strip_prefix("telegram.me/"))?;
    let hash = rest.strip_prefix('+').or_else(|| rest.strip_prefix("joinchat/"))?;
    is_invite_hash(hash).then(|| hash.to_string())
}

fn is_invite_hash(hash: &str) -> bool {
    !hash.is_empty()
        && hash.len() <= 128
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Everything a Bento invitation link carries.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub invite_id: String,
    pub space_id: String,
    pub secret: Vec<u8>,
    pub sync_hash: String,
    pub files_hash: String,
    pub owner_user_id: i64,
    pub owner_key_version: i64,
    pub owner_sign_pub: Vec<u8>,
    pub owner_name: String,
    pub name: String,
    pub color: Option<String>,
    pub expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for InviteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteLink")
            .field("invite_id", &self.invite_id)
            .field("space_id", &self.space_id)
            .finish_non_exhaustive()
    }
}

impl InviteLink {
    fn to_json(&self) -> Value {
        json!({
            "i": self.invite_id,
            "s": self.space_id,
            "k": b64url_encode(&self.secret),
            "ls": self.sync_hash,
            "lf": self.files_hash,
            "o": {
                "u": self.owner_user_id,
                "kv": self.owner_key_version,
                "p": b64url_encode(&self.owner_sign_pub),
                "n": self.owner_name,
            },
            "n": self.name,
            "c": self.color,
            "x": self.expires_at.timestamp(),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        let owner = value.get("o")?;
        let link = Self {
            invite_id: text(value, "i")?,
            space_id: text(value, "s")?,
            secret: b64url_decode(&text(value, "k")?).ok()?,
            sync_hash: text(value, "ls")?,
            files_hash: text(value, "lf")?,
            owner_user_id: owner.get("u")?.as_i64()?,
            owner_key_version: owner.get("kv")?.as_i64()?,
            owner_sign_pub: b64url_decode(&text(owner, "p")?).ok()?,
            owner_name: text(owner, "n")?,
            name: text(value, "n")?,
            color: text(value, "c").filter(|color| SPACE_COLORS.contains(&color.as_str())),
            expires_at: DateTime::from_timestamp(value.get("x")?.as_i64()?, 0)?,
        };
        let valid = is_invite_id(&link.invite_id)
            && is_shared_space_id(&link.space_id)
            && link.secret.len() == INVITE_SECRET_BYTES
            && link.owner_sign_pub.len() == 32
            && link.owner_key_version >= 1
            && link.owner_user_id > 0
            && is_invite_hash(&link.sync_hash)
            && is_invite_hash(&link.files_hash)
            && link.sync_hash != link.files_hash
            && link.owner_name.chars().count() <= 255
            && valid_space_name(&link.name).is_ok();
        valid.then_some(link)
    }

    /// `v=1&d=<base64url(canonical JSON)>`.
    fn parameters(&self) -> String {
        format!(
            "v={INVITE_LINK_VERSION}&d={}",
            b64url_encode(&canonical_json(&self.to_json()))
        )
    }

    /// `bento://invite?v=1&d=...`.
    pub fn deep_link(&self) -> String {
        format!("bento://invite?{}", self.parameters())
    }

    /// `https://<site>/invite#v=1&d=...`: the fragment never reaches the site's server.
    pub fn site_link(&self, site: &str) -> String {
        format!("{}/invite#{}", site.trim_end_matches('/'), self.parameters())
    }

    /// Read either form. The site redirects its page to `/invite/`, so a web link copied from the address bar has that
    /// slash; `/en/invite` is the same page in English. Fails with `space_invite_invalid`; the text is never echoed.
    pub fn parse(text: &str) -> Result<Self, DomainError> {
        let text = text.trim();
        if text.len() > 8 * 1024 {
            return Err(invite_invalid());
        }
        let parameters = if let Some(rest) = text.strip_prefix("bento://invite") {
            rest.trim_start_matches('/').strip_prefix('?')
        } else if text.starts_with("https://") {
            text.split_once("/invite#")
                .or_else(|| text.split_once("/invite/#"))
                .map(|(_, rest)| rest)
        } else {
            None
        }
        .ok_or_else(invite_invalid)?;
        let mut values: BTreeMap<&str, &str> = BTreeMap::new();
        for pair in parameters.split('&') {
            if let Some((key, value)) = pair.split_once('=') {
                values.insert(key, value);
            }
        }
        if values.get("v").copied() != Some(INVITE_LINK_VERSION) {
            return Err(invite_invalid());
        }
        let data = values.get("d").ok_or_else(invite_invalid)?;
        let bytes = b64url_decode(data).map_err(|_| invite_invalid())?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| invite_invalid())?;
        Self::from_json(&value).ok_or_else(invite_invalid)
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at <= now
    }
}

fn is_invite_id(value: &str) -> bool {
    value.strip_prefix(INVITE_ID_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 60
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    })
}

/// The key store value of an open invitation (`space.invite.<id>`): the link secret and both Telegram links.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteSecret {
    pub secret: Vec<u8>,
    pub sync_link: String,
    pub files_link: String,
    /// The organizer's key version in the link: the invitee refuses a grant signed with any other.
    pub owner_key_version: Option<i64>,
}

impl std::fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteSecret").finish_non_exhaustive()
    }
}

impl InviteSecret {
    pub fn to_bytes(&self) -> Vec<u8> {
        canonical_json(&json!({
            "k": b64url_encode(&self.secret),
            "ls": self.sync_link,
            "lf": self.files_link,
            "kv": self.owner_key_version,
        }))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DomainError> {
        let parse = || {
            let value: Value = serde_json::from_slice(bytes).ok()?;
            let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
            Some(Self {
                secret: b64url_decode(&text("k")?).ok()?,
                sync_link: text("ls")?,
                files_link: text("lf")?,
                owner_key_version: value.get("kv").and_then(Value::as_i64),
            })
        };
        parse().ok_or_else(|| DomainError::integrity("space_invite_secret"))
    }
}

/// The key store value of a join under way (`space.join.<id>`): the link, the fresh member keys and how far it got
/// with Telegram.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinSecret {
    pub link: InviteLink,
    pub member: MemberKeys,
    /// Both join requests were sent.
    pub requested: bool,
    /// Sync message ids of the hellos this device posted (deleted once the join completes).
    pub hellos: Vec<i64>,
}

impl std::fmt::Debug for JoinSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinSecret")
            .field("link", &self.link)
            .field("requested", &self.requested)
            .finish_non_exhaustive()
    }
}

impl JoinSecret {
    pub fn to_bytes(&self) -> Vec<u8> {
        canonical_json(&json!({
            "link": self.link.to_json(),
            "member": self.member.to_json(),
            "requested": self.requested,
            "hellos": self.hellos,
        }))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DomainError> {
        let parse = || {
            let value: Value = serde_json::from_slice(bytes).ok()?;
            Some(Self {
                link: InviteLink::from_json(value.get("link")?)?,
                member: MemberKeys::from_json(value.get("member")?).ok()?,
                requested: value.get("requested")?.as_bool()?,
                hellos: value
                    .get("hellos")?
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_i64)
                    .collect(),
            })
        };
        parse().ok_or_else(|| DomainError::integrity("space_join_secret"))
    }
}

// Documents --------------------------------------------------------------------------------------------------

fn document_of(bytes: &[u8], kind: &str) -> Option<Map<String, Value>> {
    let Value::Object(document) = serde_json::from_slice::<Value>(bytes).ok()? else {
        return None;
    };
    (document.get("bento").and_then(Value::as_str) == Some(kind)
        && document.get("v").and_then(Value::as_i64) == Some(1))
    .then_some(document)
}

fn text_of(document: &Map<String, Value>, key: &str) -> Option<String> {
    document.get(key).and_then(Value::as_str).map(str::to_string)
}

fn bytes_of(document: &Map<String, Value>, key: &str) -> Option<Vec<u8>> {
    b64url_decode(document.get(key)?.as_str()?).ok()
}

/// `space-hello`: the invitee's public keys, authenticated with the link secret (`tag`) and signed by those keys.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceHello {
    pub space_id: String,
    pub invite_id: String,
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    pub key_version: i64,
    pub sign_pub: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub tag: Vec<u8>,
    /// The whole document as received (`sig` covers everything else, `tag` everything but itself and `sig`).
    pub document: Map<String, Value>,
}

pub const TAG_FIELD: &str = "tag";

impl SpaceHello {
    /// The document without `tag` and `sig`.
    #[allow(clippy::too_many_arguments)]
    pub fn untagged_document(
        space_id: &str,
        invite_id: &str,
        user_id: i64,
        name: &str,
        username: Option<&str>,
        key_version: i64,
        sign_pub: &[u8],
        box_pub: &[u8],
    ) -> Map<String, Value> {
        json!({
            "bento": HELLO_DOCUMENT_KIND,
            "v": 1,
            "space_id": space_id,
            "invite_id": invite_id,
            "user_id": user_id,
            "name": name,
            "username": username,
            "key_version": key_version,
            "sign_pub": b64url_encode(sign_pub),
            "box_pub": b64url_encode(box_pub),
        })
        .as_object()
        .cloned()
        .expect("object")
    }

    /// What `tag` authenticates: canonical JSON of the document without `tag` and `sig`.
    pub fn tag_message(document: &Map<String, Value>) -> Vec<u8> {
        let mut document = unsigned_document(document);
        document.remove(TAG_FIELD);
        document.remove(SIG_FIELD);
        canonical_json(&Value::Object(document))
    }

    /// `None` for anything that is not a well-formed hello.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let document = document_of(bytes, HELLO_DOCUMENT_KIND)?;
        let hello = Self {
            space_id: text_of(&document, "space_id")?,
            invite_id: text_of(&document, "invite_id")?,
            user_id: document.get("user_id")?.as_i64()?,
            name: text_of(&document, "name")?,
            username: text_of(&document, "username"),
            key_version: document.get("key_version")?.as_i64()?,
            sign_pub: bytes_of(&document, "sign_pub")?,
            box_pub: bytes_of(&document, "box_pub")?,
            tag: bytes_of(&document, TAG_FIELD)?,
            document,
        };
        // A new member always starts at key version 1.
        let valid = hello.key_version == 1
            && hello.sign_pub.len() == 32
            && hello.box_pub.len() == 32
            && hello.user_id > 0
            && hello.name.chars().count() <= 255;
        valid.then_some(hello)
    }
}

/// `space-grant`: the sealed keys of an admitted invitee, signed by the owner.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceGrantDocument {
    pub space_id: String,
    pub invite_id: String,
    pub user_id: i64,
    pub epoch: i64,
    pub sealed: Vec<u8>,
    pub document: Map<String, Value>,
}

impl SpaceGrantDocument {
    pub fn unsigned_document(
        space_id: &str,
        invite_id: &str,
        user_id: i64,
        epoch: i64,
        sealed: &[u8],
    ) -> Map<String, Value> {
        json!({
            "bento": GRANT_DOCUMENT_KIND,
            "v": 1,
            "space_id": space_id,
            "invite_id": invite_id,
            "user_id": user_id,
            "epoch": epoch,
            "sealed": b64url_encode(sealed),
        })
        .as_object()
        .cloned()
        .expect("object")
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let document = document_of(bytes, GRANT_DOCUMENT_KIND)?;
        Some(Self {
            space_id: text_of(&document, "space_id")?,
            invite_id: text_of(&document, "invite_id")?,
            user_id: document.get("user_id")?.as_i64()?,
            epoch: document.get("epoch")?.as_i64()?,
            sealed: bytes_of(&document, "sealed")?,
            document,
        })
    }
}

/// What a grant seals for the invitee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSecrets {
    pub keyring: VaultKeyring,
    pub files_channel_id: i64,
    pub sync_channel_id: i64,
    pub created_at: DateTime<Utc>,
    pub name: Option<String>,
    pub color: Option<String>,
    pub owner: OwnerKeys,
    /// The version the member keys of the hello have in the registry; absent: the one the hello says (1).
    pub member_key_version: Option<i64>,
}

impl GrantSecrets {
    pub fn to_bytes(&self) -> Vec<u8> {
        canonical_json(&json!({
            "keyring": keyring_to_json(&self.keyring),
            "layout": {"files": self.files_channel_id, "sync": self.sync_channel_id},
            "created_at": isoformat(&self.created_at),
            "name": self.name,
            "color": self.color,
            "owner": self.owner.to_json(),
            "member_key_version": self.member_key_version,
        }))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DomainError> {
        let parse = || {
            let value: Value = serde_json::from_slice(bytes).ok()?;
            let layout = value.get("layout")?;
            Some(Self {
                keyring: keyring_from_json(value.get("keyring")?).ok()?,
                files_channel_id: layout.get("files")?.as_i64()?,
                sync_channel_id: layout.get("sync")?.as_i64()?,
                created_at: parse_aware_isoformat(value.get("created_at")?.as_str()?)?,
                name: value.get("name").and_then(Value::as_str).map(str::to_string),
                color: value.get("color").and_then(Value::as_str).map(str::to_string),
                owner: OwnerKeys::from_json(value.get("owner")?).ok()?,
                member_key_version: match value.get("member_key_version") {
                    None | Some(Value::Null) => None,
                    Some(version) => Some(version.as_i64().filter(|version| *version >= 1)?),
                },
            })
        };
        parse().ok_or_else(|| grant_invalid("content"))
    }
}

/// `space-key-share`: a holder gives the other members the key of an epoch the owner had to leave behind
/// (S35-R2). Unsigned: a reader only takes a key that matches the commitment of the keys message it accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceKeyShare {
    pub space_id: String,
    pub epoch: i64,
    pub sender_user_id: i64,
    /// `user_id → (key_version, sealed key)`, sealed with `key_share_aad`.
    pub shares: BTreeMap<i64, (i64, Vec<u8>)>,
}

pub const KEY_SHARE_DOCUMENT_KIND: &str = "space-key-share";

/// AAD of one sealed key of a [`SpaceKeyShare`].
pub fn key_share_aad(space_id: &str, epoch: i64) -> Vec<u8> {
    format!("bento/v1/space-key-share|{space_id}|{epoch}").into_bytes()
}

impl SpaceKeyShare {
    pub fn to_bytes(&self) -> Vec<u8> {
        let shares: Map<String, Value> = self
            .shares
            .iter()
            .map(|(user_id, (key_version, sealed))| {
                (
                    user_id.to_string(),
                    json!({"key_version": key_version, "sealed": b64url_encode(sealed)}),
                )
            })
            .collect();
        canonical_json(&json!({
            "bento": KEY_SHARE_DOCUMENT_KIND,
            "v": 1,
            "space_id": self.space_id,
            "epoch": self.epoch,
            "sender": self.sender_user_id,
            "shares": shares,
        }))
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let document = document_of(bytes, KEY_SHARE_DOCUMENT_KIND)?;
        let mut shares = BTreeMap::new();
        for (user_id, share) in document.get("shares")?.as_object()? {
            let sealed = b64url_decode(share.get("sealed")?.as_str()?).ok()?;
            shares.insert(user_id.parse().ok()?, (share.get("key_version")?.as_i64()?, sealed));
        }
        Some(Self {
            space_id: text_of(&document, "space_id")?,
            epoch: document.get("epoch")?.as_i64()?,
            sender_user_id: document.get("sender")?.as_i64()?,
            shares,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> InviteLink {
        InviteLink {
            invite_id: "inv_abc".into(),
            space_id: "spc_FamiliaGomezRuiz2026AB".into(),
            secret: vec![7; 32],
            sync_hash: "SyncHash1".into(),
            files_hash: "Files-Hash_2".into(),
            owner_user_id: 777_000_001,
            owner_key_version: 1,
            owner_sign_pub: vec![9; 32],
            owner_name: "Ana".into(),
            name: "Familia".into(),
            color: Some("green".into()),
            expires_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        }
    }

    #[test]
    fn links_round_trip_in_both_forms_and_hide_their_secret() {
        let link = link();
        assert_eq!(InviteLink::parse(&link.deep_link()).unwrap(), link);
        let site = link.site_link("https://bento.example/");
        assert!(site.starts_with("https://bento.example/invite#v=1&d="));
        assert_eq!(InviteLink::parse(&format!("  {site}\n")).unwrap(), link);
        assert!(!format!("{link:?}").contains("SyncHash1"));
        assert!(link.is_expired(link.expires_at));
    }

    #[test]
    fn a_web_link_is_read_as_the_address_bar_shows_it() {
        let link = link();
        let site = link.site_link("https://bento.example");
        for page in ["/invite#", "/invite/#", "/en/invite#", "/en/invite/#"] {
            let copied = site.replace("/invite#", page);
            assert_eq!(InviteLink::parse(&copied).unwrap(), link, "{page}");
        }
        for page in [
            "/invite//#",
            "/invites#",
            "/invite/x#",
            "/invite?",
            "/invite/?",
            "/join/#",
        ] {
            let error = InviteLink::parse(&site.replace("/invite#", page)).unwrap_err();
            assert_eq!(error.code, SPACE_INVITE_INVALID, "{page}");
        }
        let insecure = site.replace("https://", "http://").replace("/invite#", "/invite/#");
        assert!(InviteLink::parse(&insecure).is_err());
    }

    #[test]
    fn damaged_links_are_refused_without_echoing_them() {
        let good = link();
        let mut bad = vec![
            String::new(),
            "https://bento.example/join#v=1&d=AAAA".into(),
            good.deep_link().replace("v=1", "v=2"),
            "bento://invite?v=1&d=%%%".into(),
        ];
        for change in [
            |link: &mut InviteLink| link.secret = vec![7; 31],
            |link: &mut InviteLink| link.files_hash = link.sync_hash.clone(),
            |link: &mut InviteLink| link.space_id = "personal".into(),
            |link: &mut InviteLink| link.name = "x".repeat(41),
        ] {
            let mut link = good.clone();
            change(&mut link);
            bad.push(link.deep_link());
        }
        for text in bad {
            let error = InviteLink::parse(&text).unwrap_err();
            assert_eq!(error.code, SPACE_INVITE_INVALID);
            assert!(error.details.is_empty());
        }
    }

    #[test]
    fn telegram_links_give_their_hash() {
        assert_eq!(
            telegram_invite_hash("https://t.me/+AbC-1_2").as_deref(),
            Some("AbC-1_2")
        );
        assert_eq!(
            telegram_invite_hash("https://t.me/joinchat/AbC").as_deref(),
            Some("AbC")
        );
        assert_eq!(telegram_invite_hash("https://t.me/bento"), None);
        assert_eq!(telegram_invite_hash("https://t.me/+a/b"), None);
    }

    #[test]
    fn hello_tags_cover_everything_but_the_tag_and_signature() {
        let mut document = SpaceHello::untagged_document("spc", "inv_a", 5, "Carlos", None, 1, &[1; 32], &[2; 32]);
        let message = SpaceHello::tag_message(&document);
        document.insert(TAG_FIELD.into(), Value::from(b64url_encode(&[3; 32])));
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&[4; 64])));
        assert_eq!(SpaceHello::tag_message(&document), message);
        let hello = SpaceHello::parse(&canonical_json(&Value::Object(document.clone()))).unwrap();
        assert_eq!((hello.user_id, hello.tag.clone()), (5, vec![3; 32]));
        document.insert("key_version".into(), Value::from(2));
        assert!(SpaceHello::parse(&canonical_json(&Value::Object(document))).is_none());
    }

    #[test]
    fn secrets_and_key_shares_round_trip() {
        let secret = InviteSecret {
            secret: vec![1; 32],
            sync_link: "https://t.me/+a".into(),
            files_link: "https://t.me/+b".into(),
            owner_key_version: Some(2),
        };
        assert_eq!(InviteSecret::from_bytes(&secret.to_bytes()).unwrap(), secret);
        assert!(!format!("{secret:?}").contains("t.me"));
        let join = JoinSecret {
            link: link(),
            member: MemberKeys {
                key_version: 1,
                sign_priv: vec![1; 32],
                box_priv: vec![2; 32],
            },
            requested: true,
            hellos: vec![4],
        };
        assert_eq!(JoinSecret::from_bytes(&join.to_bytes()).unwrap(), join);
        let share = SpaceKeyShare {
            space_id: "spc".into(),
            epoch: 3,
            sender_user_id: 5,
            shares: BTreeMap::from([(1, (2, vec![9, 9]))]),
        };
        assert_eq!(SpaceKeyShare::parse(&share.to_bytes()).unwrap(), share);
        assert!(SpaceGrantDocument::parse(&share.to_bytes()).is_none());
    }

    #[test]
    fn names_and_colors_are_checked() {
        assert_eq!(valid_space_name("  Familia ").unwrap(), "Familia");
        assert!(valid_space_name(" ").is_err() && valid_space_name("a\nb").is_err());
        assert!(valid_space_color("green").is_ok() && valid_space_color("red").is_err());
    }

    #[test]
    fn creation_ids_are_short_and_plain() {
        let longest = "a".repeat(CREATION_ID_MAX_CHARS);
        for id in ["a", "0b9d2c1e-7f5a-4c1d-9b62-3f4e5d6c7b8a", "Web_1", longest.as_str()] {
            assert_eq!(valid_creation_id(id).unwrap(), id);
        }
        for id in ["", " a", "a b", "ñ", "a/b", format!("{longest}a").as_str()] {
            let error = valid_creation_id(id).unwrap_err();
            assert_eq!(error.code, "validation_failed", "{id}");
            assert_eq!(error.details["field"], "creation_id", "{id}");
        }
    }

    #[test]
    fn an_outcome_only_explains_an_end_like_its_own() {
        let outcome = |result| InviteOutcome {
            result,
            user_id: Some(5),
            readmission: false,
            finished_at: None,
        };
        for &result in InviteResult::ALL {
            let granted = result == InviteResult::Granted;
            assert_eq!(outcome(result).explains(InviteState::Completed), granted, "{result}");
            assert_eq!(outcome(result).explains(InviteState::Revoked), !granted, "{result}");
            assert_eq!(outcome(result).explains(InviteState::Expired), !granted, "{result}");
            assert!(!outcome(result).explains(InviteState::Open), "{result}");
        }
        let text = serde_json::to_string(&outcome(InviteResult::KeysChanged)).unwrap();
        assert!(text.contains(r#""result":"keys_changed""#), "{text}");
        assert_eq!(
            serde_json::from_str::<InviteOutcome>(&text).unwrap(),
            outcome(InviteResult::KeysChanged)
        );
    }
}
