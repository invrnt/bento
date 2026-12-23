use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::time::{Duration, Instant};

use bento_domain::errors::DomainError;
use bento_domain::sync::{SYNC_MESSAGE_EDITED, SyncMessageKind, SyncMessageRef, sync_message_missing};
use bento_domain::telegram::{InboxItem, TelegramChatKind, TelegramMediaKind};
use bento_domain::vault::{
    CHAT_FOLDER_TITLE, VaultChannelCandidate, VaultChannelRole, VaultLayout, channel_about, channel_marker,
    channel_title, discover_vault_layouts, parse_channel_marker,
};
use bento_ports::telegram::{OnChannel, VaultTransportPort};

use super::cloud::{FakeCloud, PostMessageOptions};
use super::model::{
    DocumentUpload, FakeChat, FakeMessage, details, integrity_error, io_error, missing_remote, validation_failed,
};
use super::session::FakeTelegramSession;
use super::store;

const LOG_TARGET: &str = "bento.telegram.fake";

pub struct FakeVaultTransport {
    session: Arc<FakeTelegramSession>,
    /// Highest message id this instance has observed per channel; `wait_for_activity` fires past it.
    seen: Mutex<HashMap<i64, i64>>,
}

impl FakeVaultTransport {
    pub fn new(session: Arc<FakeTelegramSession>) -> Self {
        Self {
            session,
            seen: Mutex::new(HashMap::new()),
        }
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, HashMap<i64, i64>> {
        self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        let dialogs = self.session.call_as(|cloud, actor| cloud.dialogs(Some(actor))).await?;
        let candidates = candidates(&dialogs);
        Ok(discover_vault_layouts(candidates.iter()))
    }

    pub async fn create_vault(
        &self,
        vault_id: &str,
        on_channel: Option<OnChannel>,
    ) -> Result<VaultLayout, DomainError> {
        let parsed = parse_channel_marker(&channel_marker(VaultChannelRole::Sync, vault_id));
        if parsed != Some((VaultChannelRole::Sync, vault_id.to_owned())) {
            return Err(validation_failed(
                "Vault ids look like vlt_<id>",
                details(&[("vault_id", Value::from(vault_id))]),
            ));
        }
        let vault = vault_id.to_owned();
        let layout = self
            .session
            .call_as(move |cloud, actor| create_vault_locked(cloud, &vault, actor))
            .await?;
        if let Some(on_channel) = on_channel {
            for role in VaultChannelRole::ALL {
                on_channel(*role);
            }
        }
        Ok(layout)
    }

    pub async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        let channel_id = layout.sync_channel_id;
        let (chat, messages) = self
            .session
            .call_as(move |cloud, actor| cloud.read_chat(channel_id, Some(actor)))
            .await?;
        let Some(pinned) = messages
            .into_iter()
            .find(|item| Some(item.id) == chat.pinned_message_id)
        else {
            return Ok(None);
        };
        if pinned.media.is_some() {
            return Ok(None);
        }
        if pinned.edit_date.is_some() {
            tracing::warn!(target: LOG_TARGET, "Integrity: the pinned vault header {} was edited; it is ignored", pinned.id);
            return Ok(None);
        }
        Ok(pinned.text)
    }

    pub async fn pinned_message_id(&self, layout: &VaultLayout) -> Result<Option<i64>, DomainError> {
        let channel_id = layout.sync_channel_id;
        let (chat, _) = self
            .session
            .call_as(move |cloud, actor| cloud.read_chat(channel_id, Some(actor)))
            .await?;
        Ok(chat.pinned_message_id)
    }

    pub async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        let channel_id = layout.sync_channel_id;
        let options = PostMessageOptions {
            text: Some(text.to_owned()),
            pin: true,
            ..PostMessageOptions::default()
        };
        let message = self
            .session
            .call_as(move |cloud, actor| cloud.post_message(channel_id, &options, Some(actor)))
            .await?;
        Ok(message.id)
    }

    pub async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        if kind.suffix().is_empty() {
            return Err(validation_failed(
                "This Sync message kind is posted as text",
                details(&[("kind", Value::from(kind.as_str()))]),
            ));
        }
        let channel_id = layout.sync_channel_id;
        let filename = format!("{}{}", uuid::Uuid::new_v4(), kind.suffix());
        let options = PostMessageOptions {
            document: Some(
                DocumentUpload::from_bytes(payload.to_vec(), filename)
                    .with_mime_type("application/octet-stream")
                    .with_kind(TelegramMediaKind::Document),
            ),
            ..PostMessageOptions::default()
        };
        let message = self
            .session
            .call_as(move |cloud, actor| cloud.post_message(channel_id, &options, Some(actor)))
            .await?;
        Ok(sync_ref(&message, kind))
    }

    pub async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        let channel_id = layout.sync_channel_id;
        let options = PostMessageOptions {
            text: Some(text.to_owned()),
            ..PostMessageOptions::default()
        };
        let message = self
            .session
            .call_as(move |cloud, actor| cloud.post_message(channel_id, &options, Some(actor)))
            .await?;
        Ok(sync_ref(&message, kind))
    }

    pub async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        let channel_id = layout.sync_channel_id;
        let (chat, messages) = self
            .session
            .call_as(move |cloud, actor| cloud.read_chat(channel_id, Some(actor)))
            .await?;
        let mut refs: Vec<SyncMessageRef> = Vec::new();
        for message in &messages {
            if message.id <= after_message_id {
                continue;
            }
            if let Some(kind) = sync_kind(message) {
                refs.push(sync_ref(message, kind));
            }
            if refs.len() as i64 >= limit {
                break;
            }
        }
        let truncated = if refs.len() as i64 >= limit {
            refs.last().map(|item| item.message_id)
        } else {
            None
        };
        self.observe(&chat, truncated);
        Ok(refs)
    }

    pub async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        let channel_id = layout.sync_channel_id;
        let path = self
            .session
            .call_as(move |cloud, actor| sync_document_path(cloud, channel_id, message_id, actor))
            .await?;
        self.session.run(move |_| read_bytes(&path, max_bytes)).await
    }

    pub async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        let channel_id = layout.sync_channel_id;
        let ids = message_ids.to_vec();
        self.session
            .call_as(move |cloud, actor| cloud.delete_messages(channel_id, &ids, Some(actor)))
            .await?;
        Ok(())
    }

    pub async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        let actor = self.session.actor().await?;
        // A shared space has no Inbox (id 0).
        let channels: Vec<i64> = [layout.sync_channel_id, layout.inbox_channel_id]
            .into_iter()
            .filter(|channel_id| *channel_id != 0)
            .collect();
        let mut baseline: HashMap<i64, i64> = HashMap::new();
        let mut signatures: HashMap<i64, Option<(i64, i64, i64)>> = HashMap::new();
        for channel_id in channels.iter().copied() {
            let signature = self
                .session
                .run(move |cloud| cloud.chat_signature(channel_id, Some(actor)))
                .await?;
            signatures.insert(channel_id, signature);
            let current = self
                .session
                .run(move |cloud| cloud.last_message_id(channel_id, Some(actor)))
                .await?;
            let base = self.seen().get(&channel_id).copied().unwrap_or(current);
            baseline.insert(channel_id, base);
            if current > base {
                return self.fire(&channels, actor).await;
            }
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_seconds.max(0.0));
        let poll = Duration::from_secs_f64(self.session.options.poll_interval_seconds.max(0.0));
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(poll.min(deadline - now)).await;
            for channel_id in channels.iter().copied() {
                let signature = self
                    .session
                    .run(move |cloud| cloud.chat_signature(channel_id, Some(actor)))
                    .await?;
                if signatures.get(&channel_id) == Some(&signature) {
                    continue;
                }
                signatures.insert(channel_id, signature);
                let current = self
                    .session
                    .run(move |cloud| cloud.last_message_id(channel_id, Some(actor)))
                    .await?;
                if current > baseline.get(&channel_id).copied().unwrap_or(0) {
                    return self.fire(&channels, actor).await;
                }
            }
        }
    }

    pub async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        let channel_id = layout.inbox_channel_id;
        let (chat, messages) = self
            .session
            .call_as(move |cloud, actor| cloud.read_chat(channel_id, Some(actor)))
            .await?;
        let items: Vec<InboxItem> = messages
            .into_iter()
            .filter(|message| message.id > after_message_id)
            .filter_map(|message| {
                let media = message.media?;
                Some(InboxItem {
                    message_id: message.id,
                    kind: media.kind,
                    filename: media.filename,
                    mime_type: media.mime_type,
                    size_bytes: Some(media.size_bytes),
                    date: message.date,
                    reactions: message.reactions,
                })
            })
            .take(limit.max(0) as usize)
            .collect();
        let truncated = if items.len() as i64 >= limit {
            items.last().map(|item| item.message_id)
        } else {
            None
        };
        self.observe(&chat, truncated);
        Ok(items)
    }

    pub async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        let channel_id = layout.inbox_channel_id;
        let path = self
            .session
            .call_as(move |cloud, actor| cloud.document_path(channel_id, message_id, Some(actor)))
            .await?;
        let target = destination.to_path_buf();
        let copied = target.clone();
        self.session
            .run(move |_| store::copy_file(&path, &copied).map_err(io_error))
            .await?;
        Ok(target)
    }

    pub async fn react_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        emoji: &str,
    ) -> Result<(), DomainError> {
        let channel_id = layout.inbox_channel_id;
        let emoji = emoji.to_owned();
        self.session
            .call_as(move |cloud, actor| cloud.set_reaction(channel_id, message_id, &emoji, Some(actor)))
            .await
    }

    pub async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        let channel_id = layout.inbox_channel_id;
        let ids = message_ids.to_vec();
        self.session
            .call_as(move |cloud, actor| cloud.delete_messages(channel_id, &ids, Some(actor)))
            .await?;
        Ok(())
    }

    fn observe(&self, chat: &FakeChat, truncated_at: Option<i64>) {
        let seen = truncated_at.unwrap_or(chat.last_message_id);
        let mut map = self.seen();
        let entry = map.entry(chat.id).or_insert(0);
        *entry = (*entry).max(seen);
    }

    async fn fire(&self, channels: &[i64], actor: i64) -> Result<bool, DomainError> {
        // Report each arrival once even if the caller never lists that channel.
        for channel_id in channels.iter().copied() {
            let current = self
                .session
                .run(move |cloud| cloud.last_message_id(channel_id, Some(actor)))
                .await?;
            let mut map = self.seen();
            let entry = map.entry(channel_id).or_insert(0);
            *entry = (*entry).max(current);
        }
        Ok(true)
    }
}

/// `_create_vault`: one locked section that finds or creates the three channels, mutes/archives them and files
/// them in the Bento chat folder.
fn create_vault_locked(cloud: &dyn FakeCloud, vault_id: &str, actor: i64) -> Result<VaultLayout, DomainError> {
    let _lock = cloud.locked()?;
    let mut existing: HashMap<VaultChannelRole, i64> = HashMap::new();
    for chat in cloud.dialogs(Some(actor))? {
        if chat.kind != TelegramChatKind::Channel || !chat.creator {
            continue;
        }
        if let Some((role, found)) = parse_channel_marker(&chat.about)
            && found == vault_id
        {
            existing.entry(role).or_insert(chat.id);
        }
    }
    for role in VaultChannelRole::ALL.iter().copied() {
        if !existing.contains_key(&role) {
            let created =
                cloud.create_channel(channel_title(role), &channel_about(role, vault_id), true, Some(actor))?;
            existing.insert(role, created.id);
        }
        let channel_id = existing.get(&role).copied().unwrap_or(0);
        cloud.update_chat(
            channel_id,
            Some(true),
            Some(role != VaultChannelRole::Inbox),
            Some(actor),
        )?;
    }
    let ids: Vec<i64> = VaultChannelRole::ALL
        .iter()
        .filter_map(|role| existing.get(role).copied())
        .collect();
    cloud.add_to_folder(CHAT_FOLDER_TITLE, &ids, Some(actor))?;
    let channel = |role: VaultChannelRole| existing.get(&role).copied().unwrap_or(0);
    Ok(VaultLayout {
        vault_id: vault_id.to_owned(),
        files_channel_id: channel(VaultChannelRole::Files),
        sync_channel_id: channel(VaultChannelRole::Sync),
        inbox_channel_id: channel(VaultChannelRole::Inbox),
    })
}

fn sync_document_path(
    cloud: &dyn FakeCloud,
    chat_id: i64,
    message_id: i64,
    actor: i64,
) -> Result<PathBuf, DomainError> {
    let Some(message) = cloud.message(chat_id, message_id, Some(actor))? else {
        return Err(sync_message_missing());
    };
    if message.edit_date.is_some() {
        return Err(integrity_error(SYNC_MESSAGE_EDITED));
    }
    if message.media.is_none() {
        return Err(sync_message_missing());
    }
    cloud.document_path(chat_id, message_id, Some(actor))
}

fn candidates(dialogs: &[FakeChat]) -> Vec<VaultChannelCandidate> {
    dialogs
        .iter()
        .filter(|chat| chat.kind == TelegramChatKind::Channel)
        .map(|chat| VaultChannelCandidate {
            channel_id: chat.id,
            title: chat.title.clone(),
            about: chat.about.clone(),
            creator: chat.creator,
        })
        .collect()
}

fn sync_kind(message: &FakeMessage) -> Option<SyncMessageKind> {
    match &message.media {
        Some(media) => SyncMessageKind::from_filename(&media.filename),
        None => SyncMessageKind::from_text(message.text.as_deref().unwrap_or("")),
    }
}

fn sync_ref(message: &FakeMessage, kind: SyncMessageKind) -> SyncMessageRef {
    match &message.media {
        Some(media) => SyncMessageRef {
            message_id: message.id,
            kind,
            filename: media.filename.clone(),
            size_bytes: media.size_bytes,
            created_at: message.date,
            text: None,
            edited: message.edit_date.is_some(),
        },
        None => {
            let text = message.text.clone().unwrap_or_default();
            SyncMessageRef {
                message_id: message.id,
                kind,
                filename: String::new(),
                size_bytes: text.len() as i64,
                created_at: message.date,
                text: Some(text),
                edited: message.edit_date.is_some(),
            }
        }
    }
}

fn read_bytes(path: &Path, max_bytes: Option<i64>) -> Result<Vec<u8>, DomainError> {
    if let Some(max_bytes) = max_bytes {
        let size = std::fs::metadata(path).map_err(io_error)?.len();
        if size > max_bytes.max(0) as u64 {
            return Err(validation_failed(
                "Sync document exceeds the size limit",
                details(&[("max_bytes", Value::from(max_bytes))]),
            ));
        }
    }
    std::fs::read(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            missing_remote()
        } else {
            io_error(error)
        }
    })
}

#[async_trait]
impl VaultTransportPort for FakeVaultTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        FakeVaultTransport::find_vaults(self).await
    }
    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        FakeVaultTransport::create_vault(self, vault_id, on_channel).await
    }
    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        FakeVaultTransport::read_header_text(self, layout).await
    }
    async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        FakeVaultTransport::publish_header_text(self, layout, text).await
    }
    async fn pinned_message_id(&self, layout: &VaultLayout) -> Result<Option<i64>, DomainError> {
        FakeVaultTransport::pinned_message_id(self, layout).await
    }
    async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        FakeVaultTransport::post_sync_document(self, layout, kind, payload).await
    }
    async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        FakeVaultTransport::post_sync_text(self, layout, kind, text).await
    }
    async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        FakeVaultTransport::list_sync_messages(self, layout, after_message_id, limit).await
    }
    async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        FakeVaultTransport::download_sync_document(self, layout, message_id, max_bytes).await
    }
    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        FakeVaultTransport::delete_sync_messages(self, layout, message_ids).await
    }
    async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        FakeVaultTransport::wait_for_activity(self, layout, timeout_seconds).await
    }
    async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        FakeVaultTransport::list_inbox(self, layout, after_message_id, limit).await
    }
    async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        FakeVaultTransport::download_inbox_item(self, layout, message_id, destination).await
    }
    async fn react_inbox_item(&self, layout: &VaultLayout, message_id: i64, emoji: &str) -> Result<(), DomainError> {
        FakeVaultTransport::react_inbox_item(self, layout, message_id, emoji).await
    }
    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        FakeVaultTransport::delete_inbox_items(self, layout, message_ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_telegram::account::tests::{make_device, sign_in};
    use crate::fake_telegram::cloud::tests::{ManualClock, START};
    use crate::fake_telegram::parts::FakeRemotePartStore;
    use bento_domain::telegram::RemotePart;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const VAULT: &str = "vlt_test01";

    #[tokio::test]
    async fn create_vault_builds_channels_folder_and_is_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |_| {});
        let transport = FakeVaultTransport::new(Arc::clone(&device.session));
        assert_eq!(
            transport.find_vaults().await.unwrap_err().code,
            "telegram_not_authorized"
        );
        sign_in(&device, None).await;
        assert_eq!(
            transport.create_vault("bad id", None).await.unwrap_err().code,
            "validation_failed"
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let on_channel: OnChannel = Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let layout = transport.create_vault(VAULT, Some(on_channel)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(transport.create_vault(VAULT, None).await.unwrap(), layout);
        assert_eq!(transport.find_vaults().await.unwrap(), vec![layout.clone()]);
        let sync = device
            .session
            .call_as(move |cloud, actor| cloud.chat(layout.sync_channel_id, Some(actor)))
            .await
            .unwrap();
        assert!(sync.muted && sync.archived);
        let folders = device
            .session
            .call_as(|cloud, actor| cloud.folders(Some(actor)))
            .await
            .unwrap();
        assert_eq!(folders[CHAT_FOLDER_TITLE].len(), 3);
    }

    #[tokio::test]
    async fn header_sync_messages_and_edits() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |_| {});
        sign_in(&device, None).await;
        let transport = FakeVaultTransport::new(Arc::clone(&device.session));
        let layout = transport.create_vault(VAULT, None).await.unwrap();
        assert_eq!(transport.read_header_text(&layout).await.unwrap(), None);
        let header = r#"{"bento": "vault-header"}"#;
        let header_id = transport.publish_header_text(&layout, header).await.unwrap();
        assert_eq!(
            transport.read_header_text(&layout).await.unwrap().as_deref(),
            Some(header)
        );
        let batch = transport
            .post_sync_document(&layout, SyncMessageKind::Batch, b"cipher")
            .await
            .unwrap();
        assert!(batch.filename.ends_with(SyncMessageKind::Batch.suffix()));
        assert_eq!(batch.size_bytes, 6);
        assert!(
            transport
                .post_sync_document(&layout, SyncMessageKind::Header, b"x")
                .await
                .is_err()
        );
        let pairing = transport
            .post_sync_text(&layout, SyncMessageKind::Pairing, r#"{"bento": "pairing"}"#)
            .await
            .unwrap();
        let refs = transport.list_sync_messages(&layout, 0, 100).await.unwrap();
        let kinds: Vec<SyncMessageKind> = refs.iter().map(|item| item.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SyncMessageKind::Header,
                SyncMessageKind::Batch,
                SyncMessageKind::Pairing
            ]
        );
        assert_eq!(
            transport.list_sync_messages(&layout, header_id, 1).await.unwrap().len(),
            1
        );
        assert_eq!(
            transport
                .download_sync_document(&layout, batch.message_id, None)
                .await
                .unwrap(),
            b"cipher"
        );
        let too_big = transport
            .download_sync_document(&layout, batch.message_id, Some(2))
            .await
            .unwrap_err();
        assert_eq!(too_big.code, "validation_failed");
        let sync_id = layout.sync_channel_id;
        let batch_id = batch.message_id;
        device
            .session
            .call_as(move |cloud, actor| cloud.edit_message(sync_id, batch_id, Some("x"), None, Some(actor)))
            .await
            .unwrap();
        device
            .session
            .call_as(move |cloud, actor| cloud.edit_message(sync_id, header_id, Some("{}"), None, Some(actor)))
            .await
            .unwrap();
        let error = transport
            .download_sync_document(&layout, batch.message_id, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "integrity_failed");
        assert_eq!(transport.read_header_text(&layout).await.unwrap(), None);
        assert!(
            transport
                .list_sync_messages(&layout, 0, 100)
                .await
                .unwrap()
                .iter()
                .any(|item| item.edited)
        );
        transport
            .delete_sync_messages(&layout, &[pairing.message_id])
            .await
            .unwrap();
        assert_eq!(
            transport
                .list_sync_messages(&layout, header_id, 100)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn wait_for_activity_inbox_and_parts() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |options| {
            options.poll_interval_seconds = 0.01
        });
        sign_in(&device, None).await;
        let transport = FakeVaultTransport::new(Arc::clone(&device.session));
        let layout = transport.create_vault(VAULT, None).await.unwrap();
        assert!(transport.list_inbox(&layout, 0, 50).await.unwrap().is_empty());
        transport.list_sync_messages(&layout, 0, 100).await.unwrap();
        assert!(!transport.wait_for_activity(&layout, 0.05).await.unwrap());
        let inbox_id = layout.inbox_channel_id;
        device
            .session
            .call_as(move |cloud, actor| {
                cloud.post_message(
                    inbox_id,
                    &PostMessageOptions {
                        document: Some(DocumentUpload::from_bytes(b"foto".to_vec(), "foto.jpg")),
                        ..PostMessageOptions::default()
                    },
                    Some(actor),
                )
            })
            .await
            .unwrap();
        assert!(transport.wait_for_activity(&layout, 1.0).await.unwrap());
        assert!(!transport.wait_for_activity(&layout, 0.05).await.unwrap());
        let items = transport.list_inbox(&layout, 0, 50).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, TelegramMediaKind::Photo);
        let target = directory.path().join("inbox").join("foto.jpg");
        transport
            .download_inbox_item(&layout, items[0].message_id, &target)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"foto");
        transport
            .react_inbox_item(&layout, items[0].message_id, "👍")
            .await
            .unwrap();
        assert_eq!(
            transport.list_inbox(&layout, 0, 50).await.unwrap()[0].reactions,
            vec!["👍".to_owned()]
        );
        transport
            .delete_inbox_items(&layout, &[items[0].message_id])
            .await
            .unwrap();
        assert!(transport.list_inbox(&layout, 0, 50).await.unwrap().is_empty());

        let parts = FakeRemotePartStore::new(Arc::clone(&device.session));
        let source = directory.path().join("part.bin");
        std::fs::write(&source, b"0123456789").unwrap();
        let part = parts.upload_part(&layout, &source, "part.bin").await.unwrap();
        assert_eq!(part.size_bytes, 10);
        assert_eq!(parts.read_part_range(&part, 2, 3).await.unwrap(), b"234");
        assert_eq!(parts.read_part_range(&part, 8, 10).await.unwrap(), b"89");
        assert!(parts.read_part_range(&part, -1, 3).await.is_err());
        let copy = directory.path().join("copy.bin");
        parts.download_part(&part, &copy).await.unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"0123456789");
        parts.delete_parts(&[part]).await.unwrap();
        assert!(parts.download_part(&part, &copy).await.is_err());
        let missing = RemotePart {
            channel_id: layout.files_channel_id,
            message_id: 999,
            size_bytes: 1,
        };
        assert_eq!(
            parts.read_part_range(&missing, 0, 1).await.unwrap_err().code,
            "storage_unavailable"
        );
    }
}
