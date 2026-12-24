//! Pure functions over one chat's JSON payload: legacy upgrade, per-viewer views and the permission rules.
//!
//! Chat payload (`chats/<dir>/chat.json`):
//!
//! ```text
//! {"id", "kind", "title", "about", "broadcast", "pinned_message_id", "next_message_id", "deleted",
//!  "messages": [{"id", "date", "text", "media", "from_id", "reactions": {"<user_id>": emoji}, "edit_date"}],
//!  "members": {"<user_id>": {"role", "rights", "date", "inviter_id", "promoted_by"}},
//!  "banned": {"<user_id>": {"date", "by", "until"?}}, "views": {"<user_id>": {"muted", "archived"}},
//!  "invites": {"<hash>": {...}}, "requests": {"<user_id>": {"date", "invite_hash", "about"}},
//!  "importers": [{"user_id", "date", "invite_hash", "approved_by"}]}
//! ```
//!
//! Payloads written by the single-account simulator (no `members`) are upgraded on read; the upgrade is
//! deterministic, so readers never need to write.

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::telegram::{TelegramChatKind, TelegramMediaKind};

use super::model::{
    CHANNEL_PRIVATE, CHAT_WRITE_FORBIDDEN, ChatRole, FakeAdminRights, FakeChat, FakeMedia, FakeMessage, missing_remote,
    telegram_error, truthy,
};
use super::people::{DEFAULT_USER_ID, EXTERNAL_CREATOR_ID};

/// One chat's JSON payload.
pub type Payload = Map<String, Value>;

const EPOCH_TEXT: &str = "2026-01-01T00:00:00+00:00";

// JSON helpers ---------------------------------------------------------------------------------------------------

/// `int(value)` of a JSON value (numbers, numeric strings, booleans); 0 otherwise.
pub fn json_int(value: &Value) -> i64 {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|item| item as i64))
            .unwrap_or(0),
        Value::String(text) => text.trim().parse().unwrap_or(0),
        Value::Bool(flag) => i64::from(*flag),
        _ => 0,
    }
}

/// `int(value)` unless the value is missing or null.
pub fn json_opt_int(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => None,
        Some(other) => Some(json_int(other)),
    }
}

/// `str(value)` unless the value is missing or null.
pub fn json_opt_str(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => Some(other.to_string()),
    }
}

/// `str(value)`; missing and null become "".
pub fn json_str(value: Option<&Value>) -> String {
    json_opt_str(value).unwrap_or_default()
}

/// The object under `key`, created (or replaced when it is not an object) as needed.
pub fn object_mut<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = map.entry(key.to_owned()).or_insert_with(|| Value::Object(Map::new()));
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    match slot {
        Value::Object(inner) => inner,
        _ => unreachable!("slot was just made an object"),
    }
}

/// The array under `key`, created (or replaced when it is not an array) as needed.
pub fn array_mut<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let slot = map.entry(key.to_owned()).or_insert_with(|| Value::Array(Vec::new()));
    if !slot.is_array() {
        *slot = Value::Array(Vec::new());
    }
    match slot {
        Value::Array(inner) => inner,
        _ => unreachable!("slot was just made an array"),
    }
}

/// The object under `key`, if any.
pub fn object<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    map.get(key).and_then(Value::as_object)
}

/// The array under `key`, or an empty slice.
pub fn array<'a>(map: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    map.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn len_of(map: &Map<String, Value>, key: &str) -> i64 {
    object(map, key).map(|inner| inner.len() as i64).unwrap_or(0)
}

/// ISO-8601 of a UTC datetime (`…+00:00`, microseconds only when non-zero).
pub fn isoformat(value: &DateTime<Utc>) -> String {
    let micros = value.nanosecond() / 1_000 % 1_000_000;
    if micros == 0 {
        format!("{}+00:00", value.format("%Y-%m-%dT%H:%M:%S"))
    } else {
        format!("{}.{micros:06}+00:00", value.format("%Y-%m-%dT%H:%M:%S"))
    }
}

/// `datetime.fromisoformat`, naive values read as UTC. Unparseable text reads as the Unix epoch.
pub fn parse_date(value: &str) -> DateTime<Utc> {
    try_parse_date(value).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

pub fn try_parse_date(value: &str) -> Option<DateTime<Utc>> {
    let text = value.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M%:z",
    ] {
        if let Ok(parsed) = DateTime::parse_from_str(text, format) {
            return Some(parsed.with_timezone(&Utc));
        }
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
            return Some(Utc.from_utc_datetime(&parsed));
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|naive| Utc.from_utc_datetime(&naive))
}

/// `parse_date` of a JSON value.
pub fn date_of(value: Option<&Value>) -> DateTime<Utc> {
    parse_date(value.and_then(Value::as_str).unwrap_or(""))
}

pub fn chat_kind(payload: &Payload) -> TelegramChatKind {
    payload
        .get("kind")
        .and_then(Value::as_str)
        .and_then(|kind| kind.parse::<TelegramChatKind>().ok())
        .unwrap_or(TelegramChatKind::Group)
}

// Construction ---------------------------------------------------------------------------------------------------

/// A new chat: `owner` is the creator; `members` add other accounts (and override the owner's role).
pub fn new_chat(
    chat_id: i64,
    kind: TelegramChatKind,
    title: &str,
    about: &str,
    owner: i64,
    members: &[(i64, ChatRole)],
    date: Option<DateTime<Utc>>,
) -> Payload {
    let joined = isoformat(&date.unwrap_or_else(Utc::now));
    let mut roster = Map::new();
    roster.insert(
        owner.to_string(),
        Value::Object(member_record(ChatRole::Creator, &joined, None, None, None)),
    );
    for (user_id, role) in members {
        roster.insert(
            user_id.to_string(),
            Value::Object(member_record(*role, &joined, None, None, None)),
        );
    }
    let mut payload = Map::new();
    payload.insert("id".to_owned(), Value::from(chat_id));
    payload.insert("kind".to_owned(), Value::from(kind.as_str()));
    payload.insert("title".to_owned(), Value::from(title));
    payload.insert("about".to_owned(), Value::from(about));
    payload.insert("broadcast".to_owned(), Value::Bool(kind == TelegramChatKind::Channel));
    payload.insert("pinned_message_id".to_owned(), Value::Null);
    payload.insert("next_message_id".to_owned(), Value::from(1));
    payload.insert("deleted".to_owned(), Value::Bool(false));
    payload.insert("messages".to_owned(), Value::Array(Vec::new()));
    payload.insert("members".to_owned(), Value::Object(roster));
    payload.insert("banned".to_owned(), Value::Object(Map::new()));
    payload.insert("views".to_owned(), Value::Object(Map::new()));
    payload.insert("invites".to_owned(), Value::Object(Map::new()));
    payload.insert("requests".to_owned(), Value::Object(Map::new()));
    payload.insert("importers".to_owned(), Value::Array(Vec::new()));
    payload
}

pub fn member_record(
    role: ChatRole,
    date: &str,
    rights: Option<&FakeAdminRights>,
    inviter_id: Option<i64>,
    promoted_by: Option<i64>,
) -> Map<String, Value> {
    let mut record = Map::new();
    record.insert("role".to_owned(), Value::from(role.as_str()));
    record.insert(
        "rights".to_owned(),
        rights.map(|item| Value::Object(item.to_json())).unwrap_or(Value::Null),
    );
    record.insert("date".to_owned(), Value::from(date));
    record.insert(
        "inviter_id".to_owned(),
        inviter_id.map(Value::from).unwrap_or(Value::Null),
    );
    record.insert(
        "promoted_by".to_owned(),
        promoted_by.map(Value::from).unwrap_or(Value::Null),
    );
    record
}

/// Single-account payloads get the default account as member (creator when `creator` was set).
pub fn upgrade_chat(mut payload: Payload) -> Payload {
    if payload.contains_key("members") {
        return payload;
    }
    let kind = chat_kind(&payload);
    let creator = payload.remove("creator").map(|value| truthy(&value)).unwrap_or(false);
    let date = array(&payload, "messages")
        .first()
        .and_then(|message| message.get("date"))
        .and_then(Value::as_str)
        .unwrap_or(EPOCH_TEXT)
        .to_owned();
    let mut members = Map::new();
    if kind == TelegramChatKind::Channel && !creator {
        members.insert(
            EXTERNAL_CREATOR_ID.to_string(),
            Value::Object(member_record(ChatRole::Creator, &date, None, None, None)),
        );
        members.insert(
            DEFAULT_USER_ID.to_string(),
            Value::Object(member_record(ChatRole::Subscriber, &date, None, None, None)),
        );
    } else if kind == TelegramChatKind::Group && !creator {
        members.insert(
            DEFAULT_USER_ID.to_string(),
            Value::Object(member_record(ChatRole::Subscriber, &date, None, None, None)),
        );
    } else {
        members.insert(
            DEFAULT_USER_ID.to_string(),
            Value::Object(member_record(ChatRole::Creator, &date, None, None, None)),
        );
    }
    payload.insert("members".to_owned(), Value::Object(members));
    payload.insert("broadcast".to_owned(), Value::Bool(kind == TelegramChatKind::Channel));
    payload.insert("deleted".to_owned(), Value::Bool(false));
    let muted = payload.remove("muted").map(|value| truthy(&value)).unwrap_or(false);
    let archived = payload.remove("archived").map(|value| truthy(&value)).unwrap_or(false);
    let mut view = Map::new();
    view.insert("muted".to_owned(), Value::Bool(muted));
    view.insert("archived".to_owned(), Value::Bool(archived));
    let mut views = Map::new();
    views.insert(DEFAULT_USER_ID.to_string(), Value::Object(view));
    payload.insert("views".to_owned(), Value::Object(views));
    for key in ["banned", "invites", "requests"] {
        payload.entry(key).or_insert_with(|| Value::Object(Map::new()));
    }
    payload.entry("importers").or_insert_with(|| Value::Array(Vec::new()));
    for message in array_mut(&mut payload, "messages").iter_mut() {
        if let Value::Object(record) = message {
            record.entry("from_id").or_insert(Value::from(DEFAULT_USER_ID));
            if let Some(Value::Array(reactions)) = record.get("reactions") {
                let upgraded = legacy_reactions(reactions);
                record.insert("reactions".to_owned(), Value::Object(upgraded));
            }
        }
    }
    payload
}

fn legacy_reactions(reactions: &[Value]) -> Map<String, Value> {
    let mut upgraded = Map::new();
    if let Some(last) = reactions.last() {
        upgraded.insert(DEFAULT_USER_ID.to_string(), last.clone());
    }
    upgraded
}

/// Whether `user_id` is banned at `now`.
pub(crate) fn is_banned(payload: &Payload, user_id: i64, now: DateTime<Utc>) -> bool {
    let ban = object(payload, "banned").and_then(|banned| banned.get(&user_id.to_string()));
    ban.is_some_and(|ban| match ban.get("until").and_then(Value::as_str) {
        Some(until) => parse_date(until) > now,
        None => true,
    })
}

// Roles and rights -----------------------------------------------------------------------------------------------

pub fn member(payload: &Payload, user_id: i64) -> Option<&Map<String, Value>> {
    object(payload, "members")
        .and_then(|members| members.get(&user_id.to_string()))
        .and_then(Value::as_object)
}

pub fn role_of(payload: &Payload, user_id: i64) -> Option<ChatRole> {
    member(payload, user_id)
        .and_then(|record| record.get("role"))
        .and_then(Value::as_str)
        .and_then(|role| role.parse().ok())
}

/// Full rights for the creator, the granted ones for an admin, None otherwise.
pub fn rights_of(payload: &Payload, user_id: i64) -> Option<FakeAdminRights> {
    let record = member(payload, user_id)?;
    match record.get("role").and_then(Value::as_str) {
        Some("creator") => Some(FakeAdminRights::full()),
        Some("admin") => Some(FakeAdminRights::from_json(record.get("rights"))),
        _ => None,
    }
}

pub fn has_right(payload: &Payload, user_id: i64, right: &str) -> bool {
    rights_of(payload, user_id).is_some_and(|rights| rights.get(right))
}

pub fn is_broadcast(payload: &Payload) -> bool {
    payload.get("broadcast").is_some_and(truthy)
}

pub fn is_deleted(payload: &Payload) -> bool {
    payload.get("deleted").is_some_and(truthy)
}

/// The payload when `user_id` may read the chat; deleted chats and non-members get `CHANNEL_PRIVATE`.
pub fn require_visible(payload: Option<Payload>, user_id: i64) -> Result<Payload, DomainError> {
    let payload = payload.ok_or_else(missing_remote)?;
    if is_deleted(&payload) || member(&payload, user_id).is_none() {
        return Err(telegram_error(CHANNEL_PRIVATE));
    }
    Ok(payload)
}

pub fn can_post(payload: &Payload, user_id: i64) -> bool {
    if member(payload, user_id).is_none() {
        return false;
    }
    if is_broadcast(payload) {
        has_right(payload, user_id, "post")
    } else {
        true
    }
}

pub fn require_post(payload: &Payload, user_id: i64) -> Result<(), DomainError> {
    if can_post(payload, user_id) {
        Ok(())
    } else {
        Err(telegram_error(CHAT_WRITE_FORBIDDEN))
    }
}

/// Broadcast channels: the creator or `edit`. Groups: `pin`. Private chats: anyone in them.
pub fn can_pin(payload: &Payload, user_id: i64) -> bool {
    match chat_kind(payload) {
        TelegramChatKind::Saved | TelegramChatKind::User => member(payload, user_id).is_some(),
        _ if is_broadcast(payload) => has_right(payload, user_id, "edit"),
        _ => has_right(payload, user_id, "pin"),
    }
}

fn author_of(message: &Map<String, Value>) -> i64 {
    json_opt_int(message.get("from_id")).unwrap_or(0)
}

pub fn can_edit_message(payload: &Payload, user_id: i64, message: &Map<String, Value>) -> bool {
    if author_of(message) == user_id {
        return can_post(payload, user_id);
    }
    is_broadcast(payload) && has_right(payload, user_id, "edit")
}

pub fn can_delete_message(payload: &Payload, user_id: i64, message: &Map<String, Value>) -> bool {
    match chat_kind(payload) {
        TelegramChatKind::Saved | TelegramChatKind::User => return member(payload, user_id).is_some(),
        _ => {}
    }
    if author_of(message) == user_id {
        return can_post(payload, user_id);
    }
    has_right(payload, user_id, "delete")
}

pub fn can_invite(payload: &Payload, user_id: i64) -> bool {
    has_right(payload, user_id, "invite")
}

// Views ----------------------------------------------------------------------------------------------------------

pub fn chat_view(payload: &Payload, viewer: i64) -> FakeChat {
    let role = role_of(payload, viewer);
    let empty = Map::new();
    let view = object(payload, "views")
        .and_then(|views| views.get(&viewer.to_string()))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let messages = array(payload, "messages");
    FakeChat {
        id: json_int(payload.get("id").unwrap_or(&Value::Null)),
        kind: chat_kind(payload),
        title: json_str(payload.get("title")),
        about: json_str(payload.get("about")),
        creator: role == Some(ChatRole::Creator),
        pinned_message_id: json_opt_int(payload.get("pinned_message_id")),
        muted: view.get("muted").is_some_and(truthy),
        archived: view.get("archived").is_some_and(truthy),
        last_message_id: payload.get("next_message_id").map(json_int).unwrap_or(1) - 1,
        last_message_at: messages.last().map(|message| date_of(message.get("date"))),
        broadcast: is_broadcast(payload),
        role,
        admin_rights: if matches!(role, Some(ChatRole::Creator | ChatRole::Admin)) {
            rights_of(payload, viewer)
        } else {
            None
        },
        participants_count: len_of(payload, "members"),
        pending_join_requests: if can_invite(payload, viewer) {
            len_of(payload, "requests")
        } else {
            0
        },
    }
}

pub fn message_view(payload: &Map<String, Value>) -> FakeMessage {
    let reactions = match payload.get("reactions") {
        Some(Value::Object(map)) => map.clone(),
        // Not upgraded yet (only while a legacy chat is being read).
        Some(Value::Array(items)) => legacy_reactions(items),
        _ => Map::new(),
    };
    let pairs: Vec<(i64, String)> = reactions
        .iter()
        .map(|(user_id, emoji)| (user_id.trim().parse().unwrap_or(0), json_str(Some(emoji))))
        .collect();
    let media = payload
        .get("media")
        .and_then(Value::as_object)
        .map(|attached| FakeMedia {
            kind: attached
                .get("kind")
                .and_then(Value::as_str)
                .and_then(|kind| kind.parse::<TelegramMediaKind>().ok())
                .unwrap_or(TelegramMediaKind::Document),
            filename: json_str(attached.get("filename")),
            mime_type: json_str(attached.get("mime_type")),
            size_bytes: attached.get("size_bytes").map(json_int).unwrap_or(0),
        });
    let edit_date = match payload.get("edit_date") {
        Some(Value::String(text)) if !text.is_empty() => Some(parse_date(text)),
        _ => None,
    };
    FakeMessage {
        id: payload.get("id").map(json_int).unwrap_or(0),
        date: date_of(payload.get("date")),
        text: json_opt_str(payload.get("text")),
        media,
        reactions: pairs.iter().map(|(_, emoji)| emoji.clone()).collect(),
        edit_date,
        from_id: json_opt_int(payload.get("from_id")),
        user_reactions: pairs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isoformat_keeps_the_offset_and_microseconds() {
        let date = Utc.with_ymd_and_hms(2026, 9, 1, 10, 0, 0).unwrap();
        assert_eq!(isoformat(&date), "2026-09-01T10:00:00+00:00");
        let precise = DateTime::<Utc>::from_timestamp_micros(1_790_000_000_123_456).unwrap();
        assert!(isoformat(&precise).ends_with(".123456+00:00"));
        assert_eq!(parse_date(&isoformat(&precise)), precise);
        assert_eq!(parse_date("2026-09-01T10:00:00"), date);
        assert_eq!(parse_date("2026-09-01T12:00:00+02:00"), date);
        assert_eq!(parse_date("2026-09-01T10:00:00Z"), date);
    }

    #[test]
    fn legacy_payloads_are_upgraded_deterministically() {
        let legacy: Payload = serde_json::from_str(
            r#"{"id": -1001000000001, "kind": "channel", "title": "Bento · Sync", "about": "", "creator": false,
                "muted": true, "next_message_id": 2,
                "messages": [{"id": 1, "date": "2026-02-01T00:00:00+00:00", "text": "hola", "media": null,
                              "reactions": ["👍", "❤"]}]}"#,
        )
        .unwrap();
        let upgraded = upgrade_chat(legacy.clone());
        assert_eq!(upgraded, upgrade_chat(legacy));
        assert_eq!(role_of(&upgraded, DEFAULT_USER_ID), Some(ChatRole::Subscriber));
        assert_eq!(role_of(&upgraded, EXTERNAL_CREATOR_ID), Some(ChatRole::Creator));
        let view = chat_view(&upgraded, DEFAULT_USER_ID);
        assert!(view.muted && view.broadcast && !view.creator);
        assert_eq!(view.last_message_id, 1);
        let message = message_view(array(&upgraded, "messages")[0].as_object().unwrap());
        assert_eq!(message.from_id, Some(DEFAULT_USER_ID));
        assert_eq!(message.user_reactions, vec![(DEFAULT_USER_ID, "❤".to_owned())]);
        assert!(!can_post(&upgraded, DEFAULT_USER_ID));
    }

    #[test]
    fn private_chats_allow_their_member_everything() {
        let payload = new_chat(42, TelegramChatKind::Saved, "Saved Messages", "", 42, &[], None);
        let mut message = Map::new();
        message.insert("from_id".to_owned(), Value::from(7));
        assert!(can_pin(&payload, 42));
        assert!(can_delete_message(&payload, 42, &message));
        assert!(!can_pin(&payload, 7));
        assert!(require_visible(Some(payload.clone()), 7).is_err());
        assert!(require_visible(None, 42).is_err());
    }
}
