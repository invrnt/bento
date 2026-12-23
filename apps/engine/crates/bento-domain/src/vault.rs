//! Also holds the canonical JSON writer (`json_dumps`, `canonical_json`) and ISO-8601 helpers
//! (`isoformat`, `parse_aware_isoformat`) that keep MAC-covered bytes identical to what earlier Bento versions signed.

use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::search_terms::{strip_ws, text_lines};
use crate::security::RecoveryWrap;
use crate::str_enum;
use crate::sync_codec::{coerce_int, display_str, eq_int, float_repr};

pub const VAULT_HEADER_MARKER: &str = "vault-header";
pub const VAULT_HEADER_VERSION: i64 = 1;
pub const CHANNEL_TITLES: &[(VaultChannelRole, &str)] = &[
    (VaultChannelRole::Files, "Bento · Archivos"),
    (VaultChannelRole::Sync, "Bento · Sync"),
    (VaultChannelRole::Inbox, "Bento · Bandeja"),
];
pub const CHAT_FOLDER_TITLE: &str = "Bento";
pub const VAULT_TITLE_PREFIX: &str = "Bento";
pub const CHANNEL_ABOUT_NOTICE: &str = "Creado por Bento. No borres ni edites estos mensajes.";

/// Every channel Bento creates has a line of its description that starts like this.
const MARKER_PREFIX: &str = "bento:v1:";
static MARKER_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\Abento:v1:(files|sync|inbox):(vlt_[0-9A-Za-z_-]+)\n?\z").expect("valid marker regex"));
/// Unpadded base64url of exactly 32 bytes (the last character carries 2 zero bits).
static DIGEST_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\A[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]\z").expect("valid digest regex"));

str_enum! {
    pub enum VaultState {
        LocalOnly = "local_only",
        SignedOut = "signed_out",
        NoVault = "no_vault",
        Locked = "locked",
        Bootstrapping = "bootstrapping",
        Ready = "ready",
    }
}

str_enum! {
    pub enum VaultChannelRole {
        Files = "files",
        Sync = "sync",
        Inbox = "inbox",
    }
}

/// The title of the channel of `role` (`CHANNEL_TITLES`).
pub fn channel_title(role: VaultChannelRole) -> &'static str {
    CHANNEL_TITLES
        .iter()
        .find(|(key, _)| *key == role)
        .map_or(VAULT_TITLE_PREFIX, |(_, title)| title)
}

pub fn channel_marker(role: VaultChannelRole, vault_id: &str) -> String {
    format!("bento:v1:{}:{}", role.as_str(), vault_id)
}

/// Channel description: the machine marker line plus the human notice.
pub fn channel_about(role: VaultChannelRole, vault_id: &str) -> String {
    format!("{}\n{}", channel_marker(role, vault_id), CHANNEL_ABOUT_NOTICE)
}

pub fn parse_channel_marker(about: &str) -> Option<(VaultChannelRole, String)> {
    for line in text_lines(about) {
        if let Some(caps) = MARKER_PATTERN.captures(strip_ws(line)) {
            let role = caps.get(1)?.as_str().parse().ok()?;
            return Some((role, caps.get(2)?.as_str().to_string()));
        }
    }
    None
}

/// Whether a channel's `about` carries any Bento marker, of a vault or of a shared space.
pub fn has_bento_marker(about: &str) -> bool {
    text_lines(about)
        .iter()
        .any(|line| strip_ws(line).starts_with(MARKER_PREFIX))
}

/// A channel seen while iterating dialogs, with its full `about` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultChannelCandidate {
    pub channel_id: i64,
    pub title: String,
    pub about: String,
    pub creator: bool,
}

/// Discovery rules: creator-owned channels titled `Bento…` whose about carries a marker; complete vaults only.
///
/// The first candidate wins when a role is duplicated; layouts keep the order in which vaults were first seen.
pub fn discover_vault_layouts<'a>(candidates: impl IntoIterator<Item = &'a VaultChannelCandidate>) -> Vec<VaultLayout> {
    let mut order: Vec<String> = Vec::new();
    let mut roles: HashMap<String, HashMap<VaultChannelRole, i64>> = HashMap::new();
    for candidate in candidates {
        if !candidate.creator || !candidate.title.starts_with(VAULT_TITLE_PREFIX) {
            continue;
        }
        let Some((role, vault_id)) = parse_channel_marker(&candidate.about) else {
            continue;
        };
        if !roles.contains_key(&vault_id) {
            order.push(vault_id.clone());
        }
        roles
            .entry(vault_id)
            .or_default()
            .entry(role)
            .or_insert(candidate.channel_id);
    }
    order
        .into_iter()
        .filter_map(|vault_id| {
            let channels = roles.get(&vault_id)?;
            if channels.len() != VaultChannelRole::ALL.len() {
                return None;
            }
            Some(VaultLayout {
                files_channel_id: *channels.get(&VaultChannelRole::Files)?,
                sync_channel_id: *channels.get(&VaultChannelRole::Sync)?,
                inbox_channel_id: *channels.get(&VaultChannelRole::Inbox)?,
                vault_id,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VaultLayout {
    pub vault_id: String,
    pub files_channel_id: i64,
    pub sync_channel_id: i64,
    pub inbox_channel_id: i64,
}

impl VaultLayout {
    pub fn channel_id(&self, role: VaultChannelRole) -> i64 {
        match role {
            VaultChannelRole::Files => self.files_channel_id,
            VaultChannelRole::Sync => self.sync_channel_id,
            VaultChannelRole::Inbox => self.inbox_channel_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPointer {
    pub message_id: i64,
    pub covers_through_message_id: i64,
    pub created_at: DateTime<Utc>,
    /// Unpadded base64url SHA-256 of the `.bsnap` document bytes, MAC-covered. Every new pointer carries it; a
    /// pointer without it (headers written before the field existed) is not trusted at bootstrap.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VaultHeader {
    pub vault_id: String,
    pub created_at: DateTime<Utc>,
    pub layout: VaultLayout,
    pub current_epoch: i64,
    pub recovery: RecoveryWrap,
    pub snapshot: Option<SnapshotPointer>,
    pub mac: Option<String>,
}

impl VaultHeader {
    pub fn unsigned_payload(&self) -> Map<String, Value> {
        let mut layout = Map::new();
        layout.insert("files".into(), Value::from(self.layout.files_channel_id));
        layout.insert("sync".into(), Value::from(self.layout.sync_channel_id));
        layout.insert("inbox".into(), Value::from(self.layout.inbox_channel_id));
        let mut payload = Map::new();
        payload.insert("bento".into(), Value::from(VAULT_HEADER_MARKER));
        payload.insert("v".into(), Value::from(VAULT_HEADER_VERSION));
        payload.insert("vault_id".into(), Value::from(self.vault_id.clone()));
        payload.insert("created_at".into(), Value::from(isoformat(&self.created_at)));
        payload.insert("layout".into(), Value::Object(layout));
        payload.insert("current_epoch".into(), Value::from(self.current_epoch));
        payload.insert("recovery".into(), Value::Object(recovery_payload(&self.recovery)));
        payload.insert(
            "snapshot".into(),
            self.snapshot
                .as_ref()
                .map_or(Value::Null, |snapshot| Value::Object(snapshot_payload(snapshot))),
        );
        payload
    }

    /// Bytes covered by the header MAC: canonical JSON without the `mac` field.
    pub fn canonical_unsigned_bytes(&self) -> Vec<u8> {
        canonical_json(&Value::Object(self.unsigned_payload()))
    }

    pub fn to_json(&self) -> String {
        let mut payload = self.unsigned_payload();
        payload.insert("mac".into(), self.mac.clone().map_or(Value::Null, Value::from));
        json_dumps(&Value::Object(payload), &JsonDumpOptions::CANONICAL)
    }

    pub fn from_json(text: &str) -> Result<Self, DomainError> {
        Self::parse(text).ok_or_else(|| DomainError::validation_failed("Invalid vault header", None))
    }

    fn parse(text: &str) -> Option<Self> {
        let payload: Value = serde_json::from_str(text).ok()?;
        let payload = payload.as_object()?;
        if payload.get("bento").and_then(Value::as_str) != Some(VAULT_HEADER_MARKER)
            || !eq_int(payload.get("v"), VAULT_HEADER_VERSION)
        {
            return None;
        }
        let layout = payload.get("layout")?.as_object()?;
        let recovery = payload.get("recovery")?.as_object()?;
        let vault_id = display_str(payload.get("vault_id")?);
        let created_at = aware(payload.get("created_at")?)?;
        let layout = VaultLayout {
            vault_id: vault_id.clone(),
            files_channel_id: coerce_int(layout.get("files")?).ok()?,
            sync_channel_id: coerce_int(layout.get("sync")?).ok()?,
            inbox_channel_id: coerce_int(layout.get("inbox")?).ok()?,
        };
        let current_epoch = coerce_int(payload.get("current_epoch")?).ok()?;
        let recovery = RecoveryWrap {
            alg: display_str(recovery.get("alg")?),
            nonce: display_str(recovery.get("nonce")?),
            wrapped_keyring: display_str(recovery.get("wrapped_keyring")?),
            confirmed_at: optional_datetime(recovery.get("confirmed_at"))?,
        };
        let snapshot = match payload.get("snapshot") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let snapshot = value.as_object()?;
                Some(SnapshotPointer {
                    message_id: coerce_int(snapshot.get("message_id")?).ok()?,
                    covers_through_message_id: coerce_int(snapshot.get("covers_through_message_id")?).ok()?,
                    created_at: aware(snapshot.get("created_at")?)?,
                    sha256: optional_digest(snapshot.get("sha256"))?,
                })
            }
        };
        let mac = match payload.get("mac") {
            None | Some(Value::Null) => None,
            Some(Value::String(mac)) => Some(mac.clone()),
            Some(_) => return None,
        };
        Some(Self {
            vault_id,
            created_at,
            layout,
            current_epoch,
            recovery,
            snapshot,
            mac,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VaultUsage {
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VaultStatus {
    pub state: VaultState,
    pub vault_id: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub recovery_kit_saved: bool,
    pub devices_count: i64,
    pub usage: VaultUsage,
    pub other_vaults: i64,
    /// The pinned header carries a recovery wrap of an older key epoch: a new kit must be generated.
    pub recovery_kit_stale: bool,
    /// Why the vault is `locked` (`device_removed`) or `signed_out` (`session_closed`, `device_removed`) here.
    pub reason: Option<String>,
    /// The last `POST /vault` of this process, step by step (also while it runs).
    pub creation: Option<VaultCreationProgress>,
}

impl VaultStatus {
    pub fn new(state: VaultState) -> Self {
        Self {
            state,
            vault_id: None,
            created_at: None,
            recovery_kit_saved: false,
            devices_count: 0,
            usage: VaultUsage::default(),
            other_vaults: 0,
            recovery_kit_stale: false,
            reason: None,
            creation: None,
        }
    }
}

str_enum! {
    /// Steps of `VaultService.create`: the three compartments (channels), then the header and this device.
    pub enum VaultCreationStep {
        Files = "files",
        Sync = "sync",
        Inbox = "inbox",
        Header = "header",
        Device = "device",
    }
}

str_enum! {
    pub enum VaultCreationState {
        Pending = "pending",
        Running = "running",
        Done = "done",
        Failed = "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultCreationProgress {
    pub state: VaultCreationState,
    pub steps: Vec<(VaultCreationStep, VaultCreationState)>,
    pub error_code: Option<String>,
}

impl VaultCreationProgress {
    pub fn started() -> Self {
        Self {
            state: VaultCreationState::Running,
            steps: VaultCreationStep::ALL
                .iter()
                .map(|step| (*step, VaultCreationState::Pending))
                .collect(),
            error_code: None,
        }
    }

    pub fn mark(&self, step: VaultCreationStep, state: VaultCreationState) -> Self {
        Self {
            steps: self
                .steps
                .iter()
                .map(|(name, value)| (*name, if *name == step { state } else { *value }))
                .collect(),
            ..self.clone()
        }
    }

    pub fn finished(&self) -> Self {
        Self {
            state: VaultCreationState::Done,
            steps: self
                .steps
                .iter()
                .map(|(name, _)| (*name, VaultCreationState::Done))
                .collect(),
            ..self.clone()
        }
    }

    pub fn failed(&self, error_code: impl Into<String>) -> Self {
        let steps = self
            .steps
            .iter()
            .map(|(name, value)| {
                (
                    *name,
                    if *value == VaultCreationState::Running {
                        VaultCreationState::Failed
                    } else {
                        *value
                    },
                )
            })
            .collect();
        Self {
            state: VaultCreationState::Failed,
            steps,
            error_code: Some(error_code.into()),
        }
    }
}

pub const DEVICE_REMOVED_REASON: &str = "device_removed";
pub const SESSION_CLOSED_REASON: &str = "session_closed";

fn recovery_payload(recovery: &RecoveryWrap) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("alg".into(), Value::from(recovery.alg.clone()));
    payload.insert("nonce".into(), Value::from(recovery.nonce.clone()));
    payload.insert("wrapped_keyring".into(), Value::from(recovery.wrapped_keyring.clone()));
    // Omitted until confirmed, so headers written before the field existed keep their MAC.
    if let Some(confirmed_at) = &recovery.confirmed_at {
        payload.insert("confirmed_at".into(), Value::from(isoformat(confirmed_at)));
    }
    payload
}

fn snapshot_payload(snapshot: &SnapshotPointer) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("message_id".into(), Value::from(snapshot.message_id));
    payload.insert(
        "covers_through_message_id".into(),
        Value::from(snapshot.covers_through_message_id),
    );
    payload.insert("created_at".into(), Value::from(isoformat(&snapshot.created_at)));
    // Omitted only for pointers written before the field existed, so their MAC still verifies.
    if let Some(sha256) = &snapshot.sha256 {
        payload.insert("sha256".into(), Value::from(sha256.clone()));
    }
    payload
}

/// `Some(None)` when absent or null, `Some(Some(digest))` when valid, `None` when malformed.
fn optional_digest(value: Option<&Value>) -> Option<Option<String>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) if DIGEST_PATTERN.is_match(text) => Some(Some(text.clone())),
        Some(_) => None,
    }
}

fn optional_datetime(value: Option<&Value>) -> Option<Option<DateTime<Utc>>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(value) => aware(value).map(Some),
    }
}

/// Header timestamps are unauthenticated until the MAC is checked: only timezone-aware ISO-8601 is accepted.
fn aware(value: &Value) -> Option<DateTime<Utc>> {
    parse_aware_isoformat(value.as_str()?)
}

// --------------------------------------------------------------------------------------
// ISO-8601 (`isoformat` / `fromisoformat` semantics)

/// ISO-8601 of a UTC timestamp: `2026-10-01T12:30:00+00:00`, with `.ffffff` only when the
/// microseconds are not zero (sub-microsecond precision is dropped).
pub fn isoformat(value: &DateTime<Utc>) -> String {
    let micros = value.nanosecond() / 1_000 % 1_000_000;
    let mut out = value.format("%Y-%m-%dT%H:%M:%S").to_string();
    if micros != 0 {
        let _ = write!(out, ".{micros:06}");
    }
    out.push_str("+00:00");
    out
}

fn parse_fixed_digits(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_offset(text: &str) -> Option<FixedOffset> {
    if text == "Z" || text == "z" {
        return FixedOffset::east_opt(0);
    }
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes, seconds) = if rest.contains(':') {
        let mut parts = rest.split(':');
        let hours = parse_fixed_digits(parts.next()?)?;
        let minutes = parse_fixed_digits(parts.next()?)?;
        let seconds = match parts.next() {
            Some(seconds) => parse_fixed_digits(seconds.split('.').next()?)?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        (hours, minutes, seconds)
    } else {
        match rest.len() {
            2 => (parse_fixed_digits(rest)?, 0, 0),
            4 => (parse_fixed_digits(&rest[..2])?, parse_fixed_digits(&rest[2..])?, 0),
            6 => (
                parse_fixed_digits(&rest[..2])?,
                parse_fixed_digits(&rest[2..4])?,
                parse_fixed_digits(&rest[4..])?,
            ),
            _ => return None,
        }
    };
    if hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (hours * 3600 + minutes * 60 + seconds) as i32)
}

fn parse_time(text: &str) -> Option<NaiveTime> {
    let (clock, fraction) = match text.split_once(['.', ',']) {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (text, None),
    };
    let parts: Vec<&str> = if clock.contains(':') {
        clock.split(':').collect()
    } else {
        clock
            .as_bytes()
            .chunks(2)
            .map(|chunk| std::str::from_utf8(chunk).unwrap_or(""))
            .collect()
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|part| part.len() != 2) {
        return None;
    }
    let hour = parse_fixed_digits(parts[0])?;
    let minute = parts.get(1).map_or(Some(0), |part| parse_fixed_digits(part))?;
    let second = parts.get(2).map_or(Some(0), |part| parse_fixed_digits(part))?;
    let micros = match fraction {
        None => 0,
        Some(fraction) => {
            if parts.len() != 3 || fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let six: String = fraction.chars().chain(std::iter::repeat('0')).take(6).collect();
            six.parse().ok()?
        }
    };
    NaiveTime::from_hms_micro_opt(hour, minute, second, micros)
}

/// ISO-8601 parsing (`fromisoformat` rules) restricted to timezone-aware values (`YYYY-MM-DD<sep>HH[:MM[:SS[.ffffff]]]`
/// plus `Z` or `±HH[:MM[:SS]]`), converted to UTC.
pub fn parse_aware_isoformat(text: &str) -> Option<DateTime<Utc>> {
    if !text.is_ascii() || text.len() < 11 {
        return None;
    }
    if text.as_bytes()[4] != b'-' || text.as_bytes()[7] != b'-' {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        parse_fixed_digits(&text[0..4])? as i32,
        parse_fixed_digits(&text[5..7])?,
        parse_fixed_digits(&text[8..10])?,
    )?;
    let rest = &text[11..];
    let split = rest.find(['+', '-', 'Z', 'z'])?;
    let time = parse_time(&rest[..split])?;
    let offset = parse_offset(&rest[split..])?;
    let local = NaiveDateTime::new(date, time);
    let aware = offset.from_local_datetime(&local).single()?;
    Some(aware.with_timezone(&Utc))
}

// --------------------------------------------------------------------------------------
// Canonical JSON

/// JSON writer options. `Default` escapes non-ASCII (`ensure_ascii=True`,
/// separators `", "` and `": "`, keys in map order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonDumpOptions {
    pub sort_keys: bool,
    pub ensure_ascii: bool,
    pub item_separator: &'static str,
    pub key_separator: &'static str,
}

impl JsonDumpOptions {
    /// `json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))`.
    pub const CANONICAL: Self = Self {
        sort_keys: true,
        ensure_ascii: false,
        item_separator: ",",
        key_separator: ":",
    };
}

impl Default for JsonDumpOptions {
    fn default() -> Self {
        Self {
            sort_keys: false,
            ensure_ascii: true,
            item_separator: ", ",
            key_separator: ": ",
        }
    }
}

fn write_json_string(out: &mut String, text: &str, ensure_ascii: bool) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ensure_ascii && !c.is_ascii() => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_json(out: &mut String, value: &Value, options: &JsonDumpOptions) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                let _ = write!(out, "{int}");
            } else if let Some(int) = number.as_u64() {
                let _ = write!(out, "{int}");
            } else {
                let float = number.as_f64().unwrap_or(0.0);
                if float.is_nan() {
                    out.push_str("NaN");
                } else if float.is_infinite() {
                    out.push_str(if float > 0.0 { "Infinity" } else { "-Infinity" });
                } else {
                    out.push_str(&float_repr(float));
                }
            }
        }
        Value::String(text) => write_json_string(out, text, options.ensure_ascii),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(options.item_separator);
                }
                write_json(out, item, options);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            if options.sort_keys {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(options.item_separator);
                }
                write_json_string(out, key, options.ensure_ascii);
                out.push_str(options.key_separator);
                write_json(out, item, options);
            }
            out.push('}');
        }
    }
}

/// JSON text of `value` with the given options, byte for byte (float `repr`, `\uXXXX` escapes in
/// lowercase hex, surrogate pairs when `ensure_ascii`).
pub fn json_dumps(value: &Value, options: &JsonDumpOptions) -> String {
    let mut out = String::new();
    write_json(&mut out, value, options);
    out
}

/// Sorted keys, compact separators, UTF-8 (the bytes every MAC and size cap is computed over).
pub fn canonical_json(payload: &Value) -> Vec<u8> {
    json_dumps(payload, &JsonDumpOptions::CANONICAL).into_bytes()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn layout() -> VaultLayout {
        VaultLayout {
            vault_id: "vlt_abc".into(),
            files_channel_id: -1001,
            sync_channel_id: -1002,
            inbox_channel_id: -1003,
        }
    }

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    fn make_header() -> VaultHeader {
        VaultHeader {
            vault_id: "vlt_abc".into(),
            created_at: at(2026, 10, 1, 12, 30),
            layout: layout(),
            current_epoch: 2,
            recovery: RecoveryWrap {
                alg: "hkdf-aesgcm-v1".into(),
                nonce: "bm9uY2U".into(),
                wrapped_keyring: "d3JhcHBlZA".into(),
                confirmed_at: None,
            },
            snapshot: Some(SnapshotPointer {
                message_id: 123,
                covers_through_message_id: 456,
                created_at: at(2026, 10, 2, 0, 0),
                sha256: None,
            }),
            mac: Some("bWFj".into()),
        }
    }

    #[test]
    fn vault_header_json_round_trip() {
        for snapshot in [true, false] {
            let mut header = make_header();
            if !snapshot {
                header.snapshot = None;
            }
            let text = header.to_json();
            assert_eq!(VaultHeader::from_json(&text).expect("parses"), header);
            let payload: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(payload["bento"], "vault-header");
            assert_eq!(payload["v"], 1);
            assert_eq!(
                payload["layout"],
                json!({"files": -1001, "sync": -1002, "inbox": -1003})
            );
            assert!(text.len() <= 4096);
        }
    }

    #[test]
    fn vault_header_canonical_bytes_match_reference() {
        let header = make_header();
        let canonical = String::from_utf8(header.canonical_unsigned_bytes()).unwrap();
        assert_eq!(
            canonical,
            concat!(
                r#"{"bento":"vault-header","created_at":"2026-10-01T12:30:00+00:00","current_epoch":2,"#,
                r#""layout":{"files":-1001,"inbox":-1003,"sync":-1002},"#,
                r#""recovery":{"alg":"hkdf-aesgcm-v1","nonce":"bm9uY2U","wrapped_keyring":"d3JhcHBlZA"},"#,
                r#""snapshot":{"covers_through_message_id":456,"created_at":"2026-10-02T00:00:00+00:00","message_id":123},"#,
                r#""v":1,"vault_id":"vlt_abc"}"#
            )
        );
        let mut other_mac = header.clone();
        other_mac.mac = Some("other".into());
        assert_eq!(other_mac.canonical_unsigned_bytes(), header.canonical_unsigned_bytes());
        let mut other_epoch = header.clone();
        other_epoch.current_epoch = 3;
        assert_ne!(
            other_epoch.canonical_unsigned_bytes(),
            header.canonical_unsigned_bytes()
        );
        assert!(header.to_json().ends_with(r#""mac":"bWFj","recovery":{"alg":"hkdf-aesgcm-v1","nonce":"bm9uY2U","wrapped_keyring":"d3JhcHBlZA"},"snapshot":{"covers_through_message_id":456,"created_at":"2026-10-02T00:00:00+00:00","message_id":123},"v":1,"vault_id":"vlt_abc"}"#));
    }

    #[test]
    fn vault_header_rejects_invalid_text() {
        for text in [
            "not json",
            "[]",
            r#"{"bento": "sync-batch", "v": 1}"#,
            r#"{"bento": "vault-header", "v": 2}"#,
            r#"{"bento": "vault-header", "v": 1, "vault_id": "vlt_abc"}"#,
        ] {
            let error = VaultHeader::from_json(text).unwrap_err();
            assert_eq!(error.code, "validation_failed");
        }
    }

    #[test]
    fn channels_of_vaults_and_shared_spaces_carry_a_marker() {
        assert!(has_bento_marker(&channel_about(VaultChannelRole::Sync, "vlt_abc")));
        assert!(has_bento_marker("nota\n  bento:v1:space-files:spc_x"));
        assert!(!has_bento_marker("Sobre bento:v1:"));
    }

    #[test]
    fn channel_markers_round_trip() {
        let about = channel_about(VaultChannelRole::Inbox, "vlt_abc");
        assert_eq!(text_lines(&about), vec!["bento:v1:inbox:vlt_abc", CHANNEL_ABOUT_NOTICE]);
        assert_eq!(
            parse_channel_marker(&about),
            Some((VaultChannelRole::Inbox, "vlt_abc".into()))
        );
        assert_eq!(
            parse_channel_marker("Creado por Bento\n  bento:v1:files:vlt_x  "),
            Some((VaultChannelRole::Files, "vlt_x".into()))
        );
        assert_eq!(parse_channel_marker("bento:v1:other:vlt_x"), None);
        assert_eq!(parse_channel_marker("bento:v2:files:vlt_x"), None);
        assert!(about.chars().count() <= 255);
    }

    #[test]
    fn discovery_keeps_complete_creator_owned_bento_vaults() {
        let candidate = |channel_id: i64, role: VaultChannelRole, vault_id: &str| VaultChannelCandidate {
            channel_id,
            title: format!("Bento · {}", role.as_str()),
            about: channel_about(role, vault_id),
            creator: true,
        };
        let mut not_creator = candidate(-23, VaultChannelRole::Inbox, "vlt_old");
        not_creator.creator = false;
        let mut renamed = candidate(-31, VaultChannelRole::Files, "vlt_renamed");
        renamed.title = "Mis archivos".into();
        let candidates = vec![
            candidate(-11, VaultChannelRole::Files, "vlt_new"),
            candidate(-12, VaultChannelRole::Sync, "vlt_new"),
            candidate(-13, VaultChannelRole::Inbox, "vlt_new"),
            candidate(-14, VaultChannelRole::Sync, "vlt_new"),
            candidate(-21, VaultChannelRole::Files, "vlt_old"),
            candidate(-22, VaultChannelRole::Sync, "vlt_old"),
            not_creator,
            renamed,
            candidate(-32, VaultChannelRole::Sync, "vlt_renamed"),
            candidate(-33, VaultChannelRole::Inbox, "vlt_renamed"),
            VaultChannelCandidate {
                channel_id: -41,
                title: "Bento fans".into(),
                about: "Un canal".into(),
                creator: true,
            },
        ];
        assert_eq!(
            discover_vault_layouts(&candidates),
            vec![VaultLayout {
                vault_id: "vlt_new".into(),
                files_channel_id: -11,
                sync_channel_id: -12,
                inbox_channel_id: -13
            }]
        );
        assert_eq!(
            channel_marker(VaultChannelRole::Sync, "vlt_new"),
            "bento:v1:sync:vlt_new"
        );
    }

    const DIGEST: &str = "LXEWQrcmsEQBYnyp-6wy9chTD7GQPMTbAiWHF5IaSIE";

    #[test]
    fn snapshot_digest_is_mac_covered_and_omitted_only_for_old_pointers() {
        let mut header = make_header();
        header.snapshot.as_mut().unwrap().sha256 = Some(DIGEST.into());
        let payload: Value = serde_json::from_str(&header.to_json()).unwrap();
        assert_eq!(payload["snapshot"]["sha256"], DIGEST);
        assert_eq!(VaultHeader::from_json(&header.to_json()).unwrap(), header);
        let mut other = header.clone();
        other.snapshot.as_mut().unwrap().sha256 = Some("A".repeat(43));
        assert_ne!(other.canonical_unsigned_bytes(), header.canonical_unsigned_bytes());

        let legacy = make_header();
        let payload: Value = serde_json::from_str(&legacy.to_json()).unwrap();
        assert!(payload["snapshot"].get("sha256").is_none());
        assert_eq!(
            VaultHeader::from_json(&legacy.to_json())
                .unwrap()
                .snapshot
                .unwrap()
                .sha256,
            None
        );
    }

    #[test]
    fn malformed_snapshot_digests_make_the_header_invalid() {
        let bad: Vec<Value> = vec![
            json!(""),
            json!("abc"),
            json!(format!("{DIGEST}A")),
            json!(format!("{}B", &DIGEST[..DIGEST.len() - 1])),
            json!(format!("{}=", &DIGEST[..DIGEST.len() - 1])),
            json!(42),
        ];
        for digest in bad {
            let mut payload: Value = serde_json::from_str(&make_header().to_json()).unwrap();
            payload["snapshot"]["sha256"] = digest;
            assert!(VaultHeader::from_json(&payload.to_string()).is_err());
        }
    }

    #[test]
    fn progress_marks_steps_and_fails_the_running_one() {
        let states = |progress: &VaultCreationProgress| -> Vec<(&'static str, &'static str)> {
            progress
                .steps
                .iter()
                .map(|(step, state)| (step.as_str(), state.as_str()))
                .collect()
        };
        let progress = VaultCreationProgress::started();
        assert!(
            progress
                .steps
                .iter()
                .all(|(_, state)| *state == VaultCreationState::Pending)
        );
        let progress = progress
            .mark(VaultCreationStep::Files, VaultCreationState::Done)
            .mark(VaultCreationStep::Sync, VaultCreationState::Running);
        let failed = progress.failed("telegram_flood_wait");
        assert_eq!(failed.state, VaultCreationState::Failed);
        assert_eq!(failed.error_code.as_deref(), Some("telegram_flood_wait"));
        assert_eq!(
            states(&failed),
            vec![
                ("files", "done"),
                ("sync", "failed"),
                ("inbox", "pending"),
                ("header", "pending"),
                ("device", "pending")
            ]
        );
        assert!(
            progress
                .finished()
                .steps
                .iter()
                .all(|(_, state)| *state == VaultCreationState::Done)
        );
    }

    #[test]
    fn isoformat_round_trips() {
        let value = Utc.with_ymd_and_hms(2026, 10, 1, 12, 30, 5).unwrap() + chrono::Duration::microseconds(1234);
        assert_eq!(isoformat(&value), "2026-10-01T12:30:05.001234+00:00");
        assert_eq!(parse_aware_isoformat("2026-10-01T12:30:05.001234+00:00"), Some(value));
        assert_eq!(parse_aware_isoformat("2026-10-01T14:30:05.001234+02:00"), Some(value));
        assert_eq!(parse_aware_isoformat("2026-10-01 12:30:05.001234Z"), Some(value));
        assert_eq!(parse_aware_isoformat("2026-10-01T12:30:05"), None);
        assert_eq!(parse_aware_isoformat("2026-10-01"), None);
    }

    #[test]
    fn json_dumps_uses_spaced_separators() {
        let value = json!({"b": [1, 2.5, "ñ\n\u{1}"], "a": {"z": null, "y": true}, "e": "😀"});
        assert_eq!(
            String::from_utf8(canonical_json(&value)).unwrap(),
            "{\"a\":{\"y\":true,\"z\":null},\"b\":[1,2.5,\"ñ\\n\\u0001\"],\"e\":\"😀\"}"
        );
        let options = JsonDumpOptions {
            sort_keys: true,
            ..JsonDumpOptions::default()
        };
        assert_eq!(
            json_dumps(&value, &options),
            "{\"a\": {\"y\": true, \"z\": null}, \"b\": [1, 2.5, \"\\u00f1\\n\\u0001\"], \"e\": \"\\ud83d\\ude00\"}"
        );
    }
}
