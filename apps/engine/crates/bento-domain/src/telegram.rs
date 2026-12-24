use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::str_enum;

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

/// A plaintext copy of a file that already sits in a Telegram chat: one Bento sent there, or the message a file was
/// imported from. Sending it again to any chat reuses Telegram's own copy, with no upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramFileCopy {
    pub chat_id: i64,
    pub message_id: i64,
    /// The document's file name: the recipient sees it, so a copy only stands in for a file of the same name.
    pub filename: String,
    pub size_bytes: i64,
}

/// What a recipient's Telegram app needs to show a file: its type and, for a video, how to play it inline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutgoingFile {
    pub filename: String,
    pub mime_type: Option<String>,
    pub video: Option<VideoDetails>,
}

/// Display size (rotation applied) and length of a video, so Telegram shows it as a playable video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoDetails {
    pub duration_ms: i64,
    pub width: i64,
    pub height: i64,
}

/// `sync_state` key prefix (device-local) of the [`TelegramFileCopy`] of a file, by the sha256 of its content.
pub const FILE_COPY_KEY_PREFIX: &str = "telegram_copy:";

/// The `sync_state` key of the Telegram copy of the content with this sha256.
pub fn file_copy_key(sha256: &str) -> String {
    format!("{FILE_COPY_KEY_PREFIX}{sha256}")
}

/// Video types Telegram apps play inline; any other video still goes as a plain file.
pub const INLINE_VIDEO_MIME_TYPES: [&str; 2] = ["video/mp4", "video/quicktime"];

/// Offset the Bot API and Telethon add to the ids of channels: `-100xxxxxxxxxx`.
const MARKED_CHANNEL_OFFSET: i64 = 1_000_000_000_000;

/// Whether two ids name the same channel, each one marked (`-100…`) or bare.
pub fn is_same_channel(left: i64, right: i64) -> bool {
    let marked = |id: i64| {
        if id > 0 {
            id.checked_add(MARKED_CHANNEL_OFFSET).map_or(id, |sum| -sum)
        } else {
            id
        }
    };
    marked(left) == marked(right)
}

/// One uploaded document holding a slice of a ciphertext stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemotePart {
    pub channel_id: i64,
    pub message_id: i64,
    pub size_bytes: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_is_the_same_marked_or_bare() {
        assert!(is_same_channel(-1_001_234_567_890, 1_234_567_890));
        assert!(is_same_channel(1_234_567_890, 1_234_567_890));
        assert!(is_same_channel(-1_001_234_567_890, -1_001_234_567_890));
        // A basic group, a person and the ends of the range are other chats.
        for other in [-1_234_567_890, 777_000, 0, i64::MIN, i64::MAX] {
            assert!(!is_same_channel(-1_001_234_567_890, other), "{other}");
        }
    }
}
