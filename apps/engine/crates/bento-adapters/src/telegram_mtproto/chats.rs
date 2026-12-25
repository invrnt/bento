//! `TelegramChatsPort` over MTProto: chats the person may pick for sharing and import.
//!
//! Bento's own vault channels are never offered, and nothing is read from or sent to a chat the person did not
//! pick.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use grammers_tl_types as tl;
use tracing::info;

use bento_domain::errors::DomainError;
use bento_domain::telegram::{
    OutgoingFile, TelegramChat, TelegramChatKind, TelegramFileCopy, TelegramMediaItem, TelegramMediaKind,
};
use bento_domain::vault::{VAULT_TITLE_PREFIX, has_bento_marker};
use bento_ports::telegram::{SendProgress, TelegramChatsPort};

use super::client::MtprotoClient;
use super::errors::MtprotoError;
use super::media::message_media;
use super::messages::{
    DialogEntity, DialogInfo, FoundMessage, HISTORY_BATCH, RawMessage, document_filename, existing_document,
    full_channel, get_message, guess_mime_type, history_page, iter_dialogs, message_document, search_page, send_media,
    timestamp, uploaded_document, uploaded_video,
};
use super::parts::progress as parts_progress;
use super::session::MtprotoSession;
use super::space_channels::SpaceChannel;
use super::transport::{DownloadTarget, download_message};
use super::upload::{Progress, upload_input_file_pooled};
use crate::upload_meter;

pub const SAVED_MESSAGES_TITLE: &str = "Saved Messages";
pub const MAX_CAPTION_CHARS: usize = 1024;
pub const DIALOG_SCAN_LIMIT: usize = 300;

/// `"all"` plus every media kind.
pub fn is_media_filter(kind: &str) -> bool {
    kind == "all" || TelegramMediaKind::ALL.iter().any(|known| known.as_str() == kind)
}

/// Server-side `messages.search` filter of a media kind (`None` for `"all"`).
pub fn server_filter(kind: &str) -> Option<tl::enums::MessagesFilter> {
    let kind = TelegramMediaKind::ALL.iter().find(|known| known.as_str() == kind)?;
    Some(match kind {
        TelegramMediaKind::Photo => tl::enums::MessagesFilter::InputMessagesFilterPhotos,
        TelegramMediaKind::Video => tl::enums::MessagesFilter::InputMessagesFilterVideo,
        TelegramMediaKind::Audio => tl::enums::MessagesFilter::InputMessagesFilterMusic,
        TelegramMediaKind::Document => tl::enums::MessagesFilter::InputMessagesFilterDocument,
    })
}

/// Messages scanned without a server filter (filtering happens locally then).
pub fn scan_cap(kind: &str, wanted: usize) -> Option<usize> {
    if server_filter(kind).is_some() {
        None
    } else {
        Some((wanted * 10).max(600))
    }
}

pub struct MtprotoTelegramChats {
    session: Arc<MtprotoSession>,
}

impl MtprotoTelegramChats {
    pub fn new(session: Arc<MtprotoSession>) -> Self {
        Self { session }
    }

    async fn chat(&self, client: &MtprotoClient, dialog: &DialogInfo) -> Option<TelegramChat> {
        let peer_id = dialog.id;
        if let Some(peer) = &dialog.input_peer {
            self.session.remember_peer(peer_id, peer.clone());
        }
        let titled = |kind| TelegramChat {
            id: peer_id,
            title: dialog.name.clone(),
            kind,
        };
        match &dialog.entity {
            DialogEntity::User { is_self: true } => Some(TelegramChat {
                id: peer_id,
                title: SAVED_MESSAGES_TITLE.to_string(),
                kind: TelegramChatKind::Saved,
            }),
            DialogEntity::User { is_self: false } => Some(titled(TelegramChatKind::User)),
            DialogEntity::Channel {
                broadcast: true,
                creator,
                title,
            } => {
                // Vault channels are always this account's own; those of a shared space may be the organizer's.
                if (is_space_title(title) || (*creator && title.starts_with(VAULT_TITLE_PREFIX)))
                    && let Some(peer) = &dialog.input_peer
                {
                    let about = match full_channel(client, peer).await {
                        Ok(full) => Some(full.about),
                        Err(error) => {
                            info!("The description of a channel could not be read for the chat list: {error}");
                            None
                        }
                    };
                    if is_bento_channel(title, about.as_deref()) {
                        return None;
                    }
                }
                Some(titled(TelegramChatKind::Channel))
            }
            DialogEntity::Channel { broadcast: false, .. } | DialogEntity::Chat => {
                Some(titled(TelegramChatKind::Group))
            }
            DialogEntity::Other => None,
        }
    }

    async fn scan_chats(
        &self,
        client: &MtprotoClient,
        needle: &str,
        wanted: usize,
    ) -> Result<Vec<TelegramChat>, MtprotoError> {
        let mut saved: Vec<TelegramChat> = Vec::new();
        let mut others: Vec<TelegramChat> = Vec::new();
        for dialog in iter_dialogs(client, Some(DIALOG_SCAN_LIMIT)).await? {
            let Some(chat) = self.chat(client, &dialog).await else {
                continue;
            };
            if !casefold(&chat.title).contains(needle) {
                continue;
            }
            if chat.kind == TelegramChatKind::Saved {
                saved.push(chat);
            } else {
                others.push(chat);
            }
            if saved.len() + others.len() >= wanted && !saved.is_empty() {
                break;
            }
        }
        if saved.is_empty()
            && casefold(SAVED_MESSAGES_TITLE).contains(needle)
            && let Some(me) = client.get_me().await?
        {
            saved.push(TelegramChat {
                id: me.id,
                title: SAVED_MESSAGES_TITLE.to_string(),
                kind: TelegramChatKind::Saved,
            });
        }
        saved.extend(others);
        saved.truncate(wanted);
        Ok(saved)
    }
}

#[async_trait]
impl TelegramChatsPort for MtprotoTelegramChats {
    async fn list_chats(&self, query: Option<&str>, limit: i64) -> Result<Vec<TelegramChat>, DomainError> {
        let needle = casefold(query.unwrap_or("").trim());
        let wanted = limit.max(0) as usize;
        let needle = needle.as_str();
        self.session
            .call(|client| async move { self.scan_chats(&client, needle, wanted).await })
            .await
    }

    async fn send_file(
        &self,
        chat_id: i64,
        source: &Path,
        file: &OutgoingFile,
        caption: Option<&str>,
        progress: Option<SendProgress>,
    ) -> Result<TelegramFileCopy, DomainError> {
        check_caption(caption)?;
        let filename = file.filename.as_str();
        let mime_type = file
            .mime_type
            .clone()
            .or_else(|| guess_mime_type(filename))
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let size_bytes = tokio::fs::metadata(source)
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))?
            .len() as i64;
        let _slot = self.session.transfers.upload_slot().await;
        let session = &self.session;
        let transfers = Arc::clone(&self.session.transfers);
        // Upload, then send in a call of its own: a flood wait on the send retries only the send, never the upload
        // (the uploaded parts stay valid on Telegram). Parts spread over the dedicated upload connections, like a
        // backup, and count against the same bandwidth budget.
        let handle = self
            .session
            .call(|client| {
                let transfers = Arc::clone(&transfers);
                let progress = progress.clone();
                async move {
                    session.input_peer(&client, chat_id).await?;
                    let connections = session.upload_senders(&client).await;
                    let token = upload_meter::start();
                    let budget = parts_progress(Some(token), &transfers);
                    let reported: Progress = Arc::new(move |sent: i64, total: i64| {
                        if let Some(progress) = &progress {
                            progress(sent, total);
                        }
                        budget(sent, total)
                    });
                    let handle =
                        upload_input_file_pooled(connections.senders(), source, Some(filename), Some(reported)).await;
                    upload_meter::finish(token);
                    drop(connections);
                    handle
                }
            })
            .await?;
        let handle = &handle;
        let mime_type = mime_type.as_str();
        self.session
            .call(|client| async move {
                let peer = session.input_peer(&client, chat_id).await?;
                let media = match file.video {
                    Some(video) => uploaded_video(
                        handle.clone(),
                        filename,
                        mime_type,
                        video.duration_ms,
                        video.width,
                        video.height,
                    ),
                    None => uploaded_document(handle.clone(), filename, mime_type),
                };
                let sent = send_media(&client, &peer, media, caption.unwrap_or(""), false).await?;
                Ok(TelegramFileCopy {
                    chat_id,
                    message_id: i64::from(sent.id()),
                    filename: filename.to_string(),
                    size_bytes,
                })
            })
            .await
    }

    async fn resend_file(
        &self,
        chat_id: i64,
        copy: &TelegramFileCopy,
        caption: Option<&str>,
    ) -> Result<Option<TelegramFileCopy>, DomainError> {
        check_caption(caption)?;
        let session = &self.session;
        self.session
            .call(|client| async move {
                for _ in 0..=RESEND_FILE_REFERENCE_RETRIES {
                    let Some(source) = session.find_peer(&client, copy.chat_id).await? else {
                        info!("The chat that holds a shared file's copy is not reachable any more");
                        return Ok(None);
                    };
                    let found = match get_message(&client, &source, copy.message_id as i32).await {
                        Ok(found) => found,
                        Err(error) if error.is_rpc() && !error.is_flood() => {
                            info!("The message with a shared file's copy could not be read: {error}");
                            return Ok(None);
                        }
                        Err(error) => return Err(error),
                    };
                    let FoundMessage::Here(message) = found else {
                        return Ok(None);
                    };
                    let Some(document) = message.regular().and_then(message_document) else {
                        return Ok(None);
                    };
                    if document_filename(document) != Some(copy.filename.as_str()) || document.size != copy.size_bytes {
                        return Ok(None);
                    }
                    let peer = session.input_peer(&client, chat_id).await?;
                    match send_media(
                        &client,
                        &peer,
                        existing_document(document),
                        caption.unwrap_or(""),
                        false,
                    )
                    .await
                    {
                        Ok(sent) => {
                            return Ok(Some(TelegramFileCopy {
                                chat_id,
                                message_id: i64::from(sent.id()),
                                filename: copy.filename.clone(),
                                size_bytes: copy.size_bytes,
                            }));
                        }
                        // The reference read a moment ago expired: read the message again.
                        Err(error) if error.is_file_reference() => continue,
                        Err(error) if is_unusable_document(&error) => {
                            info!("Telegram refused to send a shared file's copy again: {error}");
                            return Ok(None);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Ok(None)
            })
            .await
    }

    /// Newest first, older than `before_message_id`.
    async fn list_media(
        &self,
        chat_id: i64,
        before_message_id: Option<i64>,
        limit: i64,
        kind: &str,
    ) -> Result<Vec<TelegramMediaItem>, DomainError> {
        if !is_media_filter(kind) {
            return Err(DomainError::validation_failed(
                "Unknown media kind",
                bento_domain::details! {"kind" => kind},
            ));
        }
        let wanted = limit.max(0) as usize;
        let cap = scan_cap(kind, wanted);
        let session = &self.session;
        self.session
            .call(|client| async move {
                let peer = session.input_peer(&client, chat_id).await?;
                let mut items = Vec::new();
                if wanted == 0 {
                    return Ok(items);
                }
                let mut offset_id = before_message_id.unwrap_or(0) as i32;
                let mut scanned = 0usize;
                loop {
                    let batch = match cap {
                        Some(cap) => (cap - scanned).min(HISTORY_BATCH as usize),
                        None => HISTORY_BATCH as usize,
                    } as i32;
                    if batch <= 0 {
                        return Ok(items);
                    }
                    let page: Vec<RawMessage> = match server_filter(kind) {
                        Some(filter) => search_page(&client, &peer, filter, offset_id, batch).await?,
                        None => history_page(&client, &peer, offset_id, 0, batch, 0).await?,
                    };
                    let received = page.len();
                    scanned += received;
                    for message in &page {
                        offset_id = message.id();
                        let Some(media) = message_media(Some(message)) else {
                            continue;
                        };
                        if kind != "all" && media.kind.as_str() != kind {
                            continue;
                        }
                        items.push(TelegramMediaItem {
                            chat_id,
                            message_id: i64::from(message.id()),
                            kind: media.kind,
                            filename: media.filename,
                            mime_type: media.mime_type,
                            size_bytes: media.size_bytes,
                            date: timestamp(message.original_date()),
                        });
                        if items.len() >= wanted {
                            return Ok(items);
                        }
                    }
                    if received < batch as usize {
                        return Ok(items);
                    }
                }
            })
            .await
    }

    async fn download_media(&self, chat_id: i64, message_id: i64, destination: &Path) -> Result<PathBuf, DomainError> {
        let session = &self.session;
        self.session
            .call(|client| async move {
                let peer = session.input_peer(&client, chat_id).await?;
                let _slot = session.transfers.download_slot().await;
                download_message(
                    &client,
                    &peer,
                    message_id as i32,
                    DownloadTarget::Path(destination.to_path_buf()),
                    None,
                    false,
                )
                .await?;
                Ok(destination.to_path_buf())
            })
            .await
    }
}

/// Fresh file references tried before a resend gives up and uploads instead.
const RESEND_FILE_REFERENCE_RETRIES: usize = 1;

fn check_caption(caption: Option<&str>) -> Result<(), DomainError> {
    if let Some(caption) = caption
        && caption.chars().count() > MAX_CAPTION_CHARS
    {
        return Err(DomainError::validation_failed(
            "Caption is too long",
            bento_domain::details! {"max_length" => MAX_CAPTION_CHARS},
        ));
    }
    Ok(())
}

/// Errors that say the document itself cannot be sent again (an upload still can), not that the chat refuses it.
fn is_unusable_document(error: &MtprotoError) -> bool {
    error.is("MEDIA_*") || error.is("DOCUMENT_*") || error.is("FILE_REFERENCE_*")
}

/// Whether `title` is exactly one Bento gives the channels of a shared space.
fn is_space_title(title: &str) -> bool {
    SpaceChannel::ALL.iter().any(|channel| channel.title() == title)
}

/// Whether a channel is one of Bento's own, never offered. Without its description (`None`), any title a vault or space
/// channel could have is enough: hiding a chat for a moment is better than offering a vault as a destination.
fn is_bento_channel(title: &str, about: Option<&str>) -> bool {
    match about {
        Some(about) => has_bento_marker(about),
        None => is_space_title(title) || title.starts_with(VAULT_TITLE_PREFIX),
    }
}

/// Case folding for the titles Bento compares (lowercase covers the scripts that matter here).
fn casefold(text: &str) -> String {
    text.to_lowercase().replace('ß', "ss")
}

#[cfg(test)]
mod tests {
    use bento_domain::vault::CHANNEL_TITLES;

    use super::*;

    #[test]
    fn media_filters_cover_all_and_every_kind() {
        assert!(is_media_filter("all"));
        assert!(is_media_filter("photo"));
        assert!(is_media_filter("document"));
        assert!(!is_media_filter("sticker"));
    }

    #[test]
    fn a_channel_without_a_readable_description_is_judged_by_its_title() {
        for channel in SpaceChannel::ALL {
            let about = channel.about("spc_AAAAAAAAAAAAAAAAAAAAAA");
            assert!(is_bento_channel(channel.title(), Some(&about)));
            assert!(is_bento_channel(channel.title(), None));
            assert!(!is_bento_channel(channel.title(), Some("hola")));
        }
        assert!(is_bento_channel("Bento recetas", Some("bento:v1:sync:vlt_x")));
        // Without its description it could be a vault, whose channels only the prefix gives away.
        for (_, title) in CHANNEL_TITLES {
            assert!(is_bento_channel(title, None), "{title}");
        }
        assert!(is_bento_channel("Bento recetas", None));
        assert!(!is_bento_channel("Bento recetas", Some("hola")));
        assert!(!is_bento_channel("Recetas", None));
    }

    #[test]
    fn server_filters_skip_the_local_scan_cap() {
        assert!(matches!(
            server_filter("photo"),
            Some(tl::enums::MessagesFilter::InputMessagesFilterPhotos)
        ));
        assert!(matches!(
            server_filter("audio"),
            Some(tl::enums::MessagesFilter::InputMessagesFilterMusic)
        ));
        assert!(server_filter("all").is_none());
        assert_eq!(scan_cap("photo", 60), None);
        assert_eq!(scan_cap("all", 30), Some(600));
        assert_eq!(scan_cap("all", 100), Some(1000));
    }

    #[test]
    fn casefold_matches_unicode_rules_for_titles() {
        assert_eq!(casefold("Saved Messages"), "saved messages");
        assert_eq!(casefold("Straße"), "strasse");
    }
}
