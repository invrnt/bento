//! Port of `bento/adapters/telegram_mtproto/media.py`.
//!
//! What a Telegram message carries, in Bento terms.

use grammers_tl_types as tl;

use bento_domain::telegram::TelegramMediaKind;

use super::messages::{
    RawMessage, document_is_audio, document_is_gif, document_is_sticker, document_is_video, guess_extension,
    message_document, message_file, message_photo,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageMedia {
    pub kind: TelegramMediaKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: Option<i64>,
}

/// Photos and documents (videos, audio, files). Stickers, polls, links, contacts, and services are ignored.
pub fn message_media(message: Option<&RawMessage>) -> Option<MessageMedia> {
    let message = message?.regular()?;
    media_of(message)
}

pub fn media_of(message: &tl::types::Message) -> Option<MessageMedia> {
    let photo = message_photo(message);
    let document = message_document(message);
    if photo.is_none() && document.is_none() {
        return None;
    }
    if let Some(document) = document
        && document_is_sticker(document)
    {
        return None;
    }
    let file = message_file(message)?;
    let mime_type = file
        .mime_type
        .clone()
        .filter(|mime| !mime.is_empty())
        .or_else(|| photo.map(|_| "image/jpeg".to_string()))
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let name = match file.name.clone().filter(|name| !name.is_empty()) {
        Some(name) => name,
        None => {
            let extension = file
                .ext
                .clone()
                .filter(|ext| !ext.is_empty())
                .or_else(|| guess_extension(&mime_type))
                .unwrap_or_default();
            format!("telegram-{}{}", message.id, extension)
        }
    };
    let kind = if photo.is_some() && document.is_none() {
        TelegramMediaKind::Photo
    } else if let Some(document) = document {
        if document_is_video(document) || document_is_gif(document) {
            TelegramMediaKind::Video
        } else if document_is_audio(document) {
            TelegramMediaKind::Audio
        } else {
            kind_for_mime(&mime_type)
        }
    } else {
        kind_for_mime(&mime_type)
    };
    Some(MessageMedia {
        kind,
        filename: name,
        mime_type,
        size_bytes: file.size,
    })
}

pub fn kind_for_mime(mime_type: &str) -> TelegramMediaKind {
    match mime_type.split('/').next().unwrap_or("") {
        "image" => TelegramMediaKind::Photo,
        "video" => TelegramMediaKind::Video,
        "audio" => TelegramMediaKind::Audio,
        _ => TelegramMediaKind::Document,
    }
}

/// Emoji reactions set by this account (shared by all its sessions).
pub fn own_reactions(message: &tl::types::Message) -> Vec<String> {
    let Some(tl::enums::MessageReactions::Reactions(reactions)) = message.reactions.as_ref() else {
        return Vec::new();
    };
    reactions
        .results
        .iter()
        .filter_map(|result| {
            let tl::enums::ReactionCount::Count(count) = result;
            match (&count.reaction, count.chosen_order) {
                (tl::enums::Reaction::Emoji(emoji), Some(_)) if !emoji.emoticon.is_empty() => {
                    Some(emoji.emoticon.clone())
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_mime_family() {
        assert_eq!(kind_for_mime("image/png"), TelegramMediaKind::Photo);
        assert_eq!(kind_for_mime("video/mp4"), TelegramMediaKind::Video);
        assert_eq!(kind_for_mime("audio/ogg"), TelegramMediaKind::Audio);
        assert_eq!(kind_for_mime("application/pdf"), TelegramMediaKind::Document);
        assert_eq!(kind_for_mime(""), TelegramMediaKind::Document);
    }
}
