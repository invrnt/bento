//! Library spaces (architecture `shared-spaces.md`): the personal space (`personal`) and the shared ones.
//!
//! Every vault-scoped table row and sync state key carries a `space_id`. Not to be confused with embedding spaces
//! (`domain/smart_search.rs`), which reuse the word for vector indexes.

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::str_enum;

/// Local id of this person's own vault, the space every existing row belongs to.
pub const PERSONAL_SPACE_ID: &str = "personal";
/// `space` value of the routes that may search every mounted space (`GET /search`, `GET /activity`).
pub const ALL_SPACES: &str = "all";
/// Key of the space in job payloads; jobs queued before 0015 have none and belong to the personal space.
pub const SPACE_ID_PARAM: &str = "space_id";

pub const MAX_SHARED_SPACES: i64 = 4;
pub const MAX_SPACE_MEMBERS: i64 = 10;
pub const MAX_OPEN_INVITES: i64 = 20;
pub const INVITE_LIFETIME_DAYS: i64 = 7;
pub const SPACE_NAME_MAX_CHARS: usize = 40;

pub const SPACE_NOT_FOUND: &str = "space_not_found";
pub const SPACE_NOT_READY: &str = "space_not_ready";
pub const SPACE_MISMATCH: &str = "space_mismatch";

str_enum! {
    pub enum SpaceKind {
        Personal = "personal",
        Shared = "shared",
    }
}

str_enum! {
    pub enum SpaceRole {
        Owner = "owner",
        Member = "member",
    }
}

str_enum! {
    pub enum SpaceState {
        Active = "active",
        Bootstrapping = "bootstrapping",
        Left = "left",
        Removed = "removed",
        Closed = "closed",
    }
}

/// A mounted space as this device knows it (the `spaces` row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceInfo {
    pub space_id: String,
    pub kind: SpaceKind,
    pub role: SpaceRole,
    pub state: SpaceState,
    pub name: Option<String>,
    pub color: Option<String>,
}

impl SpaceInfo {
    pub fn new(space_id: impl Into<String>, kind: SpaceKind, role: SpaceRole) -> Self {
        Self {
            space_id: space_id.into(),
            kind,
            role,
            state: SpaceState::Active,
            name: None,
            color: None,
        }
    }
}

/// A `spaces` row (contract § 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceRow {
    pub space_id: String,
    pub kind: SpaceKind,
    pub name: Option<String>,
    pub color: Option<String>,
    pub role: SpaceRole,
    pub owner_user_id: Option<i64>,
    pub files_channel_id: Option<i64>,
    pub sync_channel_id: Option<i64>,
    pub state: SpaceState,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub joined_at: Option<chrono::DateTime<chrono::Utc>>,
    pub ended_at: Option<chrono::DateTime<chrono::Utc>>,
    pub notify: bool,
}

impl SpaceRow {
    pub fn info(&self) -> SpaceInfo {
        SpaceInfo {
            space_id: self.space_id.clone(),
            kind: self.kind,
            role: self.role,
            state: self.state,
            name: self.name.clone(),
            color: self.color.clone(),
        }
    }
}

str_enum! {
    /// Why a shared space was unmounted (`space_membership.left_reason`, `spaces.state`).
    pub enum SpaceEndReason {
        Left = "left",
        Removed = "removed",
        Closed = "closed",
    }
}

/// Everything a device needs to mount a shared space (from an invitation grant, or this person's
/// `space_membership` synced from another of their devices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceGrant {
    pub space_id: String,
    pub files_channel_id: i64,
    pub sync_channel_id: i64,
    pub keyring: crate::security::VaultKeyring,
    /// This person's Telegram user id and member keys.
    pub user_id: i64,
    pub member: crate::space_membership::MemberKeys,
    pub role: SpaceRole,
    pub name: Option<String>,
    pub color: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub joined_at: chrono::DateTime<chrono::Utc>,
    pub owner: crate::space_membership::OwnerKeys,
}

/// Prefix of shared space ids (`spc_` + 22 base64url characters of 16 random bytes).
pub const SHARED_SPACE_PREFIX: &str = "spc_";

/// A well-formed shared space id.
pub fn is_shared_space_id(value: &str) -> bool {
    value.strip_prefix(SHARED_SPACE_PREFIX).is_some_and(|rest| {
        rest.len() == 22
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// Key of the owner key anchor (`OwnerKeys` JSON) in `space_sync_state` of a shared space.
pub const OWNER_KEYS_STATE: &str = "owner.keys";

pub static PERSONAL_SPACE: Lazy<SpaceInfo> =
    Lazy::new(|| SpaceInfo::new(PERSONAL_SPACE_ID, SpaceKind::Personal, SpaceRole::Owner));

fn details(pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), Value::from(*value)))
        .collect()
}

impl DomainError {
    /// The space does not exist.
    pub fn space_not_found(space_id: &str) -> Self {
        DomainError {
            code: SPACE_NOT_FOUND.into(),
            message: "Space not found".into(),
            details: details(&[("space_id", space_id)]),
        }
    }

    /// The space is not ready.
    pub fn space_not_ready(space_id: &str) -> Self {
        DomainError {
            code: SPACE_NOT_READY.into(),
            message: "Space is not ready on this device".into(),
            details: details(&[("space_id", space_id)]),
        }
    }

    /// A request mixes two spaces (a parent of another space, a move across spaces).
    pub fn space_mismatch(space_id: &str, other_space_id: &str) -> Self {
        DomainError {
            code: SPACE_MISMATCH.into(),
            message: "The item belongs to another space".into(),
            details: details(&[("space_id", space_id), ("parent_space_id", other_space_id)]),
        }
    }
}

/// The space of a request that only takes the personal one (backup sources, until Stage 36b): any other id is
/// `space_not_found`. Every other route asks the application's `SpaceAccess`.
pub fn resolve_space(value: Option<&str>, allow_all: bool) -> Result<String, DomainError> {
    let trimmed = crate::search_terms::strip_ws(value.unwrap_or(""));
    let space_id = if trimmed.is_empty() { PERSONAL_SPACE_ID } else { trimmed };
    if space_id == PERSONAL_SPACE_ID || (allow_all && space_id == ALL_SPACES) {
        return Ok(space_id.to_string());
    }
    Err(DomainError::space_not_found(space_id))
}

/// What a listing or search reads: one mounted space, or every mounted space (`all`).
///
/// `spaces` holds the resolved ids, never the word `all`, so a query built from a scope cannot show a space this
/// device does not have mounted. The default is the personal space.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpaceScope {
    id: String,
    spaces: Vec<String>,
}

impl Default for SpaceScope {
    fn default() -> Self {
        Self::one(PERSONAL_SPACE_ID)
    }
}

impl SpaceScope {
    pub fn one(space_id: impl Into<String>) -> Self {
        let id = space_id.into();
        Self {
            spaces: vec![id.clone()],
            id,
        }
    }

    /// Every mounted space: the personal one plus `shared`. Without shared spaces this is the personal scope, so
    /// `all` and `personal` give the same answer (and the same cursors) while the feature is off.
    pub fn all(shared: impl IntoIterator<Item = String>) -> Self {
        let mut spaces = vec![PERSONAL_SPACE_ID.to_string()];
        for space_id in shared {
            if !spaces.contains(&space_id) {
                spaces.push(space_id);
            }
        }
        if spaces.len() == 1 {
            return Self::default();
        }
        Self {
            id: ALL_SPACES.to_string(),
            spaces,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn spaces(&self) -> &[String] {
        &self.spaces
    }

    /// The only space of the scope; `None` when it spans several.
    pub fn single(&self) -> Option<&str> {
        match self.spaces.as_slice() {
            [space_id] => Some(space_id),
            _ => None,
        }
    }

    pub fn is_personal(&self) -> bool {
        self.single() == Some(PERSONAL_SPACE_ID)
    }

    pub fn includes(&self, space_id: &str) -> bool {
        self.spaces.iter().any(|item| item == space_id)
    }

    /// A page cursor that only works in this scope. Personal cursors stay what they always were.
    pub fn seal_cursor(&self, cursor: Option<String>) -> Option<String> {
        if self.is_personal() {
            return cursor;
        }
        cursor.map(|cursor| format!("{}{CURSOR_SEPARATOR}{cursor}", self.id))
    }

    /// The inner cursor of [`SpaceScope::seal_cursor`]; one minted for another scope is `validation_failed`.
    pub fn open_cursor<'a>(&self, cursor: Option<&'a str>) -> Result<Option<&'a str>, DomainError> {
        let Some(raw) = cursor else {
            return Ok(None);
        };
        let tagged = raw
            .split_once(CURSOR_SEPARATOR)
            .filter(|(id, _)| *id == ALL_SPACES || id.starts_with(SHARED_SPACE_PREFIX));
        match tagged {
            Some((id, inner)) if id == self.id => Ok(Some(inner)),
            None if self.is_personal() || raw.is_empty() => Ok(Some(raw)),
            _ => Err(DomainError::validation_failed(
                "The cursor belongs to another space",
                Some(details(&[("cursor", raw), ("space", self.id.as_str())])),
            )),
        }
    }
}

/// Between the scope and the inner cursor; no cursor format of the listings starts with a space id and a tilde.
const CURSOR_SEPARATOR: char = '~';

/// `Err(space_mismatch)` unless both ids are the same space.
pub fn require_same_space(space_id: &str, other_space_id: &str) -> Result<(), DomainError> {
    if space_id == other_space_id {
        return Ok(());
    }
    Err(DomainError::space_mismatch(space_id, other_space_id))
}

/// A member of a shared space as listings name them (`added_by`, `deleted_by`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpacePerson {
    pub user_id: i64,
    /// `None` when this device has not received the member's name yet.
    pub name: Option<String>,
}

/// The space a job acts in; jobs queued before migration 0015 carry none and belong to `personal`.
pub fn job_space_id(payload: Option<&Map<String, Value>>) -> String {
    match payload.and_then(|payload| payload.get(SPACE_ID_PARAM)) {
        Some(Value::String(value)) if !value.is_empty() => value.clone(),
        _ => PERSONAL_SPACE_ID.to_string(),
    }
}

/// A job payload that names its space.
pub fn with_space(payload: &Map<String, Value>, space_id: &str) -> Map<String, Value> {
    let mut out = payload.clone();
    out.insert(SPACE_ID_PARAM.to_string(), Value::from(space_id));
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_the_personal_space_resolves() {
        assert_eq!(resolve_space(None, false).unwrap(), "personal");
        assert_eq!(resolve_space(Some("  "), false).unwrap(), "personal");
        assert_eq!(resolve_space(Some("all"), true).unwrap(), "all");
        let error = resolve_space(Some("all"), false).unwrap_err();
        assert_eq!(error.code, SPACE_NOT_FOUND);
        assert_eq!(error.details.get("space_id"), Some(&json!("all")));
        assert_eq!(resolve_space(Some("spc_x"), true).unwrap_err().code, SPACE_NOT_FOUND);
    }

    #[test]
    fn scopes_hold_mounted_spaces_only() {
        assert!(SpaceScope::default().is_personal());
        assert_eq!(SpaceScope::all(Vec::new()), SpaceScope::default());
        let all = SpaceScope::all(["spc_a".to_string(), "spc_b".to_string(), "spc_a".to_string()]);
        assert_eq!(all.id(), "all");
        assert_eq!(all.spaces(), ["personal", "spc_a", "spc_b"]);
        assert_eq!(all.single(), None);
        assert!(all.includes("spc_b") && !all.includes("all"));
        assert_eq!(SpaceScope::one("spc_a").single(), Some("spc_a"));
    }

    #[test]
    fn cursors_only_work_in_the_scope_that_made_them() {
        let personal = SpaceScope::default();
        let family = SpaceScope::one("spc_a");
        let all = SpaceScope::all(["spc_a".to_string()]);
        assert_eq!(personal.seal_cursor(Some("50".into())).as_deref(), Some("50"));
        assert_eq!(personal.open_cursor(Some("50")).unwrap(), Some("50"));
        assert_eq!(personal.open_cursor(None).unwrap(), None);
        assert_eq!(family.seal_cursor(None), None);

        let sealed = family.seal_cursor(Some("50".into())).unwrap();
        assert_eq!(family.open_cursor(Some(&sealed)).unwrap(), Some("50"));
        for (scope, cursor) in [
            (&personal, sealed.as_str()),
            (&all, sealed.as_str()),
            (&SpaceScope::one("spc_b"), sealed.as_str()),
            (&family, "50"),
            (&personal, "all~50"),
        ] {
            assert_eq!(scope.open_cursor(Some(cursor)).unwrap_err().code, "validation_failed");
        }
    }

    #[test]
    fn mixing_spaces_is_a_mismatch() {
        assert!(require_same_space("personal", "personal").is_ok());
        let error = require_same_space("personal", "spc_a").unwrap_err();
        assert_eq!(error.code, SPACE_MISMATCH);
    }

    #[test]
    fn job_payloads_name_their_space() {
        assert_eq!(job_space_id(None), "personal");
        let legacy = json!({"asset_id": "a"}).as_object().cloned().unwrap();
        assert_eq!(job_space_id(Some(&legacy)), "personal");
        let tagged = with_space(&legacy, "spc_1");
        assert_eq!(job_space_id(Some(&tagged)), "spc_1");
        assert_eq!(tagged.get("asset_id"), Some(&json!("a")));
        let odd = json!({"space_id": 3}).as_object().cloned().unwrap();
        assert_eq!(job_space_id(Some(&odd)), "personal");
        assert_eq!(PERSONAL_SPACE.kind, SpaceKind::Personal);
    }
}
