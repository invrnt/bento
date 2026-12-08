//! Port of `bento/ports/inbox.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Records of the Telegram Inbox items this device handled (`application/inbox.rs`).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxState {
    Queued,
    Done,
    Failed,
    Skipped,
    Deleted,
}

impl InboxState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Deleted => "deleted",
        }
    }
}

impl fmt::Display for InboxState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for InboxState {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "queued" => Ok(Self::Queued),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            "skipped" => Ok(Self::Skipped),
            "deleted" => Ok(Self::Deleted),
            other => Err(format!("unknown InboxState: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRecord {
    pub message_id: i64,
    pub state: InboxState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub asset_id: Option<String>,
    pub error_code: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_state_round_trips() {
        let all = [
            InboxState::Queued,
            InboxState::Done,
            InboxState::Failed,
            InboxState::Skipped,
            InboxState::Deleted,
        ];
        for state in all {
            assert_eq!(state.as_str().parse::<InboxState>().unwrap(), state);
            assert_eq!(
                serde_json::to_value(state).unwrap(),
                serde_json::Value::from(state.as_str())
            );
        }
        assert!("nope".parse::<InboxState>().is_err());
    }
}
