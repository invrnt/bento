use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::account::{AcceptedLogin, AccountStatus, TelegramAuthorization};
use bento_domain::errors::DomainError;
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::telegram::{InboxItem, OutgoingFile, RemotePart, TelegramChat, TelegramFileCopy, TelegramMediaItem};
use bento_domain::vault::{VaultChannelRole, VaultLayout};

/// This device's Telegram session. Implementations persist the session through `KeyStorePort`.
#[async_trait]
pub trait TelegramAccountPort: Send + Sync {
    async fn status(&self) -> Result<AccountStatus, DomainError>;

    async fn start_qr_login(&self) -> Result<AccountStatus, DomainError>;

    /// Advance a pending login; regenerates an expired QR token.
    async fn poll_login(&self) -> Result<AccountStatus, DomainError>;

    async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError>;

    async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError>;

    async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError>;

    /// Authorize another device's pending QR login with this session (`auth.acceptLoginToken`).
    async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError>;

    async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError>;

    async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError>;

    async fn log_out(&self) -> Result<(), DomainError>;

    async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError>;

    /// Full phone number of the signed-in account, digits only (country code first). `None` when signed out or
    /// when Telegram does not share it. Used only to derive phone-mailbox keys; never logged or sent anywhere.
    async fn account_phone(&self) -> Result<Option<String>, DomainError> {
        Ok(None)
    }
}

/// Called once each vault channel exists (found or created), in `VaultChannelRole` order.
pub type OnChannel = Arc<dyn Fn(VaultChannelRole) + Send + Sync>;

/// Vault channels: discovery, header, Sync channel messages, and the Inbox.
///
/// Bento never edits Sync channel messages, and a removed device can still edit channel posts (even replace a
/// document), so an edited Sync message is invalid: refs carry `edited`, the pinned header reads as absent, and
/// documents of edited messages are refused.
#[async_trait]
pub trait VaultTransportPort: Send + Sync {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError>;

    /// Create the three channels, chat folder, mute/archive settings. Idempotent per `vault_id`.
    ///
    /// `on_channel(role)` is called once each channel exists (found or created), in `VaultChannelRole` order.
    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError>;

    /// Text of the currently pinned Sync message, if any. `None` when that message was edited.
    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError>;

    /// Post and pin a new header (unpinning the previous one). Returns its message id.
    async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError>;

    /// Id of the currently pinned Sync message (the header), if any. `None` when the transport cannot tell cheaply:
    /// callers then fall back to scanning the Sync channel.
    async fn pinned_message_id(&self, _layout: &VaultLayout) -> Result<Option<i64>, DomainError> {
        Ok(None)
    }

    async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError>;

    /// Plaintext Sync messages are only used for fallback pairing requests/offers.
    async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError>;

    /// Ascending by message id; metadata only (documents are fetched with `download_sync_document`).
    /// Edited messages are listed with `edited = true`. Default: `limit = 100`.
    async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError>;

    /// The document of one Sync message. With `max_bytes`, a larger document fails with `ValidationFailedError`
    /// before it is downloaded (the size is read again from the message, which may have been edited). A message
    /// that was edited fails with `IntegrityError(SYNC_MESSAGE_EDITED)` before anything is downloaded; one that was
    /// deleted, or has no document, fails with `sync_message_missing` (never the code of a failed connection).
    async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError>;

    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError>;

    /// Block until a new Sync or Inbox message arrives or the timeout elapses. `true` when activity arrived.
    async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError>;

    /// Default: `limit = 50`.
    async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError>;

    async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError>;

    async fn react_inbox_item(&self, layout: &VaultLayout, message_id: i64, emoji: &str) -> Result<(), DomainError>;

    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError>;
}

/// Raw ciphertext part storage in the vault Files channel. Callers encrypt before upload.
#[async_trait]
pub trait RemotePartStorePort: Send + Sync {
    async fn upload_part(&self, layout: &VaultLayout, source: &Path, filename: &str)
    -> Result<RemotePart, DomainError>;

    async fn download_part(&self, part: &RemotePart, destination: &Path) -> Result<PathBuf, DomainError>;

    async fn read_part_range(&self, part: &RemotePart, offset: i64, length: i64) -> Result<Vec<u8>, DomainError>;

    /// The document name of each part's message, in order; `None` when there is no such document (any more).
    async fn part_names(&self, parts: &[RemotePart]) -> Result<Vec<Option<String>>, DomainError>;

    /// Deletes messages of channels only. Those that are gone, or that this person may not delete, are skipped.
    async fn delete_parts(&self, parts: &[RemotePart]) -> Result<(), DomainError>;
}

/// `progress(sent_bytes, total_bytes)` of a file going up to a chat.
pub type SendProgress = Arc<dyn Fn(i64, i64) + Send + Sync>;

#[async_trait]
pub trait TelegramChatsPort: Send + Sync {
    /// Defaults: `query = None`, `limit = 30`.
    async fn list_chats(&self, query: Option<&str>, limit: i64) -> Result<Vec<TelegramChat>, DomainError>;

    /// Upload `source` and send it to `chat_id`, reporting `progress(sent_bytes, total_bytes)` as parts go up.
    /// Defaults: `caption = None`, `progress = None`. Returns where the sent copy now is.
    async fn send_file(
        &self,
        chat_id: i64,
        source: &Path,
        file: &OutgoingFile,
        caption: Option<&str>,
        progress: Option<SendProgress>,
    ) -> Result<TelegramFileCopy, DomainError>;

    /// Send the document of `copy` to `chat_id` without uploading it again (Telegram reuses its own copy). `None`
    /// when that message, or its document, is gone or no longer matches `copy`'s name and size.
    async fn resend_file(
        &self,
        chat_id: i64,
        copy: &TelegramFileCopy,
        caption: Option<&str>,
    ) -> Result<Option<TelegramFileCopy>, DomainError>;

    /// Defaults: `before_message_id = None`, `limit = 60`, `kind = "all"`.
    async fn list_media(
        &self,
        chat_id: i64,
        before_message_id: Option<i64>,
        limit: i64,
        kind: &str,
    ) -> Result<Vec<TelegramMediaItem>, DomainError>;

    async fn download_media(&self, chat_id: i64, message_id: i64, destination: &Path) -> Result<PathBuf, DomainError>;
}
