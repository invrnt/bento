//! CLI errors and the mapping from API error codes to process exit codes (`product/cli.md` § Exit codes).

use std::fmt;

use serde_json::{Map, Value, json};

pub const EXIT_OK: i32 = 0;
pub const EXIT_UNEXPECTED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_FOUND: i32 = 3;
pub const EXIT_CONFLICT: i32 = 4;
pub const EXIT_UNREACHABLE: i32 = 5;
pub const EXIT_SETUP_REQUIRED: i32 = 6;
pub const EXIT_PARTIAL: i32 = 7;
pub const EXIT_TELEGRAM_WAIT: i32 = 8;
pub const EXIT_INTERRUPTED: i32 = 130;

/// Setup-required codes and the command that fixes each one (`error.details.next`).
pub const SETUP_NEXT: &[(&str, &str)] = &[
    ("signed_out", "bento setup"),
    ("telegram_not_authorized", "bento setup"),
    ("telegram_login_expired", "bento login"),
    ("no_vault", "bento setup"),
    ("vault_not_found", "bento setup"),
    ("locked", "bento join CODE"),
    ("vault_locked", "bento join CODE"),
    ("device_removed", "bento join CODE"),
    ("telegram_not_available", "bento doctor"),
    ("telegram_not_configured", "bento doctor"),
    ("setup_required", "bento setup"),
];

const USAGE: &[&str] = &[
    "validation_failed",
    "usage_error",
    "confirmation_required",
    "request_validation_failed",
    "space_mismatch",
    "space_confirm_mismatch",
    "space_invite_invalid",
];
const UNREACHABLE: &[&str] = &[
    "bento_unreachable",
    "desktop_not_running",
    "daemon_start_failed",
    "daemon_not_running",
    "telegram_network",
    "pairing_relay_unavailable",
    "storage_unavailable",
    "channel_not_listed",
];
const CONFLICT: &[&str] = &[
    "path_ambiguous",
    "path_exists",
    "not_a_folder",
    "duplicate_asset",
    "invalid_folder_move",
    "job_not_retryable",
    "daemon_already_running",
    "album_ambiguous",
    "trash_item_ambiguous",
    "space_owner_required",
    "space_purge_not_allowed",
    "space_invite_expired",
    "space_invite_revoked",
];

/// The command that fixes a setup-required code.
pub fn setup_next(code: &str) -> Option<&'static str> {
    SETUP_NEXT.iter().find(|(key, _)| *key == code).map(|(_, next)| *next)
}

/// An error rendered as `{"error": {code, message, details, exit_code}}`.
#[derive(Debug, Clone, PartialEq)]
pub struct CliError {
    pub code: String,
    pub message: String,
    pub details: Map<String, Value>,
    pub exit_code: i32,
    pub status: Option<u16>,
}

impl CliError {
    pub fn new(code: &str, message: &str, details: Map<String, Value>, exit_code: Option<i32>) -> Self {
        Self::with_status(code, message, details, exit_code, None)
    }

    pub fn with_status(
        code: &str,
        message: &str,
        details: Map<String, Value>,
        exit_code: Option<i32>,
        status: Option<u16>,
    ) -> Self {
        let mut details = details;
        let exit_code = exit_code.unwrap_or_else(|| exit_code_for(code, status));
        if exit_code == EXIT_SETUP_REQUIRED && !details.contains_key("next") {
            details.insert(
                "next".into(),
                Value::String(setup_next(code).unwrap_or("bento setup").to_string()),
            );
        }
        Self {
            code: code.to_string(),
            message: message.to_string(),
            details,
            exit_code,
            status,
        }
    }

    /// Convenience: details from a `json!({...})` object (anything else is ignored).
    pub fn from_json(code: &str, message: &str, details: Value, exit_code: Option<i32>) -> Self {
        let map = match details {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Self::new(code, message, map, exit_code)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "error": {
                "code": self.code,
                "message": self.message,
                "details": Value::Object(self.details.clone()),
                "exit_code": self.exit_code,
            }
        })
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

pub fn exit_code_for(code: &str, status: Option<u16>) -> i32 {
    if setup_next(code).is_some() {
        return EXIT_SETUP_REQUIRED;
    }
    if code == "telegram_flood_wait" {
        return EXIT_TELEGRAM_WAIT;
    }
    if code == "spaces_disabled" {
        // This Bento has the feature off, like one too old to have it (`endpoint_not_available`): nothing was looked up.
        return EXIT_UNEXPECTED;
    }
    if USAGE.contains(&code) {
        return EXIT_USAGE;
    }
    if UNREACHABLE.contains(&code) {
        return EXIT_UNREACHABLE;
    }
    if CONFLICT.contains(&code) || code.ends_with("_conflict") || code.ends_with("_ambiguous") {
        return EXIT_CONFLICT;
    }
    if code.ends_with("_not_found") {
        return EXIT_NOT_FOUND;
    }
    match status {
        Some(404) => EXIT_NOT_FOUND,
        Some(409) => EXIT_CONFLICT,
        Some(400) | Some(422) => EXIT_USAGE,
        Some(429) => EXIT_TELEGRAM_WAIT,
        _ => EXIT_UNEXPECTED,
    }
}

pub fn usage(message: &str, details: Map<String, Value>) -> CliError {
    CliError::new("usage_error", message, details, Some(EXIT_USAGE))
}

pub fn confirmation_required(command: &str) -> CliError {
    let mut details = Map::new();
    details.insert("command".into(), Value::String(command.to_string()));
    CliError::new(
        "confirmation_required",
        "This command cannot be undone; pass --yes to confirm",
        details,
        Some(EXIT_USAGE),
    )
}

/// An unexpected failure (`unexpected_error`, exit 1), e.g. a local IO error with no better mapping.
pub fn unexpected(message: impl fmt::Display) -> CliError {
    CliError::new(
        "unexpected_error",
        &message.to_string(),
        Map::new(),
        Some(EXIT_UNEXPECTED),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_mapping() {
        let cases: &[(&str, Option<u16>, i32)] = &[
            ("path_not_found", Some(404), 3),
            ("folder_not_found", Some(404), 3),
            ("path_ambiguous", Some(409), 4),
            ("settings_revision_conflict", Some(409), 4),
            ("pairing_state_conflict", Some(409), 4),
            ("duplicate_asset", Some(409), 4),
            ("bento_unreachable", None, 5),
            ("desktop_not_running", None, 5),
            ("signed_out", None, 6),
            ("vault_locked", Some(503), 6),
            ("vault_not_found", Some(503), 6),
            ("telegram_not_authorized", Some(409), 6),
            ("telegram_not_available", Some(503), 6),
            ("telegram_flood_wait", Some(429), 8),
            ("validation_failed", Some(400), 2),
            ("something_new", Some(500), 1),
            ("spaces_disabled", Some(404), 1),
            ("space_not_found", Some(404), 3),
            ("space_mismatch", Some(400), 2),
            ("space_owner_required", Some(403), 4),
            ("space_invite_expired", Some(410), 4),
            ("space_request_changed", Some(409), 4),
            ("space_ambiguous", None, 4),
            ("vault_not_ready", Some(409), 4),
            ("channel_not_listed", Some(503), 5),
            ("something_new", Some(404), 3),
        ];
        for (code, status, exit) in cases {
            assert_eq!(exit_code_for(code, *status), *exit, "{code}");
        }
    }

    #[test]
    fn setup_errors_name_the_next_command() {
        assert_eq!(
            CliError::new("vault_locked", "x", Map::new(), None).details["next"],
            "bento join CODE"
        );
        assert_eq!(
            CliError::new("no_vault", "x", Map::new(), None).details["next"],
            "bento setup"
        );
        let custom = CliError::from_json("vault_locked", "x", json!({"next": "custom"}), None);
        assert_eq!(custom.details["next"], "custom");
    }

    #[test]
    fn error_json_document() {
        let error = CliError::from_json("path_not_found", "Path not found", json!({"path": "/x"}), None);
        assert_eq!(
            error.to_json(),
            json!({"error": {"code": "path_not_found", "message": "Path not found", "details": {"path": "/x"}, "exit_code": 3}})
        );
    }
}
