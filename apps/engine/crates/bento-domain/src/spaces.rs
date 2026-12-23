//! Library spaces (architecture `shared-spaces.md`): the personal space and, later, shared spaces.
//!
//! Stage 32 only mounts the personal space (`personal`): every vault-scoped table row and sync state key carries a
//! `space_id`, and every `space` parameter accepts only `personal`. Not to be confused with embedding spaces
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

/// The space a request addresses. Empty means the personal space; `all` only where the route allows it.
///
/// Only the personal space exists until shared spaces ship (contract § 1): any other id is `space_not_found`.
pub fn resolve_space(value: Option<&str>, allow_all: bool) -> Result<String, DomainError> {
    let trimmed = crate::search_terms::strip_ws(value.unwrap_or(""));
    let space_id = if trimmed.is_empty() { PERSONAL_SPACE_ID } else { trimmed };
    if space_id == PERSONAL_SPACE_ID || (allow_all && space_id == ALL_SPACES) {
        return Ok(space_id.to_string());
    }
    Err(DomainError::space_not_found(space_id))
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
