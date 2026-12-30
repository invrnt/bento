//! Likes and comments in a shared space (design `space-reactions-comments.md`).
//!
//! They travel in `.bsoc` documents of the space's Sync channel, never inside a `.bsync` batch: releases that do not
//! know them do not list the suffix at all, while an unknown entity in a batch would make them drop the whole batch.
//! Each row has one writer: a like is keyed by item and person, a comment by its own id and written by its author
//! (a delete also by the organizer). Pure rules; the engine applies them in channel order.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::ids::is_entity_id;
use crate::space_rules::{BatchRefusal, KeysEffect, Registry, signer_key};
use crate::sync::Hlc;
use crate::sync_codec::{b64url_decode, b64url_encode};

pub const SOCIAL_DOCUMENT_KIND: &str = "space-social";
pub const SOCIAL_DOCUMENT_VERSION: i64 = 1;
/// Ops in one `.bsoc` document.
pub const MAX_SOCIAL_OPS: usize = 200;
/// Size of a sealed `.bsoc` document, and of its JSON once inflated.
pub const MAX_SOCIAL_DOCUMENT_BYTES: i64 = 64 * 1024;
/// Characters of a comment, after trimming.
pub const MAX_COMMENT_CHARS: usize = 2_000;
const COMMENT_ID_PREFIX: &str = "cmt_";
/// `cmt_` + 22 base64url characters (16 random bytes).
const COMMENT_ID_RANDOM_CHARS: usize = 22;

/// One change of a person's likes or comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocialOp {
    Like {
        asset_id: String,
        on: bool,
        hlc: String,
    },
    Comment {
        comment_id: String,
        asset_id: String,
        text: String,
        hlc: String,
    },
    CommentEdit {
        comment_id: String,
        text: String,
        hlc: String,
    },
    CommentDelete {
        comment_id: String,
        hlc: String,
    },
}

impl SocialOp {
    pub fn hlc(&self) -> &str {
        match self {
            Self::Like { hlc, .. }
            | Self::Comment { hlc, .. }
            | Self::CommentEdit { hlc, .. }
            | Self::CommentDelete { hlc, .. } => hlc,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Like { asset_id, on, hlc } => json!({"op": "like", "asset_id": asset_id, "on": on, "hlc": hlc}),
            Self::Comment {
                comment_id,
                asset_id,
                text,
                hlc,
            } => json!({"op": "comment", "comment_id": comment_id, "asset_id": asset_id, "text": text, "hlc": hlc}),
            Self::CommentEdit { comment_id, text, hlc } => {
                json!({"op": "comment_edit", "comment_id": comment_id, "text": text, "hlc": hlc})
            }
            Self::CommentDelete { comment_id, hlc } => {
                json!({"op": "comment_delete", "comment_id": comment_id, "hlc": hlc})
            }
        }
    }

    /// `None` for anything that fails the rules of its kind (dropped alone, as a field of a batch is).
    pub fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |key: &str| object.get(key).and_then(Value::as_str);
        let hlc = text("hlc").filter(|hlc| Hlc::parse(hlc).is_ok())?.to_string();
        let asset_id = || text("asset_id").filter(|id| is_entity_id(id)).map(str::to_string);
        let comment_id = || text("comment_id").filter(|id| is_comment_id(id)).map(str::to_string);
        let body = || text("text").and_then(comment_text);
        match text("op")? {
            "like" => Some(Self::Like {
                asset_id: asset_id()?,
                on: object.get("on")?.as_bool()?,
                hlc,
            }),
            "comment" => Some(Self::Comment {
                comment_id: comment_id()?,
                asset_id: asset_id()?,
                text: body()?,
                hlc,
            }),
            "comment_edit" => Some(Self::CommentEdit {
                comment_id: comment_id()?,
                text: body()?,
                hlc,
            }),
            "comment_delete" => Some(Self::CommentDelete {
                comment_id: comment_id()?,
                hlc,
            }),
            _ => None,
        }
    }
}

/// The plaintext of a `.bsoc` document (sealed and signed by its author like a batch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialDocument {
    pub space_id: String,
    pub device_id: String,
    pub ops: Vec<SocialOp>,
}

/// A parsed document and how many of its ops were dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSocialDocument {
    pub document: SocialDocument,
    pub dropped: usize,
}

impl SocialDocument {
    pub fn to_json(&self) -> Value {
        json!({
            "bento": SOCIAL_DOCUMENT_KIND,
            "v": SOCIAL_DOCUMENT_VERSION,
            "space_id": self.space_id,
            "device_id": self.device_id,
            "ops": self.ops.iter().map(SocialOp::to_json).collect::<Vec<_>>(),
        })
    }

    /// `None` when it is not a social document of this version; ops that fail their rules are dropped and counted.
    pub fn parse(value: &Value) -> Option<ParsedSocialDocument> {
        let object: &Map<String, Value> = value.as_object()?;
        if object.get("bento").and_then(Value::as_str) != Some(SOCIAL_DOCUMENT_KIND)
            || object.get("v").and_then(Value::as_i64) != Some(SOCIAL_DOCUMENT_VERSION)
        {
            return None;
        }
        let space_id = object.get("space_id")?.as_str()?.to_string();
        let device_id = object
            .get("device_id")?
            .as_str()
            .filter(|id| id.starts_with("dev_"))?
            .to_string();
        let items = object.get("ops")?.as_array()?;
        if items.len() > MAX_SOCIAL_OPS {
            return None;
        }
        let ops: Vec<SocialOp> = items.iter().filter_map(SocialOp::from_json).collect();
        Some(ParsedSocialDocument {
            dropped: items.len() - ops.len(),
            document: Self {
                space_id,
                device_id,
                ops,
            },
        })
    }
}

/// A comment as a device keeps it (`space_comments`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceComment {
    pub id: String,
    pub asset_id: String,
    pub author_user_id: i64,
    /// `None` once deleted.
    pub text: Option<String>,
    pub created_hlc: String,
    pub edited: bool,
    /// The Sync message that brought it; `None` while it is only in this device's outbox.
    pub message_id: Option<i64>,
    pub deleted_by_user_id: Option<i64>,
}

impl SpaceComment {
    pub fn is_deleted(&self) -> bool {
        self.deleted_by_user_id.is_some()
    }
}

/// What applying the ops of one document did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SocialApplied {
    pub applied: usize,
    /// Ops its signer may not write (`skipped_ops`).
    pub refused: usize,
}

/// `cmt_` + 22 base64url characters.
pub fn is_comment_id(id: &str) -> bool {
    id.strip_prefix(COMMENT_ID_PREFIX).is_some_and(|rest| {
        rest.len() == COMMENT_ID_RANDOM_CHARS
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    })
}

/// A new comment id from 16 random bytes.
pub fn comment_id(random: &[u8; 16]) -> String {
    format!("{COMMENT_ID_PREFIX}{}", b64url_encode(random))
}

/// The text a comment keeps: trimmed, 1 to [`MAX_COMMENT_CHARS`] characters, no control characters but line breaks
/// and tabs. `None` when nothing is left or it is too long.
pub fn comment_text(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_COMMENT_CHARS {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Who may edit a comment: its author only.
pub fn may_edit_comment(author_user_id: i64, signer_user_id: i64) -> bool {
    author_user_id == signer_user_id
}

/// Who may delete a comment: its author or the organizer (decision D-S2).
pub fn may_delete_comment(author_user_id: i64, signer_user_id: i64, owner_user_id: i64) -> bool {
    signer_user_id == author_user_id || signer_user_id == owner_user_id
}

/// Whether a value written at `incoming` replaces one written at `current` (last writer wins by HLC; equal clocks
/// keep what is there, so applying the same op twice changes nothing).
pub fn replaces(current: Option<&str>, incoming: &str) -> bool {
    current.is_none_or(|current| incoming > current)
}

// Signers -------------------------------------------------------------------------------------------------------

/// A member's signing key that a keys message replaced (a re-key or a readmission), kept so that a device reading old
/// `.bsoc` documents out of order (a catch-up) can still check them. Only documents sealed below `until_epoch`, the
/// epoch of the message that replaced it, may use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetiredKey {
    pub sign_pub: Vec<u8>,
    pub until_epoch: i64,
}

/// `{user_id: {key_version: RetiredKey}}` (`space.retired_member_keys`).
pub type RetiredKeys = BTreeMap<i64, BTreeMap<i64, RetiredKey>>;

/// What a keys message about to be applied retires: the keys it replaces, from the registry before it.
pub fn retire_keys(retired: &mut RetiredKeys, registry: &Registry, effect: &KeysEffect) {
    let mut replaced: Vec<i64> = Vec::new();
    if effect.rekey.is_some() {
        replaced.push(effect.sender_user_id);
    }
    if let Some(readmission) = &effect.readmission {
        replaced.push(readmission.user_id);
    }
    for user_id in replaced {
        if let Some(member) = registry.member(user_id) {
            retired.entry(user_id).or_default().insert(
                member.key_version,
                RetiredKey {
                    sign_pub: member.sign_pub.clone(),
                    until_epoch: effect.epoch,
                },
            );
        }
    }
}

pub fn retired_keys_to_json(retired: &RetiredKeys) -> Value {
    let mut people = Map::new();
    for (user_id, versions) in retired {
        let mut by_version = Map::new();
        for (version, key) in versions {
            by_version.insert(
                version.to_string(),
                json!({"sign_pub": b64url_encode(&key.sign_pub), "until_epoch": key.until_epoch}),
            );
        }
        people.insert(user_id.to_string(), Value::Object(by_version));
    }
    Value::Object(people)
}

pub fn retired_keys_from_json(value: &Value) -> RetiredKeys {
    let mut retired = RetiredKeys::new();
    let Some(people) = value.as_object() else {
        return retired;
    };
    for (user_id, versions) in people {
        let (Ok(user_id), Some(versions)) = (user_id.parse::<i64>(), versions.as_object()) else {
            continue;
        };
        for (version, key) in versions {
            let sign_pub = key
                .get("sign_pub")
                .and_then(Value::as_str)
                .and_then(|text| b64url_decode(text).ok());
            let until_epoch = key.get("until_epoch").and_then(Value::as_i64);
            if let (Ok(version), Some(sign_pub), Some(until_epoch)) = (version.parse::<i64>(), sign_pub, until_epoch) {
                retired
                    .entry(user_id)
                    .or_default()
                    .insert(version, RetiredKey { sign_pub, until_epoch });
            }
        }
    }
    retired
}

/// The key a `.bsoc` document signed by `(user_id, key_version)` and sealed at `epoch` must verify with.
///
/// As for a batch, an active member at their current key version. Since a catch-up reads documents long after they
/// were posted, two more cases are taken: a key version the member had before a keys message replaced it, for documents
/// sealed below that message's epoch; and a member removed or gone since (`removed_epochs`: the epoch of the keys
/// message that removed each person), for documents sealed below that epoch, which they never had the key of.
pub fn social_signer_key(
    registry: &Registry,
    user_id: i64,
    key_version: i64,
    epoch: i64,
    retired: &RetiredKeys,
    removed_epochs: &BTreeMap<i64, i64>,
) -> Result<Vec<u8>, BatchRefusal> {
    let refusal = match signer_key(registry, user_id, key_version) {
        Ok(key) => return Ok(key),
        Err(refusal) => refusal,
    };
    let Some(member) = registry.member(user_id) else {
        return Err(refusal);
    };
    if !member.is_active() {
        let before_removal = removed_epochs
            .get(&user_id)
            .is_none_or(|removed_at| epoch < *removed_at);
        if !before_removal {
            return Err(BatchRefusal::MemberRemoved);
        }
        if member.key_version == key_version {
            return Ok(member.sign_pub.clone());
        }
    }
    match retired.get(&user_id).and_then(|versions| versions.get(&key_version)) {
        Some(key) if epoch < key.until_epoch => Ok(key.sign_pub.clone()),
        _ => Err(refusal),
    }
}

/// `{user_id: epoch}` from `space.removed_users`.
pub fn removed_epochs_from_json(value: &Value) -> BTreeMap<i64, i64> {
    value
        .as_object()
        .map(|people| {
            people
                .iter()
                .filter_map(|(user_id, epoch)| Some((user_id.parse().ok()?, epoch.as_i64()?)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hlc(ms: i64) -> String {
        Hlc::new(ms, 0, "dev_a").unwrap().format()
    }

    fn id() -> String {
        comment_id(&[7u8; 16])
    }

    #[test]
    fn ops_round_trip_through_json() {
        let ops = vec![
            SocialOp::Like {
                asset_id: "ast_1".into(),
                on: true,
                hlc: hlc(1),
            },
            SocialOp::Comment {
                comment_id: id(),
                asset_id: "ast_1".into(),
                text: "¡Qué linda!".into(),
                hlc: hlc(2),
            },
            SocialOp::CommentEdit {
                comment_id: id(),
                text: "¡Qué linda foto!".into(),
                hlc: hlc(3),
            },
            SocialOp::CommentDelete {
                comment_id: id(),
                hlc: hlc(4),
            },
        ];
        let document = SocialDocument {
            space_id: "spc_x".into(),
            device_id: "dev_a".into(),
            ops,
        };
        let parsed = SocialDocument::parse(&document.to_json()).unwrap();
        assert_eq!(parsed.dropped, 0);
        assert_eq!(parsed.document, document);
    }

    #[test]
    fn invalid_ops_are_dropped_alone() {
        let value = json!({
            "bento": SOCIAL_DOCUMENT_KIND, "v": 1, "space_id": "spc_x", "device_id": "dev_a",
            "ops": [
                {"op": "like", "asset_id": "ast_1", "on": true, "hlc": hlc(1)},
                {"op": "like", "asset_id": "../etc", "on": true, "hlc": hlc(1)},
                {"op": "like", "asset_id": "ast_1", "on": "yes", "hlc": hlc(1)},
                {"op": "comment", "comment_id": "cmt_short", "asset_id": "ast_1", "text": "hola", "hlc": hlc(1)},
                {"op": "comment", "comment_id": id(), "asset_id": "ast_1", "text": "   ", "hlc": hlc(1)},
                {"op": "comment", "comment_id": id(), "asset_id": "ast_1", "text": "hola", "hlc": "yesterday"},
                {"op": "react", "asset_id": "ast_1", "hlc": hlc(1)},
            ]
        });
        let parsed = SocialDocument::parse(&value).unwrap();
        assert_eq!(parsed.document.ops.len(), 1);
        assert_eq!(parsed.dropped, 6);
    }

    #[test]
    fn other_documents_and_versions_are_not_social_documents() {
        let mut value = SocialDocument {
            space_id: "spc_x".into(),
            device_id: "dev_a".into(),
            ops: Vec::new(),
        }
        .to_json();
        assert!(SocialDocument::parse(&value).is_some());
        value["v"] = json!(2);
        assert!(SocialDocument::parse(&value).is_none());
        value["v"] = json!(1);
        value["bento"] = json!("sync-batch");
        assert!(SocialDocument::parse(&value).is_none());
        let too_many = json!({
            "bento": SOCIAL_DOCUMENT_KIND, "v": 1, "space_id": "spc_x", "device_id": "dev_a",
            "ops": vec![json!({"op": "like", "asset_id": "ast_1", "on": true, "hlc": hlc(1)}); MAX_SOCIAL_OPS + 1],
        });
        assert!(SocialDocument::parse(&too_many).is_none());
    }

    #[test]
    fn comment_text_is_trimmed_and_bounded() {
        assert_eq!(comment_text("  hola\r\nmundo  ").as_deref(), Some("hola\nmundo"));
        assert_eq!(comment_text(""), None);
        assert_eq!(comment_text("\n\t "), None);
        assert_eq!(comment_text("a\u{0007}b"), None);
        assert!(comment_text(&"ñ".repeat(MAX_COMMENT_CHARS)).is_some());
        assert_eq!(comment_text(&"ñ".repeat(MAX_COMMENT_CHARS + 1)), None);
    }

    #[test]
    fn comment_ids_have_one_shape() {
        assert!(is_comment_id(&id()));
        assert!(!is_comment_id("cmt_"));
        assert!(!is_comment_id(&format!("{}!", &id()[..id().len() - 1])));
        assert!(!is_comment_id(&id().replace("cmt_", "ast_")));
    }

    #[test]
    fn only_the_author_edits_and_the_author_or_organizer_deletes() {
        let (author, other, owner) = (7, 8, 1);
        assert!(may_edit_comment(author, author));
        assert!(!may_edit_comment(author, other));
        assert!(!may_edit_comment(author, owner));
        assert!(may_delete_comment(author, author, owner));
        assert!(may_delete_comment(author, owner, owner));
        assert!(!may_delete_comment(author, other, owner));
    }

    #[test]
    fn the_later_clock_wins_and_the_same_op_changes_nothing() {
        assert!(replaces(None, &hlc(1)));
        assert!(replaces(Some(&hlc(1)), &hlc(2)));
        assert!(!replaces(Some(&hlc(2)), &hlc(1)));
        assert!(!replaces(Some(&hlc(2)), &hlc(2)));
    }

    fn registry() -> Registry {
        use crate::space_rules::MemberEntry;
        use crate::spaces::SpaceRole;
        let member = |user_id: i64, version: i64, key: u8, removed: bool| MemberEntry {
            user_id,
            role: if user_id == 1 {
                SpaceRole::Owner
            } else {
                SpaceRole::Member
            },
            sign_pub: vec![key; 32],
            box_pub: vec![key; 32],
            key_version: version,
            removed,
            left: false,
        };
        Registry {
            space_id: "spc_x".into(),
            owner_user_id: 1,
            members: [
                (1, member(1, 1, 1, false)),
                (7, member(7, 2, 7, false)),
                (8, member(8, 1, 8, true)),
            ]
            .into(),
            owner_keys: BTreeMap::new(),
        }
    }

    #[test]
    fn old_keys_and_removed_members_count_only_below_the_epoch_that_ended_them() {
        let registry = registry();
        let mut retired = RetiredKeys::new();
        retired.entry(7).or_default().insert(
            1,
            RetiredKey {
                sign_pub: vec![9; 32],
                until_epoch: 4,
            },
        );
        let retired = retired_keys_from_json(&retired_keys_to_json(&retired));
        let removed: BTreeMap<i64, i64> = removed_epochs_from_json(&json!({"8": 5}));
        let key = |user_id, version, epoch| social_signer_key(&registry, user_id, version, epoch, &retired, &removed);
        assert_eq!(key(7, 2, 9), Ok(vec![7; 32]));
        assert_eq!(key(7, 1, 3), Ok(vec![9; 32]));
        assert_eq!(key(7, 1, 4), Err(BatchRefusal::KeyVersion));
        assert_eq!(key(8, 1, 4), Ok(vec![8; 32]));
        assert_eq!(key(8, 1, 5), Err(BatchRefusal::MemberRemoved));
        assert_eq!(key(9, 1, 1), Err(BatchRefusal::MemberUnknown));
    }
}
