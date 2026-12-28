use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::DomainError;

pub const CROCKFORD_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub const PAIRING_CODE_INVALID: &str = "pairing_code_invalid";

crate::str_enum! {
    pub enum PairingRole {
        Host = "host",
        Guest = "guest",
    }
}

crate::str_enum! {
    /// Whether a relay connection opens the room or joins one the other side opened.
    ///
    /// The relay defaults to `open` for the host and `join` for the guest (the host shows the code); the
    /// reverse flow (the new device shows the code) uses guest/`open` and host/`join`.
    pub enum RoomMode {
        Open = "open",
        Join = "join",
    }
}

pub fn default_room_mode(role: PairingRole) -> RoomMode {
    match role {
        PairingRole::Host => RoomMode::Open,
        PairingRole::Guest => RoomMode::Join,
    }
}

crate::str_enum! {
    pub enum PairingTransport {
        Relay = "relay",
        Telegram = "telegram",
    }
}

crate::str_enum! {
    pub enum PairingState {
        Waiting = "waiting",
        Connected = "connected",
        AwaitingApproval = "awaiting_approval",
        Approving = "approving",
        NeedsTelegramLogin = "needs_telegram_login",
        Bootstrapping = "bootstrapping",
        Completed = "completed",
        Rejected = "rejected",
        Failed = "failed",
        Expired = "expired",
        Cancelled = "cancelled",
    }
}

/// Terminal pairing states.
pub const TERMINAL: &[PairingState] = &[
    PairingState::Completed,
    PairingState::Rejected,
    PairingState::Failed,
    PairingState::Expired,
    PairingState::Cancelled,
];

impl PairingState {
    pub fn terminal(self) -> bool {
        TERMINAL.contains(&self)
    }
}

impl DomainError {
    /// A pairing error with `code` and `message`.
    pub fn pairing(code: impl Into<String>, message: impl Into<String>) -> Self {
        DomainError::simple(code, message)
    }

    /// The pairing code is invalid.
    pub fn pairing_code_invalid() -> Self {
        DomainError::pairing(PAIRING_CODE_INVALID, "Pairing code is invalid")
    }
}

fn is_group(group: &str) -> bool {
    group.chars().count() == 4 && group.chars().all(|c| CROCKFORD_ALPHABET.contains(c))
}

/// `NNNN-SSSS-SSSS`: a relay nameplate followed by the 40-bit SPAKE2 password.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PairingCode {
    pub nameplate: String,
    pub secret: String,
}

impl PairingCode {
    /// A validated code .
    pub fn new(nameplate: impl Into<String>, secret: impl Into<String>) -> Result<Self, DomainError> {
        let code = PairingCode {
            nameplate: nameplate.into(),
            secret: secret.into(),
        };
        code.validate()?;
        Ok(code)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        let secret: Vec<char> = self.secret.chars().collect();
        if secret.len() != 8 {
            return Err(DomainError::pairing_code_invalid());
        }
        let first: String = secret[..4].iter().collect();
        let second: String = secret[4..].iter().collect();
        if !(is_group(&self.nameplate) && is_group(&first) && is_group(&second)) {
            return Err(DomainError::pairing_code_invalid());
        }
        Ok(())
    }

    pub fn format(&self) -> String {
        let first: String = self.secret.chars().take(4).collect();
        let second: String = self.secret.chars().skip(4).collect();
        format!("{}-{first}-{second}", self.nameplate)
    }

    pub fn link(&self) -> String {
        format!("bento://join?v=1&c={}", self.format())
    }

    /// What a new device shows for an existing device to scan (reverse flow). Never a join link.
    pub fn add_link(&self) -> String {
        format!("bento://add?v=1&c={}", self.format())
    }

    pub fn web_link(&self, site_url: &str) -> String {
        format!("{}/join#v=1&c={}", site_url.trim_end_matches('/'), self.format())
    }

    pub fn password(&self) -> Vec<u8> {
        self.secret.as_bytes().to_vec()
    }

    /// Accept a typed code, a `bento://join` or `bento://add` link, or an https join link (code in the fragment).
    pub fn parse(value: &str) -> Result<PairingCode, DomainError> {
        let mut raw = value.trim().to_string();
        if raw.contains("://") {
            let (rest, fragment) = match raw.split_once('#') {
                Some((rest, fragment)) => (rest, fragment),
                None => (raw.as_str(), ""),
            };
            let query = rest.split_once('?').map(|(_, query)| query).unwrap_or("");
            let source = if query.is_empty() { fragment } else { query };
            raw = first_query_value(source, "c").unwrap_or_default();
        }
        let normalized: String = raw
            .to_uppercase()
            .chars()
            .filter(|c| !(c.is_whitespace() || *c == '-'))
            .map(|c| match c {
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            })
            .collect();
        let chars: Vec<char> = normalized.chars().collect();
        if chars.len() != 12 {
            return Err(DomainError::pairing_code_invalid());
        }
        PairingCode::new(
            chars[..4].iter().collect::<String>(),
            chars[4..].iter().collect::<String>(),
        )
    }
}

/// `parse_qs(query).get(key, [""])[0]` with blank values dropped.
fn first_query_value(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if unquote_plus(name) == key {
            return Some(unquote_plus(value));
        }
    }
    None
}

/// `urllib.parse.unquote_plus`: `+` is a space and `%XX` escapes decode as UTF-8 (invalid bytes replaced).
fn unquote_plus(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len()
                && bytes[index + 1].is_ascii_hexdigit()
                && bytes[index + 2].is_ascii_hexdigit() =>
            {
                let high = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
                let low = (bytes[index + 2] as char).to_digit(16).unwrap_or(0) as u8;
                decoded.push(high * 16 + low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPeer {
    pub device_name: String,
    pub platform: String,
}

/// What a Sync-channel guest shows about the vault it is joining, before the user confirms the emojis.
///
/// `created_at` comes from the pinned header (checked again against the granted keyring before installing);
/// `devices_count` is the host's unauthenticated claim in its offer, a hint only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingVaultInfo {
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub devices_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingSession {
    pub id: String,
    pub role: PairingRole,
    pub transport: PairingTransport,
    pub state: PairingState,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub code: Option<PairingCode>,
    #[serde(default)]
    pub peer: Option<PairingPeer>,
    #[serde(default)]
    pub sas: Option<Vec<String>>,
    #[serde(default)]
    pub needs_telegram_qr: bool,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub vault: Option<PairingVaultInfo>,
    /// Sync-channel pairing with number confirmation: the two-digit number both devices derive from the exchange.
    /// The guest shows it; the host never does: the person types it there (`number_entry`).
    #[serde(default)]
    pub sas_number: Option<u8>,
    /// Host only: approving needs the number shown on the new device, typed by the person.
    #[serde(default)]
    pub number_entry: bool,
    /// Guest only: a grant from the device behind `sas_number` arrived; the person still confirms it was them.
    #[serde(default)]
    pub host_approved: bool,
    /// Guest only: started from "Sign in with my phone" (`POST /pairing/phone`): a device that knows this phone
    /// number joins the room this guest opened, and the number confirms it.
    #[serde(default)]
    pub via_phone: bool,
}

impl PairingSession {
    pub fn new(
        id: impl Into<String>,
        role: PairingRole,
        transport: PairingTransport,
        state: PairingState,
        expires_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: id.into(),
            role,
            transport,
            state,
            expires_at,
            code: None,
            peer: None,
            sas: None,
            needs_telegram_qr: false,
            error_code: None,
            vault: None,
            sas_number: None,
            number_entry: false,
            host_approved: false,
            via_phone: false,
        }
    }
}

/// States reachable from `current` (empty for terminal states).
pub fn allowed_transitions(current: PairingState) -> Vec<PairingState> {
    use PairingState::*;
    let extra: &[PairingState] = match current {
        Waiting => &[Connected],
        Connected => &[AwaitingApproval, NeedsTelegramLogin],
        AwaitingApproval => &[Approving, NeedsTelegramLogin],
        NeedsTelegramLogin => &[AwaitingApproval, Approving],
        Approving => &[Bootstrapping, NeedsTelegramLogin],
        Bootstrapping => return vec![Completed, Failed],
        _ => return Vec::new(),
    };
    extra.iter().chain(TERMINAL.iter()).copied().collect()
}

pub fn can_transition(current: PairingState, target: PairingState) -> bool {
    allowed_transitions(current).contains(&target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> PairingCode {
        PairingCode::new("K7Q2", "MXR9T4WA").unwrap()
    }

    #[test]
    fn pairing_code_formats_links() {
        let code = code();
        assert_eq!(code.format(), "K7Q2-MXR9-T4WA");
        assert_eq!(code.link(), "bento://join?v=1&c=K7Q2-MXR9-T4WA");
        assert_eq!(code.add_link(), "bento://add?v=1&c=K7Q2-MXR9-T4WA");
        assert_eq!(
            code.web_link("https://bento.example/"),
            "https://bento.example/join#v=1&c=K7Q2-MXR9-T4WA"
        );
        assert_eq!(code.password(), b"MXR9T4WA".to_vec());
    }

    #[test]
    fn pairing_code_parse_accepts_codes_and_links() {
        for value in [
            "K7Q2-MXR9-T4WA",
            "  k7q2 mxr9 t4wa ",
            "K7Q2MXR9T4WA",
            "bento://join?v=1&c=K7Q2-MXR9-T4WA",
            "bento://add?v=1&c=K7Q2-MXR9-T4WA",
            "https://bento.example/join#v=1&c=K7Q2-MXR9-T4WA",
            "https://bento.example/join?v=1&c=k7q2-mxr9-t4wa",
        ] {
            assert_eq!(PairingCode::parse(value).unwrap(), code(), "{value}");
        }
    }

    #[test]
    fn pairing_code_parse_maps_crockford_aliases() {
        assert_eq!(PairingCode::parse("O1IL-oiLl-0000").unwrap().format(), "0111-0111-0000");
    }

    #[test]
    fn pairing_code_parse_rejects_invalid_input() {
        for value in [
            "",
            "K7Q2-MXR9",
            "K7Q2-MXR9-T4WA-1234",
            "K7Q2-MXR9-T4WU",
            "bento://join?v=1",
            "https://bento.example/join#v=1&c=",
            "K7Q2-MXR9-T4W!",
        ] {
            let error = PairingCode::parse(value).unwrap_err();
            assert_eq!(error.code, "pairing_code_invalid", "{value}");
        }
    }

    #[test]
    fn pairing_state_transitions() {
        assert!(can_transition(PairingState::Waiting, PairingState::Connected));
        assert!(can_transition(
            PairingState::Approving,
            PairingState::NeedsTelegramLogin
        ));
        assert!(can_transition(PairingState::Bootstrapping, PairingState::Completed));
        assert!(!can_transition(PairingState::Waiting, PairingState::Approving));
        assert!(!can_transition(PairingState::Completed, PairingState::Waiting));
        assert!(!can_transition(PairingState::Bootstrapping, PairingState::Cancelled));
        for state in PairingState::ALL {
            let dead_end = !PairingState::ALL.iter().any(|target| can_transition(*state, *target));
            assert_eq!(dead_end, state.terminal(), "{state}");
        }
    }

    #[test]
    fn room_mode_defaults_follow_the_original_flow() {
        assert_eq!(default_room_mode(PairingRole::Host), RoomMode::Open);
        assert_eq!(default_room_mode(PairingRole::Guest), RoomMode::Join);
        assert_eq!(PairingCode::parse(&code().add_link()).unwrap(), code());
    }

    #[test]
    fn unquote_plus_decodes_escapes() {
        assert_eq!(unquote_plus("a+b%2Dc%zz%"), "a b-c%zz%");
    }
}
