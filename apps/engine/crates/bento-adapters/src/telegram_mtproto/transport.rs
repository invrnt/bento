//! `VaultTransportPort` over MTProto: vault channels, header, Sync channel messages, and the Inbox.
//!
//! Text is always sent without entities: headers and pairing messages are JSON whose base64url values contain
//! `__`, which Markdown would otherwise eat.
//!
//! Bento never edits Sync messages. Any message with an `edit_date` is reported as edited, its document is
//! refused, and an edited pinned header reads as absent (architecture § Sync Protocol).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use grammers_mtsender::InvocationError;
use grammers_tl_types as tl;
use tokio::sync::Notify;
use tracing::{info, warn};

use bento_domain::errors::DomainError;
use bento_domain::sync::{SYNC_MESSAGE_EDITED, SyncMessageKind, SyncMessageRef, sync_message_missing};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{
    CHAT_FOLDER_TITLE, VAULT_TITLE_PREFIX, VaultChannelCandidate, VaultChannelRole, VaultLayout, channel_about,
    channel_title, discover_vault_layouts, parse_channel_marker,
};
use bento_ports::telegram::{OnChannel, VaultTransportPort};

use super::client::{MAX_CHUNK_SIZE, MtprotoClient, input_peer_of_chat, marked_input_peer_id};
use super::errors::{MtprotoError, is_flood_domain_error, storage_unavailable};
use super::media::{media_of, own_reactions};
use super::messages::{
    DialogEntity, FoundMessage, HISTORY_BATCH, RawMessage, cached_photo_bytes, delete_messages, file_location,
    full_channel, get_message, iter_dialogs, message_document, message_file, messages_after, pin_message,
    send_document, send_text, timestamp, unpin_message, updates_entities,
};
use super::session::MtprotoSession;
use super::upload::upload_bytes;

pub const MAX_TEXT_CHARS: usize = 4096;
pub const MUTE_FOREVER: i32 = i32::MAX;
pub const ARCHIVE_FOLDER_ID: i32 = 1;
pub const FIRST_CUSTOM_FILTER_ID: i32 = 2;
pub const MAX_FILTER_ID: i32 = 255;
pub const FILE_REFERENCE_RETRIES: u32 = 2;

/// What one mounted space waits on. Each has its own `Notify`, so its waiter never takes another space's wake-up.
#[derive(Default)]
struct Watched {
    activity: Arc<Notify>,
    /// The client the listener is registered on, and its id.
    listening: Option<(MtprotoClient, u64)>,
}

pub struct MtprotoVaultTransport {
    session: Arc<MtprotoSession>,
    /// By (Sync, Inbox) channel ids.
    watched: parking_lot::Mutex<HashMap<(i64, i64), Watched>>,
}

impl MtprotoVaultTransport {
    pub fn new(session: Arc<MtprotoSession>) -> Self {
        Self {
            session,
            watched: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    pub fn session(&self) -> &Arc<MtprotoSession> {
        &self.session
    }

    async fn delete(&self, channel_id: i64, message_ids: &[i64]) -> Result<(), DomainError> {
        if message_ids.is_empty() {
            return Ok(());
        }
        let ids: Vec<i32> = message_ids.iter().map(|id| *id as i32).collect();
        let session = &self.session;
        let ids = &ids;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                delete_messages(&client, &channel, ids).await
            })
            .await
    }

    async fn find_vaults_with(&self, client: &MtprotoClient) -> Result<Vec<VaultLayout>, MtprotoError> {
        let channels = bento_channels(&self.session, client).await?;
        Ok(discover_vault_layouts(channels.iter().map(|(candidate, _)| candidate)))
    }

    async fn create_vault_with(
        &self,
        client: &MtprotoClient,
        vault_id: &str,
        on_channel: Option<&OnChannel>,
    ) -> Result<VaultLayout, MtprotoError> {
        let mut existing: Vec<(VaultChannelRole, i64, tl::enums::InputPeer)> = Vec::new();
        for (candidate, peer) in bento_channels(&self.session, client).await? {
            if let Some((role, id)) = parse_channel_marker(&candidate.about)
                && id == vault_id
                && !existing.iter().any(|(known, _, _)| *known == role)
            {
                existing.push((role, candidate.channel_id, peer));
            }
        }
        for role in VaultChannelRole::ALL {
            if !existing.iter().any(|(known, _, _)| known == role) {
                let created = create_broadcast(client, channel_title(*role), channel_about(*role, vault_id)).await?;
                existing.push((*role, created.0, created.1));
            }
            if let Some(callback) = on_channel {
                callback(*role);
            }
        }
        for (_, id, peer) in &existing {
            self.session.remember_peer(*id, peer.clone());
            mute(client, peer).await?;
        }
        let folders = existing
            .iter()
            .map(|(role, _, peer)| {
                let archived = *role != VaultChannelRole::Inbox;
                (peer.clone(), if archived { ARCHIVE_FOLDER_ID } else { 0 })
            })
            .collect();
        set_peer_folders(client, folders).await?;
        let peers: Vec<tl::enums::InputPeer> = existing.iter().map(|(_, _, peer)| peer.clone()).collect();
        {
            let _guard = self.session.folder_lock.lock().await;
            cosmetic(add_to_folder(client, &peers).await, "folder")?;
        }
        let id_of = |role: VaultChannelRole| {
            existing
                .iter()
                .find(|(known, _, _)| *known == role)
                .map(|(_, id, _)| *id)
                .unwrap_or_default()
        };
        Ok(VaultLayout {
            vault_id: vault_id.to_string(),
            files_channel_id: id_of(VaultChannelRole::Files),
            sync_channel_id: id_of(VaultChannelRole::Sync),
            inbox_channel_id: id_of(VaultChannelRole::Inbox),
        })
    }

    /// Listen for `layout` on `client`; the answer is notified of every new message.
    fn watch(&self, client: &MtprotoClient, layout: &VaultLayout) -> Arc<Notify> {
        let mut watched = self.watched.lock();
        for entry in watched.values_mut() {
            if let Some((previous, listener)) = entry.listening.take_if(|(known, _)| !known.same(client)) {
                previous.remove_channel_listener(listener);
            }
        }
        let entry = watched
            .entry((layout.sync_channel_id, layout.inbox_channel_id))
            .or_default();
        if entry.listening.is_none() {
            let listener = client.add_channel_listener(watched_channels(layout), Arc::clone(&entry.activity));
            entry.listening = Some((client.clone(), listener));
        }
        Arc::clone(&entry.activity)
    }
}

#[async_trait]
impl VaultTransportPort for MtprotoVaultTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        self.session
            .call(|client| async move { self.find_vaults_with(&client).await })
            .await
    }

    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        let marker = parse_channel_marker(&channel_about(VaultChannelRole::Sync, vault_id));
        if marker != Some((VaultChannelRole::Sync, vault_id.to_string())) {
            return Err(DomainError::validation_failed(
                "Vault ids look like vlt_<id>",
                bento_domain::details! {"vault_id" => vault_id},
            ));
        }
        let on_channel = on_channel.as_ref();
        self.session
            .call(|client| async move { self.create_vault_with(&client, vault_id, on_channel).await })
            .await
    }

    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let full = full_channel(&client, &channel).await?;
                let Some(pinned) = full.pinned_msg_id.filter(|id| *id != 0) else {
                    return Ok(None);
                };
                let message = match get_message(&client, &channel, pinned).await? {
                    FoundMessage::Here(RawMessage::Message(message)) => message,
                    FoundMessage::Here(RawMessage::Service(_)) | FoundMessage::Deleted => return Ok(None),
                    // No answer is not "this vault has no header".
                    FoundMessage::Unanswered => return Err(storage_unavailable().into()),
                };
                if message.media.is_some() {
                    return Ok(None);
                }
                if edited(&message) {
                    warn!(
                        "Integrity: the pinned vault header {} was edited; it is ignored",
                        message.id
                    );
                    return Ok(None);
                }
                Ok(Some(message.message.clone()).filter(|text| !text.is_empty()))
            })
            .await
    }

    async fn pinned_message_id(&self, layout: &VaultLayout) -> Result<Option<i64>, DomainError> {
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let full = full_channel(&client, &channel).await?;
                Ok(full.pinned_msg_id.filter(|id| *id != 0).map(i64::from))
            })
            .await
    }

    async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        check_text(text)?;
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let full = full_channel(&client, &channel).await?;
                let previous = full.pinned_msg_id.filter(|id| *id != 0);
                let message = send_text(&client, &channel, text, true).await?;
                let service = pin_message(&client, &channel, message.id()).await?;
                if let Some(service) = service {
                    best_effort(delete_messages(&client, &channel, &[service.id]).await)?;
                }
                if let Some(previous) = previous
                    && previous != message.id()
                {
                    best_effort(unpin_message(&client, &channel, previous).await)?;
                }
                Ok(i64::from(message.id()))
            })
            .await
    }

    async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        if kind.suffix().is_empty() {
            return Err(DomainError::validation_failed(
                "This Sync message kind is posted as text",
                bento_domain::details! {"kind" => kind.as_str()},
            ));
        }
        let filename = format!("{}{}", uuid::Uuid::new_v4(), kind.suffix());
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        let filename = &filename;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let file = upload_bytes(&client, payload, filename).await?;
                let message =
                    send_document(&client, &channel, file, filename, "application/octet-stream", "", true).await?;
                Ok(SyncMessageRef {
                    message_id: i64::from(message.id()),
                    kind,
                    filename: filename.clone(),
                    size_bytes: payload.len() as i64,
                    created_at: timestamp(message.date()),
                    text: None,
                    edited: false,
                })
            })
            .await
    }

    async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        check_text(text)?;
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let message = send_text(&client, &channel, text, true).await?;
                Ok(SyncMessageRef {
                    message_id: i64::from(message.id()),
                    kind,
                    filename: String::new(),
                    size_bytes: text.len() as i64,
                    created_at: timestamp(message.date()),
                    text: Some(text.to_string()),
                    edited: false,
                })
            })
            .await
    }

    async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let mut refs = Vec::new();
                let mut cursor = after_message_id as i32;
                loop {
                    let page = messages_after(&client, &channel, cursor, HISTORY_BATCH).await?;
                    let received = page.len();
                    for message in &page {
                        cursor = cursor.max(message.id());
                        if let Some(reference) = sync_ref(message) {
                            refs.push(reference);
                            if refs.len() as i64 >= limit {
                                return Ok(refs);
                            }
                        }
                    }
                    if received < HISTORY_BATCH as usize {
                        return Ok(refs);
                    }
                }
            })
            .await
    }

    async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        let session = &self.session;
        let channel_id = layout.sync_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let data = download_message(
                    &client,
                    &channel,
                    message_id as i32,
                    DownloadTarget::Memory,
                    max_bytes,
                    true,
                )
                .await?
                .into_bytes();
                if let Some(max_bytes) = max_bytes
                    && data.len() as i64 > max_bytes
                {
                    return Err(size_limit_error(max_bytes).into());
                }
                Ok(data)
            })
            .await
    }

    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.delete(layout.sync_channel_id, message_ids).await
    }

    /// New-message updates for the Sync and Inbox channels wake the caller; otherwise the timeout elapses.
    async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        let client = self.session.authorized_client().await?;
        let activity = self.watch(&client, layout);
        let timeout = Duration::from_secs_f64(timeout_seconds.max(0.0));
        Ok(tokio::time::timeout(timeout, activity.notified()).await.is_ok())
    }

    async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        let session = &self.session;
        let channel_id = layout.inbox_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let mut items = Vec::new();
                let mut cursor = after_message_id as i32;
                loop {
                    let page = messages_after(&client, &channel, cursor, HISTORY_BATCH).await?;
                    let received = page.len();
                    for message in &page {
                        cursor = cursor.max(message.id());
                        let Some(regular) = message.regular() else { continue };
                        let Some(media) = media_of(regular) else { continue };
                        items.push(InboxItem {
                            message_id: i64::from(regular.id),
                            kind: media.kind,
                            filename: media.filename,
                            mime_type: media.mime_type,
                            size_bytes: media.size_bytes,
                            date: timestamp(regular.date),
                            reactions: own_reactions(regular),
                        });
                        if items.len() as i64 >= limit {
                            return Ok(items);
                        }
                    }
                    if received < HISTORY_BATCH as usize {
                        return Ok(items);
                    }
                }
            })
            .await
    }

    async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        let session = &self.session;
        let channel_id = layout.inbox_channel_id;
        self.session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                download_message(
                    &client,
                    &channel,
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

    async fn react_inbox_item(&self, layout: &VaultLayout, message_id: i64, emoji: &str) -> Result<(), DomainError> {
        let session = &self.session;
        let channel_id = layout.inbox_channel_id;
        let accepted = self
            .session
            .call(move |client| async move {
                let channel = session.input_peer(&client, channel_id).await?;
                let result = client
                    .invoke(&tl::functions::messages::SendReaction {
                        big: false,
                        add_to_recent: false,
                        peer: channel,
                        msg_id: message_id as i32,
                        reaction: Some(vec![
                            tl::types::ReactionEmoji {
                                emoticon: emoji.to_string(),
                            }
                            .into(),
                        ]),
                    })
                    .await;
                match result {
                    Ok(_) => Ok(true),
                    Err(error)
                        if error.is("REACTION_INVALID")
                            || error.is("REACTION_EMPTY")
                            || error.is("REACTIONS_TOO_MANY") =>
                    {
                        Ok(false)
                    }
                    Err(error) => Err(error),
                }
            })
            .await?;
        if !accepted {
            return Err(DomainError::validation_failed(
                "This reaction is not allowed in the Inbox",
                bento_domain::details! {"reason" => "reaction_invalid"},
            ));
        }
        Ok(())
    }

    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.delete(layout.inbox_channel_id, message_ids).await
    }
}

/// The channels whose messages wake a waiter: a shared space has no Inbox (id 0).
fn watched_channels(layout: &VaultLayout) -> HashSet<i64> {
    [layout.sync_channel_id, layout.inbox_channel_id]
        .into_iter()
        .filter(|id| *id != 0)
        .collect()
}

/// Creator-owned broadcast channels titled `Bento…`, with their full `about` text.
pub(super) async fn bento_channels(
    session: &MtprotoSession,
    client: &MtprotoClient,
) -> Result<Vec<(VaultChannelCandidate, tl::enums::InputPeer)>, MtprotoError> {
    let mut found = Vec::new();
    for dialog in iter_dialogs(client, None).await? {
        let DialogEntity::Channel {
            broadcast,
            creator,
            title,
        } = &dialog.entity
        else {
            continue;
        };
        if !broadcast || !creator || !title.starts_with(VAULT_TITLE_PREFIX) {
            continue;
        }
        let Some(peer) = dialog.input_peer.clone() else {
            continue;
        };
        let full = full_channel(client, &peer).await?;
        session.remember_peer(dialog.id, peer.clone());
        found.push((
            VaultChannelCandidate {
                channel_id: dialog.id,
                title: title.clone(),
                about: full.about,
                creator: true,
            },
            peer,
        ));
    }
    Ok(found)
}

/// A new private broadcast channel: its marked id and input peer.
pub(super) async fn create_broadcast(
    client: &MtprotoClient,
    title: &str,
    about: String,
) -> Result<(i64, tl::enums::InputPeer), MtprotoError> {
    let updates = client
        .invoke(&tl::functions::channels::CreateChannel {
            broadcast: true,
            megagroup: false,
            for_import: false,
            forum: false,
            title: title.to_string(),
            about,
            geo_point: None,
            address: None,
            ttl_period: None,
        })
        .await?;
    let (chats, users) = updates_entities(&updates);
    client.cache_entities(&chats, &users);
    chats
        .iter()
        .filter(|chat| matches!(chat, tl::enums::Chat::Channel(_)))
        .find_map(input_peer_of_chat)
        .ok_or_else(|| MtprotoError::Domain(storage_unavailable()))
}

/// Silence a channel for good (cosmetic).
pub(super) async fn mute(client: &MtprotoClient, peer: &tl::enums::InputPeer) -> Result<(), MtprotoError> {
    cosmetic(
        client
            .invoke(&tl::functions::account::UpdateNotifySettings {
                peer: tl::types::InputNotifyPeer { peer: peer.clone() }.into(),
                settings: tl::types::InputPeerNotifySettings {
                    show_previews: Some(false),
                    silent: Some(true),
                    mute_until: Some(MUTE_FOREVER),
                    sound: None,
                    stories_muted: None,
                    stories_hide_sender: None,
                    stories_sound: None,
                }
                .into(),
            })
            .await
            .map(|_| ()),
        "mute",
    )
}

/// Move channels to the archive (`ARCHIVE_FOLDER_ID`) or out of it (0) (cosmetic).
pub(super) async fn set_peer_folders(
    client: &MtprotoClient,
    folders: Vec<(tl::enums::InputPeer, i32)>,
) -> Result<(), MtprotoError> {
    let folder_peers = folders
        .into_iter()
        .map(|(peer, folder_id)| tl::types::InputFolderPeer { peer, folder_id }.into())
        .collect();
    cosmetic(
        client
            .invoke(&tl::functions::folders::EditPeerFolders { folder_peers })
            .await
            .map(|_| ()),
        "archive",
    )
}

/// Put Bento's channels in a chat folder titled `Bento` (created when missing).
pub(super) async fn add_to_folder(client: &MtprotoClient, peers: &[tl::enums::InputPeer]) -> Result<(), MtprotoError> {
    let tl::enums::messages::DialogFilters::Filters(result) =
        client.invoke(&tl::functions::messages::GetDialogFilters {}).await?;
    let filters = result.filters;
    let folder = filters.iter().find_map(|item| match item {
        tl::enums::DialogFilter::Filter(filter) if filter_title(filter) == CHAT_FOLDER_TITLE => Some(filter.clone()),
        _ => None,
    });
    let (filter_id, include, pinned, exclude) = match &folder {
        Some(folder) => {
            let known: HashSet<Option<i64>> = folder.include_peers.iter().map(marked_input_peer_id).collect();
            let mut include = folder.include_peers.clone();
            include.extend(
                peers
                    .iter()
                    .filter(|peer| !known.contains(&marked_input_peer_id(peer)))
                    .cloned(),
            );
            if include.len() == folder.include_peers.len() {
                return Ok(());
            }
            (
                folder.id,
                include,
                folder.pinned_peers.clone(),
                folder.exclude_peers.clone(),
            )
        }
        None => {
            let used: HashSet<i32> = filters
                .iter()
                .filter_map(|item| match item {
                    tl::enums::DialogFilter::Filter(filter) => Some(filter.id),
                    tl::enums::DialogFilter::Chatlist(list) => Some(list.id),
                    tl::enums::DialogFilter::Default => None,
                })
                .collect();
            let Some(filter_id) = (FIRST_CUSTOM_FILTER_ID..=MAX_FILTER_ID).find(|value| !used.contains(value)) else {
                return Ok(());
            };
            (filter_id, peers.to_vec(), Vec::new(), Vec::new())
        }
    };
    client
        .invoke(&tl::functions::messages::UpdateDialogFilter {
            id: filter_id,
            filter: Some(
                tl::types::DialogFilter {
                    contacts: false,
                    non_contacts: false,
                    groups: false,
                    broadcasts: false,
                    bots: false,
                    exclude_muted: false,
                    exclude_read: false,
                    exclude_archived: false,
                    title_noanimate: false,
                    id: filter_id,
                    title: tl::types::TextWithEntities {
                        text: CHAT_FOLDER_TITLE.to_string(),
                        entities: Vec::new(),
                    }
                    .into(),
                    emoticon: None,
                    color: None,
                    pinned_peers: pinned,
                    include_peers: include,
                    exclude_peers: exclude,
                }
                .into(),
            ),
        })
        .await?;
    Ok(())
}

/// Where a download goes: a file (`Path`) or memory (`bytes`).
pub enum DownloadTarget {
    Path(PathBuf),
    Memory,
}

pub enum Downloaded {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

impl Downloaded {
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Path(_) => Vec::new(),
        }
    }
}

/// The message whose media can be downloaded, or why there is none.
///
/// Sync readers pass over a `sync_message_missing` for good, so only Telegram saying that the message was deleted is
/// one. Anything else without a document is `storage_unavailable`, to be asked again.
fn downloadable(found: FoundMessage, sync_document: bool) -> Result<Box<tl::types::Message>, DomainError> {
    let message = match found {
        FoundMessage::Here(RawMessage::Message(message)) => message,
        FoundMessage::Deleted if sync_document => return Err(sync_message_missing()),
        _ => return Err(storage_unavailable()),
    };
    if sync_document && edited(&message) {
        return Err(DomainError::integrity(SYNC_MESSAGE_EDITED));
    }
    if message.media.is_none() || (sync_document && message_document(&message).is_none()) {
        return Err(storage_unavailable());
    }
    Ok(message)
}

/// `download_media` of one message, re-fetching it when its file reference expired.
///
/// With `max_bytes`, a document the message reports as larger is refused before anything is downloaded. For a
/// `sync_document`, so is the document of an edited message (`integrity_failed`), and a message that was deleted or
/// has no document fails with `sync_message_missing`.
pub async fn download_message(
    client: &MtprotoClient,
    peer: &tl::enums::InputPeer,
    message_id: i32,
    target: DownloadTarget,
    max_bytes: Option<i64>,
    sync_document: bool,
) -> Result<Downloaded, MtprotoError> {
    for attempt in 0..=FILE_REFERENCE_RETRIES {
        let message = downloadable(get_message(client, peer, message_id).await?, sync_document)?;
        if let Some(max_bytes) = max_bytes {
            let size = message_file(&message).and_then(|file| file.size);
            if size.is_none_or(|size| size > max_bytes) {
                return Err(size_limit_error(max_bytes).into());
            }
        }
        let result = match &target {
            DownloadTarget::Memory => {
                let mut buffer = Vec::new();
                download_message_media(client, &message, &mut |chunk: &[u8]| {
                    buffer.extend_from_slice(chunk);
                    Ok(true)
                })
                .await
                .map(|delivered| delivered.map(|_| Downloaded::Bytes(buffer)))
            }
            DownloadTarget::Path(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut file = std::fs::File::create(path)?;
                download_message_media(client, &message, &mut |chunk: &[u8]| {
                    file.write_all(chunk)?;
                    Ok(true)
                })
                .await
                .map(|delivered| delivered.map(|_| Downloaded::Path(path.clone())))
            }
        };
        match result {
            Ok(Some(downloaded)) => return Ok(downloaded),
            Ok(None) => return Err(storage_unavailable().into()),
            Err(error) if error.is_file_reference() && attempt < FILE_REFERENCE_RETRIES => continue,
            Err(error) => return Err(error),
        }
    }
    Err(storage_unavailable().into())
}

/// Stream the photo or document of `message` into `sink`; `None` when the message has nothing downloadable.
async fn download_message_media(
    client: &MtprotoClient,
    message: &tl::types::Message,
    sink: &mut (dyn FnMut(&[u8]) -> Result<bool, MtprotoError> + Send),
) -> Result<Option<i64>, MtprotoError> {
    if let Some(bytes) = cached_photo_bytes(message) {
        sink(&bytes)?;
        return Ok(Some(bytes.len() as i64));
    }
    let Some((location, dc_id, size)) = file_location(message) else {
        return Ok(None);
    };
    Ok(Some(download_location(client, location, dc_id, 0, size, sink).await?))
}

/// `upload.getFile` from `offset` in 512 KiB requests until the end of the file or until `sink` returns false;
/// returns the bytes delivered. `FILE_MIGRATE_X` moves the download to that DC (with the authorization exported
/// there), as Telethon's exported senders did.
pub async fn download_location(
    client: &MtprotoClient,
    location: tl::enums::InputFileLocation,
    dc_id: i32,
    offset: i64,
    size: Option<i64>,
    sink: &mut (dyn FnMut(&[u8]) -> Result<bool, MtprotoError> + Send),
) -> Result<i64, MtprotoError> {
    let mut dc = if dc_id > 0 { dc_id } else { client.home_dc_id() };
    let mut position = offset;
    let mut delivered = 0i64;
    loop {
        if size.is_some_and(|size| position >= size) {
            return Ok(delivered);
        }
        let request = tl::functions::upload::GetFile {
            precise: false,
            cdn_supported: false,
            location: location.clone(),
            offset: position,
            limit: MAX_CHUNK_SIZE,
        };
        let answer = match client.invoke_in_dc(dc, &request).await {
            Ok(answer) => answer,
            Err(MtprotoError::Invocation(InvocationError::Rpc(error)))
                if error.code == 303 && error.name == "FILE_MIGRATE" =>
            {
                dc = error.value.map(|value| value as i32).unwrap_or(dc);
                continue;
            }
            Err(error) => return Err(error),
        };
        let chunk = match answer {
            tl::enums::upload::File::File(file) => file.bytes,
            tl::enums::upload::File::CdnRedirect(_) => return Err(storage_unavailable().into()),
        };
        let length = chunk.len() as i64;
        if length == 0 {
            return Ok(delivered);
        }
        position += length;
        delivered += length;
        if !sink(&chunk)? {
            return Ok(delivered);
        }
        if length < i64::from(MAX_CHUNK_SIZE) {
            return Ok(delivered);
        }
    }
}

pub fn sync_ref(message: &RawMessage) -> Option<SyncMessageRef> {
    let message = message.regular()?;
    if message_document(message).is_some() {
        let file = message_file(message);
        let filename = file.as_ref().and_then(|file| file.name.clone()).unwrap_or_default();
        let kind = SyncMessageKind::from_filename(&filename)?;
        return Some(SyncMessageRef {
            message_id: i64::from(message.id),
            kind,
            filename,
            size_bytes: file.and_then(|file| file.size).unwrap_or(0),
            created_at: timestamp(message.date),
            text: None,
            edited: edited(message),
        });
    }
    let text = &message.message;
    if text.is_empty() || message.media.is_some() {
        return None;
    }
    let kind = SyncMessageKind::from_text(text)?;
    Some(SyncMessageRef {
        message_id: i64::from(message.id),
        kind,
        filename: String::new(),
        size_bytes: text.len() as i64,
        created_at: timestamp(message.date),
        text: Some(text.clone()),
        edited: edited(message),
    })
}

/// Telegram sets `edit_date` on every edit (even with `edit_hide`); Bento itself never edits Sync messages.
pub fn edited(message: &tl::types::Message) -> bool {
    message.edit_date.is_some()
}

pub fn filter_title(filter: &tl::types::DialogFilter) -> String {
    let tl::enums::TextWithEntities::Entities(title) = &filter.title;
    title.text.clone()
}

pub fn check_text(text: &str) -> Result<(), DomainError> {
    // The length counts code points; Telegram's limit is in UTF-16 units, close enough for JSON text.
    let length = text.chars().count();
    if length > MAX_TEXT_CHARS {
        return Err(DomainError::validation_failed(
            "Telegram message is too long",
            bento_domain::details! {"length" => length},
        ));
    }
    Ok(())
}

fn size_limit_error(max_bytes: i64) -> DomainError {
    DomainError::validation_failed(
        "Sync document exceeds the size limit",
        bento_domain::details! {"max_bytes" => max_bytes},
    )
}

/// Mute/archive/folder are conveniences: a refusal never blocks vault creation (flood waits still surface).
pub(super) fn cosmetic(result: Result<(), MtprotoError>, what: &str) -> Result<(), MtprotoError> {
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.is_flood() => Err(error),
        Err(MtprotoError::Domain(domain)) if is_flood_domain_error(&domain) => Err(MtprotoError::Domain(domain)),
        Err(error) if error.is_rpc() || matches!(error, MtprotoError::Domain(_)) => {
            info!("Vault channel {what} step skipped: {}", error_kind(&error));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn best_effort(result: Result<(), MtprotoError>) -> Result<(), MtprotoError> {
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.is_flood() => Err(error),
        Err(error) if error.is_rpc() => {
            info!("Header housekeeping skipped: {}", error_kind(&error));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn error_kind(error: &MtprotoError) -> String {
    match error {
        MtprotoError::Invocation(InvocationError::Rpc(rpc)) => rpc.name.clone(),
        MtprotoError::Domain(domain) => domain.code.clone(),
        _ => "error".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::messages::{found_messages, split_messages};
    use super::*;

    #[test]
    fn a_forward_keeps_the_date_it_was_first_sent() {
        let mut message = text_message(1, "", None);
        assert_eq!(message.original_date(), 1_700_000_000);
        let RawMessage::Message(inner) = &mut message else {
            unreachable!()
        };
        inner.fwd_from = Some(
            tl::types::MessageFwdHeader {
                imported: false,
                saved_out: false,
                from_id: None,
                from_name: None,
                date: 1_600_000_000,
                channel_post: None,
                post_author: None,
                saved_from_peer: None,
                saved_from_msg_id: None,
                saved_from_id: None,
                saved_from_name: None,
                saved_date: None,
                psa_type: None,
            }
            .into(),
        );
        assert_eq!(message.original_date(), 1_600_000_000);
    }

    fn text_message(id: i32, text: &str, edit_date: Option<i32>) -> RawMessage {
        RawMessage::Message(Box::new(tl::types::Message {
            out: true,
            mentioned: false,
            media_unread: false,
            silent: true,
            post: true,
            from_scheduled: false,
            legacy: false,
            edit_hide: false,
            pinned: false,
            noforwards: false,
            invert_media: false,
            offline: false,
            video_processing_pending: false,
            paid_suggested_post_stars: false,
            paid_suggested_post_ton: false,
            id,
            from_id: None,
            from_boosts_applied: None,
            from_rank: None,
            peer_id: tl::types::PeerChannel { channel_id: 1 }.into(),
            saved_peer_id: None,
            fwd_from: None,
            via_bot_id: None,
            via_business_bot_id: None,
            guestchat_via_from: None,
            reply_to: None,
            date: 1_700_000_000,
            message: text.to_string(),
            media: None,
            reply_markup: None,
            entities: None,
            views: None,
            forwards: None,
            replies: None,
            edit_date,
            post_author: None,
            grouped_id: None,
            reactions: None,
            restriction_reason: None,
            ttl_period: None,
            quick_reply_shortcut_id: None,
            effect: None,
            factcheck: None,
            report_delivery_until_date: None,
            paid_message_stars: None,
            suggested_post: None,
            schedule_repeat_period: None,
            summary_from_language: None,
            rich_message: None,
        }))
    }

    #[test]
    fn text_sync_messages_are_classified_and_edits_reported() {
        let header = text_message(5, r#"{"bento": "vault-header", "v": 1}"#, None);
        let reference = sync_ref(&header).unwrap();
        assert_eq!(reference.kind, SyncMessageKind::Header);
        assert_eq!(reference.message_id, 5);
        assert!(!reference.edited);

        let pairing = text_message(6, r#"{"bento": "pair_request"}"#, Some(1_700_000_100));
        let reference = sync_ref(&pairing).unwrap();
        assert_eq!(reference.kind, SyncMessageKind::Pairing);
        assert!(reference.edited);

        assert!(sync_ref(&text_message(7, "hello", None)).is_none());
        assert!(sync_ref(&text_message(8, "", None)).is_none());
    }

    #[test]
    fn a_shared_space_watches_no_inbox() {
        let layout = |inbox_channel_id: i64| VaultLayout {
            vault_id: "x".to_string(),
            files_channel_id: -1,
            sync_channel_id: -2,
            inbox_channel_id,
        };
        assert_eq!(watched_channels(&layout(-3)), HashSet::from([-2, -3]));
        assert_eq!(watched_channels(&layout(0)), HashSet::from([-2]));
    }

    #[test]
    fn only_a_missing_sync_document_is_missing_for_good() {
        let raw = |message: RawMessage| match message {
            RawMessage::Message(message) => tl::enums::Message::Message(*message),
            RawMessage::Service(message) => tl::enums::Message::Service(*message),
        };
        let with_document = |edit_date: Option<i32>| {
            let RawMessage::Message(mut message) = text_message(5, "", edit_date) else {
                unreachable!()
            };
            let document = tl::types::Document {
                id: 1,
                access_hash: 1,
                file_reference: Vec::new(),
                date: 0,
                mime_type: "application/octet-stream".to_string(),
                size: 10,
                thumbs: None,
                video_thumbs: None,
                dc_id: 2,
                attributes: Vec::new(),
            };
            message.media = Some(
                tl::types::MessageMediaDocument {
                    nopremium: false,
                    spoiler: false,
                    video: false,
                    round: false,
                    voice: false,
                    document: Some(document.into()),
                    alt_documents: None,
                    video_cover: None,
                    video_timestamp: None,
                    ttl_seconds: None,
                }
                .into(),
            );
            tl::enums::Message::Message(*message)
        };
        let service = tl::types::MessageService {
            out: true,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: true,
            post: true,
            legacy: false,
            id: 5,
            from_id: None,
            peer_id: tl::types::PeerChannel { channel_id: 1 }.into(),
            saved_peer_id: None,
            reply_to: None,
            date: 0,
            action: tl::enums::MessageAction::PinMessage,
            reactions: None,
            ttl_period: None,
        };
        let empty = |id: i32| -> tl::enums::Message { tl::types::MessageEmpty { id, peer_id: None }.into() };
        let answer = |messages: Vec<tl::enums::Message>| -> tl::enums::messages::Messages {
            tl::types::messages::Messages {
                messages,
                topics: Vec::new(),
                chats: Vec::new(),
                users: Vec::new(),
            }
            .into()
        };
        let code = |answer: tl::enums::messages::Messages, sync_document: bool| {
            let found = found_messages(split_messages(answer).0, &[5]).remove(0);
            downloadable(found, sync_document).map_or_else(|error| error.code, |_| "ok".to_string())
        };
        let missing = "sync_message_missing";
        let unavailable = "storage_unavailable";
        for (messages, sync, other) in [
            (vec![with_document(None)], "ok", "ok"),
            (vec![with_document(Some(9))], "integrity_failed", "ok"),
            (vec![raw(text_message(5, "hola", None))], unavailable, unavailable),
            (vec![service.into()], unavailable, unavailable),
            (vec![empty(5)], missing, unavailable),
            (vec![empty(6)], unavailable, unavailable),
            (vec![raw(text_message(6, "hola", None))], unavailable, unavailable),
            (Vec::new(), unavailable, unavailable),
        ] {
            assert_eq!(code(answer(messages.clone()), true), sync);
            assert_eq!(code(answer(messages), false), other);
        }
        let unchanged = tl::types::messages::MessagesNotModified { count: 1 };
        assert_eq!(code(unchanged.into(), true), unavailable);
    }

    #[test]
    fn long_texts_are_refused() {
        assert!(check_text(&"x".repeat(MAX_TEXT_CHARS)).is_ok());
        let error = check_text(&"x".repeat(MAX_TEXT_CHARS + 1)).unwrap_err();
        assert_eq!(error.code, "validation_failed");
    }

    #[test]
    fn cosmetic_steps_skip_refusals_but_not_floods() {
        let rpc = |code: i32, message: &str| {
            Err(MtprotoError::Invocation(InvocationError::Rpc(
                grammers_mtsender::RpcError::from(tl::types::RpcError {
                    error_code: code,
                    error_message: message.to_string(),
                }),
            )))
        };
        assert!(cosmetic(rpc(400, "CHAT_ADMIN_REQUIRED"), "mute").is_ok());
        assert!(cosmetic(rpc(420, "FLOOD_WAIT_5"), "mute").is_err());
        assert!(cosmetic(Err(MtprotoError::Timeout), "mute").is_err());
        assert!(best_effort(rpc(400, "MESSAGE_ID_INVALID")).is_ok());
        assert!(best_effort(rpc(420, "FLOOD_WAIT_5")).is_err());
    }
}
