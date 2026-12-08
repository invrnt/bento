//! Port of `bento/domain/telegram.py`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::search::str_enum;

/// Telegram sends at most 10 documents in one album (grouped media) request.
pub const ALBUM_MAX_DOCUMENTS: usize = 10;

str_enum! {
    pub enum TelegramChatKind {
        Saved = "saved",
        User = "user",
        Group = "group",
        Channel = "channel",
    }
}

str_enum! {
    pub enum TelegramMediaKind {
        Photo = "photo",
        Video = "video",
        Audio = "audio",
        Document = "document",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramChat {
    pub id: i64,
    pub title: String,
    pub kind: TelegramChatKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMediaItem {
    pub chat_id: i64,
    pub message_id: i64,
    pub kind: TelegramMediaKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: Option<i64>,
    pub date: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub message_id: i64,
    pub kind: TelegramMediaKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: Option<i64>,
    pub date: DateTime<Utc>,
    /// The account's own reactions; every device of the account shares them, so they mark handled items.
    pub reactions: Vec<String>,
}

/// One uploaded document holding a slice of a ciphertext stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemotePart {
    pub channel_id: i64,
    pub message_id: i64,
    pub size_bytes: i64,
}
