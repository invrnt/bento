//! Raw TL message helpers: the parts of Telethon's `Message`/`File` custom objects the adapters read
//! (`message.file.name`, `.size`, `.mime_type`, `.ext`, `message.photo`, `.document`, `.video`, `.edit_date`, ...)
//! and the requests Telethon's `iter_messages`, `get_messages`, `send_file`, `send_message`, `pin_message`,
//! `delete_messages` and `iter_dialogs` sent.

use std::collections::HashSet;

use bento_domain::errors::DomainError;
use chrono::{DateTime, TimeZone, Utc};
use grammers_tl_types as tl;

use super::client::{MtprotoClient, input_channel, input_peer_of_chat, input_peer_of_user, marked_peer_id};
use super::errors::{MtprotoError, storage_unavailable};

/// Messages per `messages.getHistory`/`messages.search` request (Telethon's maximum).
pub const HISTORY_BATCH: i32 = 100;
/// Dialogs per `messages.getDialogs` request (Telethon's maximum).
pub const DIALOG_BATCH: i32 = 100;
/// Message ids per `channels.deleteMessages` request (Telethon chunks the same way).
pub const DELETE_BATCH: usize = 100;
const DELETE_FORBIDDEN: &str = "MESSAGE_DELETE_FORBIDDEN";

pub fn timestamp(seconds: i32) -> DateTime<Utc> {
    Utc.timestamp_opt(i64::from(seconds), 0)
        .single()
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default())
}

/// Telethon `get_extension`-style preferred extension for a MIME type (`mimetypes.guess_extension` table).
pub fn guess_extension(mime_type: &str) -> Option<String> {
    let preferred = match mime_type {
        "image/jpeg" => Some(".jpg"),
        "image/png" => Some(".png"),
        "image/gif" => Some(".gif"),
        "image/webp" => Some(".webp"),
        "image/heic" => Some(".heic"),
        "image/heif" => Some(".heif"),
        "video/mp4" => Some(".mp4"),
        "video/quicktime" => Some(".mov"),
        "video/webm" => Some(".webm"),
        "video/x-matroska" => Some(".mkv"),
        "audio/mpeg" => Some(".mp3"),
        "audio/ogg" => Some(".oga"),
        "audio/mp4" => Some(".m4a"),
        "audio/x-wav" | "audio/wav" => Some(".wav"),
        "application/pdf" => Some(".pdf"),
        "application/zip" => Some(".zip"),
        "text/plain" => Some(".txt"),
        "application/octet-stream" => Some(".bin"),
        _ => None,
    };
    if let Some(extension) = preferred {
        return Some(extension.to_string());
    }
    mime_guess::get_mime_extensions_str(mime_type)
        .and_then(|extensions| extensions.first())
        .map(|extension| format!(".{extension}"))
}

/// MIME type guessed from the file name (`mimetypes.guess_type` table).
pub fn guess_mime_type(filename: &str) -> Option<String> {
    mime_guess::from_path(filename).first_raw().map(str::to_string)
}

/// Telethon's `message.photo` / `message.document` (including a link preview's photo or document).
pub enum MessageFileMedia<'a> {
    Photo(&'a tl::types::Photo),
    Document(&'a tl::types::Document),
}

/// The media of a regular message, or `None` for service messages and messages without media.
pub fn message_media(message: &tl::types::Message) -> Option<&tl::enums::MessageMedia> {
    message.media.as_ref()
}

pub fn message_photo(message: &tl::types::Message) -> Option<&tl::types::Photo> {
    match message.media.as_ref()? {
        tl::enums::MessageMedia::Photo(media) => match media.photo.as_ref()? {
            tl::enums::Photo::Photo(photo) => Some(photo),
            tl::enums::Photo::Empty(_) => None,
        },
        tl::enums::MessageMedia::WebPage(media) => match &media.webpage {
            tl::enums::WebPage::Page(page) => match page.photo.as_ref()? {
                tl::enums::Photo::Photo(photo) => Some(photo),
                tl::enums::Photo::Empty(_) => None,
            },
            _ => None,
        },
        _ => None,
    }
}

pub fn message_document(message: &tl::types::Message) -> Option<&tl::types::Document> {
    match message.media.as_ref()? {
        tl::enums::MessageMedia::Document(media) => match media.document.as_ref()? {
            tl::enums::Document::Document(document) => Some(document),
            tl::enums::Document::Empty(_) => None,
        },
        tl::enums::MessageMedia::WebPage(media) => match &media.webpage {
            tl::enums::WebPage::Page(page) => match page.document.as_ref()? {
                tl::enums::Document::Document(document) => Some(document),
                tl::enums::Document::Empty(_) => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// Telethon `message.file.name`: the `DocumentAttributeFilename` of a document.
pub fn document_filename(document: &tl::types::Document) -> Option<&str> {
    document.attributes.iter().find_map(|attribute| match attribute {
        tl::enums::DocumentAttribute::Filename(name) => Some(name.file_name.as_str()),
        _ => None,
    })
}

pub fn document_is_sticker(document: &tl::types::Document) -> bool {
    document
        .attributes
        .iter()
        .any(|attribute| matches!(attribute, tl::enums::DocumentAttribute::Sticker(_)))
}

pub fn document_is_video(document: &tl::types::Document) -> bool {
    document
        .attributes
        .iter()
        .any(|attribute| matches!(attribute, tl::enums::DocumentAttribute::Video(_)))
}

pub fn document_is_gif(document: &tl::types::Document) -> bool {
    document
        .attributes
        .iter()
        .any(|attribute| matches!(attribute, tl::enums::DocumentAttribute::Animated))
}

/// Telethon `message.audio` or `message.voice`: any `DocumentAttributeAudio`.
pub fn document_is_audio(document: &tl::types::Document) -> bool {
    document
        .attributes
        .iter()
        .any(|attribute| matches!(attribute, tl::enums::DocumentAttribute::Audio(_)))
}

/// Largest downloadable size of a photo: `(thumb type, bytes)` (Telethon's `_get_thumb(..., -1)`).
pub fn largest_photo_size(photo: &tl::types::Photo) -> Option<(String, i64)> {
    photo
        .sizes
        .iter()
        .filter_map(|size| match size {
            tl::enums::PhotoSize::Size(size) => Some((size.r#type.clone(), i64::from(size.size))),
            tl::enums::PhotoSize::Progressive(size) => Some((
                size.r#type.clone(),
                i64::from(size.sizes.iter().copied().max().unwrap_or(0)),
            )),
            tl::enums::PhotoSize::PhotoCachedSize(size) => Some((size.r#type.clone(), size.bytes.len() as i64)),
            _ => None,
        })
        .max_by_key(|(_, bytes)| *bytes)
}

/// Telethon `message.file` (name, extension, MIME type and size) for a photo or document.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageFile {
    pub name: Option<String>,
    pub ext: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<i64>,
}

pub fn message_file(message: &tl::types::Message) -> Option<MessageFile> {
    if let Some(document) = message_document(message) {
        let name = document_filename(document).map(str::to_string);
        let ext = name
            .as_deref()
            .and_then(|name| name.rfind('.').map(|dot| name[dot..].to_string()))
            .or_else(|| guess_extension(&document.mime_type));
        return Some(MessageFile {
            name,
            ext,
            mime_type: Some(document.mime_type.clone()).filter(|mime| !mime.is_empty()),
            size: Some(document.size),
        });
    }
    let photo = message_photo(message)?;
    Some(MessageFile {
        name: None,
        ext: Some(".jpg".to_string()),
        mime_type: Some("image/jpeg".to_string()),
        size: largest_photo_size(photo).map(|(_, size)| size),
    })
}

/// Where the bytes of a photo or document live: `(input location, dc id)`.
pub fn file_location(message: &tl::types::Message) -> Option<(tl::enums::InputFileLocation, i32, Option<i64>)> {
    if let Some(document) = message_document(message) {
        return Some((document_location(document), document.dc_id, Some(document.size)));
    }
    let photo = message_photo(message)?;
    let (thumb, size) = largest_photo_size(photo)?;
    Some((
        tl::types::InputPhotoFileLocation {
            id: photo.id,
            access_hash: photo.access_hash,
            file_reference: photo.file_reference.clone(),
            thumb_size: thumb,
        }
        .into(),
        photo.dc_id,
        Some(size),
    ))
}

pub fn document_location(document: &tl::types::Document) -> tl::enums::InputFileLocation {
    tl::types::InputDocumentFileLocation {
        id: document.id,
        access_hash: document.access_hash,
        file_reference: document.file_reference.clone(),
        thumb_size: String::new(),
    }
    .into()
}

/// Inline bytes of a cached photo size (nothing to download).
pub fn cached_photo_bytes(message: &tl::types::Message) -> Option<Vec<u8>> {
    let photo = message_photo(message)?;
    let (thumb, _) = largest_photo_size(photo)?;
    photo.sizes.iter().find_map(|size| match size {
        tl::enums::PhotoSize::PhotoCachedSize(cached) if cached.r#type == thumb => Some(cached.bytes.clone()),
        _ => None,
    })
}

/// A listed message: a regular message, or a service message (Telethon `message.action is not None`).
pub enum RawMessage {
    Message(Box<tl::types::Message>),
    Service(Box<tl::types::MessageService>),
}

impl RawMessage {
    pub fn id(&self) -> i32 {
        match self {
            Self::Message(message) => message.id,
            Self::Service(message) => message.id,
        }
    }

    pub fn date(&self) -> i32 {
        match self {
            Self::Message(message) => message.date,
            Self::Service(message) => message.date,
        }
    }

    /// When the content was first sent: a forward keeps the original message's date (when it is earlier), so
    /// photos forwarded today from an old chat still carry the day they were taken or shared.
    pub fn original_date(&self) -> i32 {
        match self {
            Self::Message(message) => match &message.fwd_from {
                Some(tl::enums::MessageFwdHeader::Header(header)) if header.date > 0 => header.date.min(message.date),
                _ => message.date,
            },
            Self::Service(message) => message.date,
        }
    }

    pub fn regular(&self) -> Option<&tl::types::Message> {
        match self {
            Self::Message(message) => Some(message),
            Self::Service(_) => None,
        }
    }

    pub fn peer_id(&self) -> &tl::enums::Peer {
        match self {
            Self::Message(message) => &message.peer_id,
            Self::Service(message) => &message.peer_id,
        }
    }
}

pub fn raw_message(message: tl::enums::Message) -> Option<RawMessage> {
    match message {
        tl::enums::Message::Message(message) => Some(RawMessage::Message(Box::new(message))),
        tl::enums::Message::Service(message) => Some(RawMessage::Service(Box::new(message))),
        tl::enums::Message::Empty(_) => None,
    }
}

/// `(messages, chats, users)` of any `messages.Messages` answer (`NotModified` → nothing).
pub fn split_messages(
    messages: tl::enums::messages::Messages,
) -> (Vec<tl::enums::Message>, Vec<tl::enums::Chat>, Vec<tl::enums::User>) {
    match messages {
        tl::enums::messages::Messages::Messages(page) => (page.messages, page.chats, page.users),
        tl::enums::messages::Messages::Slice(page) => (page.messages, page.chats, page.users),
        tl::enums::messages::Messages::ChannelMessages(page) => (page.messages, page.chats, page.users),
        tl::enums::messages::Messages::NotModified(_) => (Vec::new(), Vec::new(), Vec::new()),
    }
}

/// What an answer to a request by id says about one message.
pub enum FoundMessage {
    Here(RawMessage),
    /// `messageEmpty` for exactly this id: Telegram says there is no such message (any more).
    Deleted,
    /// The answer does not mention it, which says nothing about the message.
    Unanswered,
}

impl FoundMessage {
    pub fn here(&self) -> Option<&RawMessage> {
        match self {
            Self::Here(message) => Some(message),
            Self::Deleted | Self::Unanswered => None,
        }
    }
}

/// What `messages` (an answer to a request for `ids`) says about each id, in order.
pub fn found_messages(messages: Vec<tl::enums::Message>, ids: &[i32]) -> Vec<FoundMessage> {
    let deleted: HashSet<i32> = messages
        .iter()
        .filter_map(|message| match message {
            tl::enums::Message::Empty(empty) => Some(empty.id),
            _ => None,
        })
        .collect();
    let mut found: Vec<RawMessage> = messages.into_iter().filter_map(raw_message).collect();
    ids.iter()
        .map(|id| match found.iter().position(|message| message.id() == *id) {
            Some(index) => FoundMessage::Here(found.swap_remove(index)),
            None if deleted.contains(id) => FoundMessage::Deleted,
            None => FoundMessage::Unanswered,
        })
        .collect()
}

/// `channels.getMessages`/`messages.getMessages` for some ids; one result per id, in order (Telethon
/// `get_messages(peer, ids=[...])`).
pub async fn get_messages(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    ids: &[i32],
) -> Result<Vec<FoundMessage>, MtprotoError> {
    let input: Vec<tl::enums::InputMessage> = ids
        .iter()
        .map(|id| tl::types::InputMessageId { id: *id }.into())
        .collect();
    let answer = match input_channel(peer) {
        Some(channel) => {
            client
                .invoke(&tl::functions::channels::GetMessages { channel, id: input })
                .await?
        }
        None => {
            client
                .invoke(&tl::functions::messages::GetMessages { id: input })
                .await?
        }
    };
    let (messages, chats, users) = split_messages(answer);
    client.cache_entities(&chats, &users);
    Ok(found_messages(messages, ids))
}

pub async fn get_message(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    id: i32,
) -> Result<FoundMessage, MtprotoError> {
    let found = get_messages(client, peer, &[id]).await?.into_iter().next();
    Ok(found.unwrap_or(FoundMessage::Unanswered))
}

/// One `messages.getHistory` page, newest first, below `offset_id` (0: from the newest).
pub async fn history_page(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    offset_id: i32,
    add_offset: i32,
    limit: i32,
    min_id: i32,
) -> Result<Vec<RawMessage>, MtprotoError> {
    let answer = client
        .invoke(&tl::functions::messages::GetHistory {
            peer: peer.clone(),
            offset_id,
            offset_date: 0,
            add_offset,
            limit,
            max_id: 0,
            min_id,
            hash: 0,
        })
        .await?;
    let (messages, chats, users) = split_messages(answer);
    client.cache_entities(&chats, &users);
    Ok(messages.into_iter().filter_map(raw_message).collect())
}

/// One `messages.search` page with a server-side media filter, newest first, below `offset_id`.
pub async fn search_page(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    filter: tl::enums::MessagesFilter,
    offset_id: i32,
    limit: i32,
) -> Result<Vec<RawMessage>, MtprotoError> {
    let answer = client
        .invoke(&tl::functions::messages::Search {
            peer: peer.clone(),
            q: String::new(),
            from_id: None,
            saved_peer_id: None,
            saved_reaction: None,
            top_msg_id: None,
            filter,
            min_date: 0,
            max_date: 0,
            offset_id,
            add_offset: 0,
            limit,
            max_id: 0,
            min_id: 0,
            hash: 0,
        })
        .await?;
    let (messages, chats, users) = split_messages(answer);
    client.cache_entities(&chats, &users);
    Ok(messages.into_iter().filter_map(raw_message).collect())
}

/// Telethon `iter_messages(peer, min_id=after, reverse=True)`: the next page of messages newer than `after`,
/// oldest first (at most `limit`).
pub async fn messages_after(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    after: i32,
    limit: i32,
) -> Result<Vec<RawMessage>, MtprotoError> {
    let limit = limit.clamp(1, HISTORY_BATCH);
    // `offset_id = after + 1` with `add_offset = -limit` reads the `limit` messages at or above `after + 1`.
    let mut page = history_page(client, peer, after.saturating_add(1), -limit, limit, after).await?;
    page.retain(|message| message.id() > after);
    page.sort_by_key(RawMessage::id);
    Ok(page)
}

/// The message Telegram created for one `random_id` in an `Updates` answer (Telethon `_get_response_message`).
pub fn sent_messages(updates: &tl::enums::Updates, random_ids: &[i64]) -> Vec<Option<RawMessage>> {
    let (list, date): (Vec<tl::enums::Update>, i32) = match updates {
        tl::enums::Updates::UpdateShort(short) => (vec![short.update.clone()], short.date),
        tl::enums::Updates::Combined(combined) => (combined.updates.clone(), combined.date),
        tl::enums::Updates::Updates(full) => (full.updates.clone(), full.date),
        _ => (Vec::new(), 0),
    };
    let _ = date;
    let mut ids_by_random = Vec::new();
    let mut messages: Vec<tl::enums::Message> = Vec::new();
    for update in list {
        match update {
            tl::enums::Update::MessageId(id) => ids_by_random.push((id.random_id, id.id)),
            tl::enums::Update::NewChannelMessage(new) => messages.push(new.message),
            tl::enums::Update::NewMessage(new) => messages.push(new.message),
            _ => {}
        }
    }
    let mut raw: Vec<RawMessage> = messages.into_iter().filter_map(raw_message).collect();
    random_ids
        .iter()
        .map(|random_id| {
            let id = ids_by_random
                .iter()
                .find(|(random, _)| random == random_id)
                .map(|(_, id)| *id)?;
            let index = raw.iter().position(|message| message.id() == id)?;
            Some(raw.swap_remove(index))
        })
        .collect()
}

/// The service message (e.g. "pinned a message") an `Updates` answer created.
pub fn service_message(updates: &tl::enums::Updates) -> Option<tl::types::MessageService> {
    let list: Vec<tl::enums::Update> = match updates {
        tl::enums::Updates::UpdateShort(short) => vec![short.update.clone()],
        tl::enums::Updates::Combined(combined) => combined.updates.clone(),
        tl::enums::Updates::Updates(full) => full.updates.clone(),
        _ => Vec::new(),
    };
    list.into_iter().find_map(|update| match update {
        tl::enums::Update::NewChannelMessage(new) => match new.message {
            tl::enums::Message::Service(service) => Some(service),
            _ => None,
        },
        tl::enums::Update::NewMessage(new) => match new.message {
            tl::enums::Message::Service(service) => Some(service),
            _ => None,
        },
        _ => None,
    })
}

/// Chats and users an `Updates` answer carried (for the entity cache).
pub fn updates_entities(updates: &tl::enums::Updates) -> (Vec<tl::enums::Chat>, Vec<tl::enums::User>) {
    match updates {
        tl::enums::Updates::Combined(combined) => (combined.chats.clone(), combined.users.clone()),
        tl::enums::Updates::Updates(full) => (full.chats.clone(), full.users.clone()),
        _ => (Vec::new(), Vec::new()),
    }
}

/// A random 64-bit id (Telethon `helpers.generate_random_long`).
pub fn random_long() -> i64 {
    rand::random::<i64>()
}

/// Telethon `send_message(peer, text, parse_mode=None, link_preview=False, silent=True)`.
pub async fn send_text(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    text: &str,
    silent: bool,
) -> Result<RawMessage, MtprotoError> {
    let random_id = random_long();
    let updates = client
        .invoke(&tl::functions::messages::SendMessage {
            no_webpage: true,
            silent,
            background: false,
            clear_draft: false,
            noforwards: false,
            update_stickersets_order: false,
            invert_media: false,
            allow_paid_floodskip: false,
            peer: peer.clone(),
            reply_to: None,
            message: text.to_string(),
            random_id,
            reply_markup: None,
            entities: None,
            schedule_date: None,
            schedule_repeat_period: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            allow_paid_stars: None,
            suggested_post: None,
            rich_message: None,
        })
        .await?;
    sent_message(client, peer, &updates, random_id).await
}

/// Telethon `send_file(peer, input_file, force_document=True, attributes=[Filename], mime_type=..., ...)`.
pub async fn send_document(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    file: tl::enums::InputFile,
    filename: &str,
    mime_type: &str,
    caption: &str,
    silent: bool,
) -> Result<RawMessage, MtprotoError> {
    send_media(
        client,
        peer,
        uploaded_document(file, filename, mime_type),
        caption,
        silent,
    )
    .await
}

/// `messages.sendMedia` of any `InputMedia` (an uploaded file, or a document Telegram already has).
pub async fn send_media(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    media: tl::enums::InputMedia,
    caption: &str,
    silent: bool,
) -> Result<RawMessage, MtprotoError> {
    let random_id = random_long();
    let updates = client
        .invoke(&tl::functions::messages::SendMedia {
            silent,
            background: false,
            clear_draft: false,
            noforwards: false,
            update_stickersets_order: false,
            invert_media: false,
            allow_paid_floodskip: false,
            peer: peer.clone(),
            reply_to: None,
            media,
            message: caption.to_string(),
            random_id,
            reply_markup: None,
            entities: None,
            schedule_date: None,
            schedule_repeat_period: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            allow_paid_stars: None,
            suggested_post: None,
        })
        .await?;
    sent_message(client, peer, &updates, random_id).await
}

/// An uploaded file as a playable, streamable video (`sendVideo`): the recipient's app plays it inline instead of
/// showing a file to download.
pub fn uploaded_video(
    file: tl::enums::InputFile,
    filename: &str,
    mime_type: &str,
    duration_ms: i64,
    width: i64,
    height: i64,
) -> tl::enums::InputMedia {
    let side = |value: i64| i32::try_from(value).unwrap_or(0);
    tl::types::InputMediaUploadedDocument {
        nosound_video: false,
        force_file: false,
        spoiler: false,
        file,
        thumb: None,
        mime_type: mime_type.to_string(),
        attributes: vec![
            tl::types::DocumentAttributeVideo {
                round_message: false,
                supports_streaming: true,
                nosound: false,
                duration: duration_ms as f64 / 1000.0,
                w: side(width),
                h: side(height),
                preload_prefix_size: None,
                video_start_ts: None,
                video_codec: None,
            }
            .into(),
            tl::types::DocumentAttributeFilename {
                file_name: filename.to_string(),
            }
            .into(),
        ],
        stickers: None,
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
    }
    .into()
}

/// A document Telegram already has, sent again as it is (no upload; its attributes come with it).
pub fn existing_document(document: &tl::types::Document) -> tl::enums::InputMedia {
    tl::types::InputMediaDocument {
        spoiler: false,
        id: tl::types::InputDocument {
            id: document.id,
            access_hash: document.access_hash,
            file_reference: document.file_reference.clone(),
        }
        .into(),
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
        query: None,
    }
    .into()
}

pub fn uploaded_document(file: tl::enums::InputFile, filename: &str, mime_type: &str) -> tl::enums::InputMedia {
    tl::types::InputMediaUploadedDocument {
        nosound_video: false,
        force_file: true,
        spoiler: false,
        file,
        thumb: None,
        mime_type: mime_type.to_string(),
        attributes: vec![
            tl::types::DocumentAttributeFilename {
                file_name: filename.to_string(),
            }
            .into(),
        ],
        stickers: None,
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
    }
    .into()
}

/// Telethon `send_file(peer, [handles...], force_document=True, silent=True)`: every file goes through
/// `messages.uploadMedia` first, then one `messages.sendMultiMedia` album. Messages come back in input order.
pub async fn send_album(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    files: Vec<(tl::enums::InputFile, String)>,
    silent: bool,
) -> Result<Vec<RawMessage>, MtprotoError> {
    let mut multi_media = Vec::with_capacity(files.len());
    let mut random_ids = Vec::with_capacity(files.len());
    for (file, name) in files {
        let mime_type = guess_mime_type(&name).unwrap_or_else(|| "application/octet-stream".to_string());
        let uploaded = client
            .invoke(&tl::functions::messages::UploadMedia {
                business_connection_id: None,
                peer: peer.clone(),
                media: uploaded_document(file, &name, &mime_type),
            })
            .await?;
        let document = match uploaded {
            tl::enums::MessageMedia::Document(media) => match media.document {
                Some(tl::enums::Document::Document(document)) => document,
                _ => return Err(storage_unavailable().into()),
            },
            _ => return Err(storage_unavailable().into()),
        };
        let random_id = random_long();
        random_ids.push(random_id);
        multi_media.push(
            tl::types::InputSingleMedia {
                media: tl::types::InputMediaDocument {
                    spoiler: false,
                    id: tl::types::InputDocument {
                        id: document.id,
                        access_hash: document.access_hash,
                        file_reference: document.file_reference,
                    }
                    .into(),
                    video_cover: None,
                    video_timestamp: None,
                    ttl_seconds: None,
                    query: None,
                }
                .into(),
                random_id,
                message: String::new(),
                entities: None,
            }
            .into(),
        );
    }
    let updates = client
        .invoke(&tl::functions::messages::SendMultiMedia {
            silent,
            background: false,
            clear_draft: false,
            noforwards: false,
            update_stickersets_order: false,
            invert_media: false,
            allow_paid_floodskip: false,
            peer: peer.clone(),
            reply_to: None,
            multi_media,
            schedule_date: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            allow_paid_stars: None,
        })
        .await?;
    let (chats, users) = updates_entities(&updates);
    client.cache_entities(&chats, &users);
    let found = sent_messages(&updates, &random_ids);
    let mut messages = Vec::with_capacity(found.len());
    for (message, random_id) in found.into_iter().zip(&random_ids) {
        match message {
            Some(message) => messages.push(message),
            None => {
                let _ = random_id;
                return Err(storage_unavailable().into());
            }
        }
    }
    Ok(messages)
}

async fn sent_message(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    updates: &tl::enums::Updates,
    random_id: i64,
) -> Result<RawMessage, MtprotoError> {
    let (chats, users) = updates_entities(updates);
    client.cache_entities(&chats, &users);
    if let Some(Some(message)) = sent_messages(updates, &[random_id]).into_iter().next() {
        return Ok(message);
    }
    // Private chats answer with `updateShortSentMessage` (id and date only): fetch the full message.
    if let tl::enums::Updates::UpdateShortSentMessage(short) = updates
        && let FoundMessage::Here(message) = get_message(client, peer, short.id).await?
    {
        return Ok(message);
    }
    Err(storage_unavailable().into())
}

/// Telethon `pin_message(peer, id, notify=False)`: returns the "pinned a message" service message, if any.
pub async fn pin_message(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    id: i32,
) -> Result<Option<tl::types::MessageService>, MtprotoError> {
    let updates = client
        .invoke(&tl::functions::messages::UpdatePinnedMessage {
            silent: true,
            unpin: false,
            pm_oneside: false,
            peer: peer.clone(),
            id,
        })
        .await?;
    Ok(service_message(&updates))
}

/// Telethon `unpin_message(peer, id)`.
pub async fn unpin_message(client: &MtprotoClient, peer: &tl::enums::InputPeer, id: i32) -> Result<(), MtprotoError> {
    client
        .invoke(&tl::functions::messages::UpdatePinnedMessage {
            silent: true,
            unpin: true,
            pm_oneside: false,
            peer: peer.clone(),
            id,
        })
        .await?;
    Ok(())
}

/// Telethon `delete_messages(channel, ids)` in chunks of 100, for channels only: ids outside a channel name messages
/// of the person's own chats, which Bento never deletes.
pub async fn delete_messages(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    ids: &[i32],
) -> Result<(), MtprotoError> {
    let channel = input_channel(peer).ok_or_else(|| MtprotoError::Domain(not_a_channel()))?;
    for chunk in ids.chunks(DELETE_BATCH) {
        client
            .invoke(&tl::functions::channels::DeleteMessages {
                channel: channel.clone(),
                id: chunk.to_vec(),
            })
            .await?;
    }
    Ok(())
}

/// [`delete_messages`] that leaves in place the ones this person may not delete.
pub async fn delete_allowed_messages(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    ids: &[i32],
) -> Result<(), MtprotoError> {
    for chunk in ids.chunks(DELETE_BATCH) {
        match delete_messages(client, channel, chunk).await {
            Err(error) if error.is(DELETE_FORBIDDEN) => {}
            other => {
                other?;
                continue;
            }
        }
        // One such message fails the whole request.
        for id in chunk {
            match delete_messages(client, channel, &[*id]).await {
                Err(error) if error.is(DELETE_FORBIDDEN) => {}
                other => other?,
            }
        }
    }
    Ok(())
}

fn not_a_channel() -> DomainError {
    DomainError::validation_failed("Messages are only deleted in channels", None)
}

/// `channels.getFullChannel` → the channel's full info (`about`, `pinned_msg_id`).
pub async fn full_channel(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
) -> Result<tl::types::ChannelFull, MtprotoError> {
    let input = input_channel(channel).ok_or_else(|| MtprotoError::Domain(storage_unavailable()))?;
    let tl::enums::messages::ChatFull::Full(full) = client
        .invoke(&tl::functions::channels::GetFullChannel { channel: input })
        .await?;
    client.cache_entities(&full.chats, &full.users);
    match full.full_chat {
        tl::enums::ChatFull::ChannelFull(channel) => Ok(channel),
        _ => Err(storage_unavailable().into()),
    }
}

/// One dialog as Telethon's `Dialog` exposed it.
#[derive(Debug, Clone)]
pub struct DialogInfo {
    /// Marked peer id (`dialog.id`).
    pub id: i64,
    /// Telethon `dialog.name` (`utils.get_display_name`).
    pub name: String,
    pub input_peer: Option<tl::enums::InputPeer>,
    pub entity: DialogEntity,
}

#[derive(Debug, Clone)]
pub enum DialogEntity {
    User {
        is_self: bool,
    },
    Channel {
        broadcast: bool,
        creator: bool,
        title: String,
    },
    Chat,
    Other,
}

/// Telethon `iter_dialogs(limit=...)`: every dialog (archived included), most recent first.
pub async fn iter_dialogs(client: &MtprotoClient, limit: Option<usize>) -> Result<Vec<DialogInfo>, MtprotoError> {
    let mut dialogs: Vec<DialogInfo> = Vec::new();
    let mut seen = HashSet::new();
    let mut offset_date = 0;
    let mut offset_id = 0;
    let mut offset_peer: tl::enums::InputPeer = tl::enums::InputPeer::Empty;
    loop {
        let wanted = limit
            .map(|limit| limit.saturating_sub(dialogs.len()))
            .unwrap_or(DIALOG_BATCH as usize);
        if wanted == 0 {
            break;
        }
        let batch = (wanted as i32).clamp(1, DIALOG_BATCH);
        let answer = client
            .invoke(&tl::functions::messages::GetDialogs {
                exclude_pinned: false,
                folder_id: None,
                offset_date,
                offset_id,
                offset_peer: offset_peer.clone(),
                limit: batch,
                hash: 0,
            })
            .await?;
        let (raw_dialogs, messages, chats, users, complete) = match answer {
            tl::enums::messages::Dialogs::Dialogs(page) => (page.dialogs, page.messages, page.chats, page.users, true),
            tl::enums::messages::Dialogs::Slice(page) => (page.dialogs, page.messages, page.chats, page.users, false),
            tl::enums::messages::Dialogs::NotModified(_) => break,
        };
        client.cache_entities(&chats, &users);
        let received = raw_dialogs.len();
        let mut last: Option<(i32, i32, tl::enums::InputPeer)> = None;
        for dialog in raw_dialogs {
            let tl::enums::Dialog::Dialog(dialog) = dialog else {
                continue;
            };
            let id = marked_peer_id(&dialog.peer);
            let info = dialog_info(id, &chats, &users);
            let top = messages.iter().find_map(|message| match message {
                tl::enums::Message::Message(m) if m.id == dialog.top_message && marked_peer_id(&m.peer_id) == id => {
                    Some(m.date)
                }
                tl::enums::Message::Service(m) if m.id == dialog.top_message && marked_peer_id(&m.peer_id) == id => {
                    Some(m.date)
                }
                _ => None,
            });
            if let (Some(date), Some(peer)) = (top, info.input_peer.clone()) {
                last = Some((date, dialog.top_message, peer));
            }
            if seen.insert(id) {
                dialogs.push(info);
                if limit.is_some_and(|limit| dialogs.len() >= limit) {
                    break;
                }
            }
        }
        if complete || received < batch as usize {
            break;
        }
        match last {
            Some((date, id, peer)) => {
                offset_date = date;
                offset_id = id;
                offset_peer = peer;
            }
            None => break,
        }
    }
    Ok(dialogs)
}

fn dialog_info(id: i64, chats: &[tl::enums::Chat], users: &[tl::enums::User]) -> DialogInfo {
    for user in users {
        if let tl::enums::User::User(raw) = user
            && raw.id == id
        {
            let name = [raw.first_name.as_deref(), raw.last_name.as_deref()]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            return DialogInfo {
                id,
                name,
                input_peer: input_peer_of_user(user).map(|(_, peer)| peer),
                entity: DialogEntity::User { is_self: raw.is_self },
            };
        }
    }
    for chat in chats {
        let Some((chat_id, peer)) =
            input_peer_of_chat(chat).or_else(|| chat_marked_id(chat).map(|cid| (cid, tl::enums::InputPeer::Empty)))
        else {
            continue;
        };
        if chat_id != id {
            continue;
        }
        let input_peer = Some(peer).filter(|peer| !matches!(peer, tl::enums::InputPeer::Empty));
        return match chat {
            tl::enums::Chat::Channel(channel) => DialogInfo {
                id,
                name: channel.title.clone(),
                input_peer,
                entity: DialogEntity::Channel {
                    broadcast: channel.broadcast,
                    creator: channel.creator,
                    title: channel.title.clone(),
                },
            },
            tl::enums::Chat::ChannelForbidden(channel) => DialogInfo {
                id,
                name: channel.title.clone(),
                input_peer,
                entity: DialogEntity::Channel {
                    broadcast: channel.broadcast,
                    creator: false,
                    title: channel.title.clone(),
                },
            },
            tl::enums::Chat::Chat(group) => DialogInfo {
                id,
                name: group.title.clone(),
                input_peer,
                entity: DialogEntity::Chat,
            },
            tl::enums::Chat::Forbidden(group) => DialogInfo {
                id,
                name: group.title.clone(),
                input_peer,
                entity: DialogEntity::Chat,
            },
            _ => DialogInfo {
                id,
                name: String::new(),
                input_peer,
                entity: DialogEntity::Other,
            },
        };
    }
    DialogInfo {
        id,
        name: String::new(),
        input_peer: None,
        entity: DialogEntity::Other,
    }
}

fn chat_marked_id(chat: &tl::enums::Chat) -> Option<i64> {
    match chat {
        tl::enums::Chat::Channel(channel) => Some(super::client::marked_channel_id(channel.id)),
        tl::enums::Chat::Chat(group) => Some(super::client::marked_chat_id(group.id)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_follow_mimetypes_for_common_types() {
        assert_eq!(guess_extension("image/jpeg").as_deref(), Some(".jpg"));
        assert_eq!(guess_extension("video/mp4").as_deref(), Some(".mp4"));
        assert_eq!(guess_mime_type("a.pdf").as_deref(), Some("application/pdf"));
        assert_eq!(guess_mime_type("x.bpart"), None);
    }

    #[test]
    fn only_an_empty_message_with_the_asked_id_is_deleted() {
        let empty = |id: i32| -> tl::enums::Message { tl::types::MessageEmpty { id, peer_id: None }.into() };
        let shapes = |messages: Vec<tl::enums::Message>, ids: &[i32]| -> Vec<&'static str> {
            found_messages(messages, ids)
                .iter()
                .map(|found| match found {
                    FoundMessage::Here(_) => "here",
                    FoundMessage::Deleted => "deleted",
                    FoundMessage::Unanswered => "unanswered",
                })
                .collect()
        };
        assert_eq!(
            shapes(vec![empty(3), service(1)], &[1, 2, 3]),
            ["here", "unanswered", "deleted"]
        );
        assert_eq!(shapes(vec![empty(4)], &[5]), ["unanswered"]);
        let (messages, _, _) = split_messages(tl::types::messages::MessagesNotModified { count: 1 }.into());
        assert_eq!(shapes(messages, &[5]), ["unanswered"]);
    }

    fn service(id: i32) -> tl::enums::Message {
        tl::enums::Message::Service(tl::types::MessageService {
            out: true,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: true,
            post: true,
            legacy: false,
            id,
            from_id: None,
            peer_id: tl::types::PeerChannel { channel_id: 1 }.into(),
            saved_peer_id: None,
            reply_to: None,
            date: 1_700_000_000,
            action: tl::enums::MessageAction::PinMessage,
            reactions: None,
            ttl_period: None,
        })
    }

    #[test]
    fn sent_messages_are_matched_by_random_id() {
        let updates: tl::enums::Updates = tl::types::Updates {
            updates: vec![
                tl::types::UpdateMessageId { id: 11, random_id: 2 }.into(),
                tl::types::UpdateMessageId { id: 10, random_id: 1 }.into(),
                tl::types::UpdateNewChannelMessage {
                    message: service(10),
                    pts: 1,
                    pts_count: 1,
                }
                .into(),
                tl::types::UpdateNewChannelMessage {
                    message: service(11),
                    pts: 2,
                    pts_count: 1,
                }
                .into(),
            ],
            users: Vec::new(),
            chats: Vec::new(),
            date: 0,
            seq: 0,
        }
        .into();
        let found: Vec<Option<i32>> = sent_messages(&updates, &[1, 2, 3])
            .iter()
            .map(|m| m.as_ref().map(RawMessage::id))
            .collect();
        assert_eq!(found, vec![Some(10), Some(11), None]);
        assert_eq!(service_message(&updates).map(|m| m.id), Some(10));
    }
}
