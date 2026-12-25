//! Send a decrypted copy of a file to a Telegram chat the person picks (an explicit plaintext disclosure).
//!
//! What Bento keeps in Telegram is ciphertext, so the first time a file goes to a chat it is decrypted and uploaded
//! once. Telegram then holds a plaintext copy in that chat; Bento remembers where (device-local, by content sha256)
//! and sends that same copy to any later chat without uploading it again. Files imported from a Telegram chat start
//! with the message they came from. Bento never stores a plaintext copy of its own.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Map, Value};
use tracing::info;

use bento_domain::activity::{TelegramSend, TelegramSendState};
use bento_domain::assets::{Asset, AssetKind};
use bento_domain::errors::DomainError;
use bento_domain::telegram::{INLINE_VIDEO_MIME_TYPES, OutgoingFile, TelegramFileCopy, VideoDetails, file_copy_key};
use bento_ports::content::AssetContentPort;
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::sync::SyncStateStorePort;
use bento_ports::telegram::SendProgress;

use crate::telegram_import::ChatsResolver;

pub const MAX_CAPTION_CHARS: usize = 1024;

/// Resolves the asset content port.
pub type ContentResolver = Arc<dyn Fn() -> Arc<dyn AssetContentPort> + Send + Sync>;

/// Which file of an asset goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareVersion {
    /// The file as it was backed up.
    #[default]
    Original,
    /// A video's lighter playback copy (720p MP4): much less to upload when the original is large.
    Playback,
}

impl ShareVersion {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "original" => Some(Self::Original),
            "playback" => Some(Self::Playback),
            _ => None,
        }
    }
}

/// How a share reached the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shared {
    /// Telegram's copy from an earlier send or import went out: nothing was downloaded or uploaded.
    pub reused: bool,
}

/// How long a failed send stays in Activity.
pub const FAILED_SEND_KEEP: Duration = Duration::from_secs(10 * 60);

/// The Telegram sends this process is working on, for Activity (in memory: a send lives as long as its request).
#[derive(Default)]
pub struct TelegramSendTracker {
    next: AtomicU64,
    sends: Mutex<Vec<(TelegramSend, Option<Instant>)>>,
}

impl TelegramSendTracker {
    /// The tracker every share and Activity of this process use.
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<TelegramSendTracker>> = OnceLock::new();
        SHARED.get_or_init(|| Arc::new(Self::default())).clone()
    }

    /// Sends in progress and those that failed in the last [`FAILED_SEND_KEEP`], oldest first.
    pub fn snapshot(&self) -> Vec<TelegramSend> {
        let mut sends = self.sends.lock();
        sends.retain(|(_, failed_at)| failed_at.is_none_or(|at| at.elapsed() < FAILED_SEND_KEEP));
        sends.iter().map(|(send, _)| send.clone()).collect()
    }

    fn start(&self, asset_id: &str, filename: &str, bytes_total: i64) -> String {
        let id = format!("send_{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let mut sends = self.sends.lock();
        // A new try of the same file replaces its failure.
        sends.retain(|(send, failed_at)| !(failed_at.is_some() && send.asset_id == asset_id));
        sends.push((
            TelegramSend {
                id: id.clone(),
                asset_id: asset_id.to_string(),
                filename: filename.to_string(),
                state: TelegramSendState::Preparing,
                bytes_done: 0,
                bytes_total: bytes_total.max(0),
                error_code: None,
            },
            None,
        ));
        id
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut TelegramSend)) {
        if let Some((send, _)) = self.sends.lock().iter_mut().find(|(send, _)| send.id == id) {
            change(send);
        }
    }

    fn progress(self: &Arc<Self>, id: &str) -> SendProgress {
        let tracker = Arc::clone(self);
        let id = id.to_string();
        Arc::new(move |sent: i64, total: i64| {
            tracker.update(&id, |send| {
                send.state = TelegramSendState::Sending;
                send.bytes_total = total.max(send.bytes_total);
                send.bytes_done = sent.clamp(0, send.bytes_total);
            });
        })
    }

    fn finish(&self, id: &str, result: &Result<TelegramFileCopy, DomainError>) {
        let mut sends = self.sends.lock();
        match result {
            Ok(_) => sends.retain(|(send, _)| send.id != id),
            Err(error) => {
                if let Some((send, failed_at)) = sends.iter_mut().find(|(send, _)| send.id == id) {
                    send.state = TelegramSendState::Failed;
                    send.error_code = Some(error.code.clone());
                    *failed_at = Some(Instant::now());
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct SharingService {
    assets: Arc<dyn AssetRepositoryPort>,
    content: ContentResolver,
    chats: ChatsResolver,
    copies: Option<Arc<dyn SyncStateStorePort>>,
    tracker: Option<Arc<TelegramSendTracker>>,
}

impl SharingService {
    pub fn new(assets: Arc<dyn AssetRepositoryPort>, content: ContentResolver, chats: ChatsResolver) -> Self {
        Self {
            assets,
            content,
            chats,
            copies: None,
            tracker: None,
        }
    }

    /// Show each send that uploads in Activity, with its progress.
    pub fn with_tracker(mut self, tracker: Arc<TelegramSendTracker>) -> Self {
        self.tracker = Some(tracker);
        self
    }

    /// Remember where each sent file is, so later sends reuse Telegram's copy.
    pub fn with_copies(mut self, copies: Arc<dyn SyncStateStorePort>) -> Self {
        self.copies = Some(copies);
        self
    }

    /// Default: `caption = None`, `version = Original`.
    pub async fn share(
        &self,
        asset_id: &str,
        chat_id: i64,
        caption: Option<&str>,
        version: ShareVersion,
    ) -> Result<Shared, DomainError> {
        let asset = match self.assets.get(asset_id).await? {
            Some(asset) if !asset.is_deleted() => asset,
            _ => return Err(DomainError::asset_not_found(asset_id)),
        };
        let caption = caption.map(str::trim).filter(|value| !value.is_empty());
        if let Some(text) = caption {
            if text.chars().count() > MAX_CAPTION_CHARS {
                let mut details = Map::new();
                details.insert("max_length".to_string(), Value::from(MAX_CAPTION_CHARS as i64));
                return Err(DomainError::validation_failed("Caption is too long", Some(details)));
            }
        }
        let Some(chats) = (self.chats)()? else {
            return Err(DomainError::storage_unavailable("telegram"));
        };
        let file = outgoing_file(&asset, version);
        let key = copy_key(&asset, version);
        if let Some(copy) = self.known_copy(&key, &file, version, &asset).await {
            if chats.resend_file(chat_id, &copy, caption).await?.is_some() {
                return Ok(Shared { reused: true });
            }
            info!("The Telegram copy of a shared file is gone; it is uploaded again");
            if let Some(store) = &self.copies {
                let _ = store.delete_value(&key).await;
            }
        }
        let total = match version {
            ShareVersion::Original => asset.metadata.size_bytes,
            ShareVersion::Playback => 0,
        };
        let tracked = self
            .tracker
            .as_ref()
            .map(|tracker| (tracker, tracker.start(&asset.id, &file.filename, total)));
        let result = async {
            let content = (self.content)();
            let source = match version {
                ShareVersion::Original => content.materialize_original(asset_id).await?,
                ShareVersion::Playback => content.materialize_playback(asset_id).await?,
            };
            let progress = tracked.as_ref().map(|(tracker, id)| tracker.progress(id));
            chats.send_file(chat_id, &source, &file, caption, progress).await
        }
        .await;
        if let Some((tracker, id)) = &tracked {
            tracker.finish(id, &result);
        }
        let copy = result?;
        if let Some(store) = &self.copies {
            save_copy(store.as_ref(), &key, &copy).await;
        }
        Ok(Shared { reused: false })
    }

    /// The remembered copy of this file, if it still stands for it: same content, name and (original) size.
    async fn known_copy(
        &self,
        key: &str,
        file: &OutgoingFile,
        version: ShareVersion,
        asset: &Asset,
    ) -> Option<TelegramFileCopy> {
        let store = self.copies.as_ref()?;
        let raw = store.get_value(key).await.ok().flatten()?;
        let copy: TelegramFileCopy = serde_json::from_str(&raw).ok()?;
        // The person sees the file under its current name in Bento, so that is the name the recipient gets.
        let same_size = version == ShareVersion::Playback || copy.size_bytes == asset.metadata.size_bytes;
        (copy.filename == file.filename && same_size).then_some(copy)
    }
}

/// Where the copy of this content, in this version, is remembered.
fn copy_key(asset: &Asset, version: ShareVersion) -> String {
    match version {
        ShareVersion::Original => file_copy_key(&asset.metadata.sha256),
        ShareVersion::Playback => file_copy_key(&format!("{}:playback", asset.metadata.sha256)),
    }
}

async fn save_copy(store: &dyn SyncStateStorePort, key: &str, copy: &TelegramFileCopy) {
    let Ok(value) = serde_json::to_string(copy) else {
        return;
    };
    if let Err(error) = store.set_value(key, &value).await {
        info!("Where a file went in Telegram could not be saved: {}", error.code);
    }
}

/// Save where the plaintext copy of the content with `sha256` is in Telegram. Best effort: without it the next send
/// only uploads again.
pub async fn remember_file_copy(store: Option<&dyn SyncStateStorePort>, sha256: &str, copy: &TelegramFileCopy) {
    if let Some(store) = store
        && !sha256.is_empty()
    {
        save_copy(store, &file_copy_key(sha256), copy).await;
    }
}

/// The name, type and (for a video Telegram plays inline) playback details the recipient gets.
pub fn outgoing_file(asset: &Asset, version: ShareVersion) -> OutgoingFile {
    let metadata = &asset.metadata;
    let (filename, mime_type) = match version {
        ShareVersion::Original => (asset.filename.clone(), metadata.mime_type.clone()),
        ShareVersion::Playback => (playback_filename(&asset.filename), PLAYBACK_MIME_TYPE.to_string()),
    };
    let video = match (asset.kind, metadata.duration_ms, metadata.width, metadata.height) {
        (AssetKind::Video, Some(duration_ms), Some(width), Some(height))
            if INLINE_VIDEO_MIME_TYPES.contains(&mime_type.as_str()) && width > 0 && height > 0 =>
        {
            // The playback copy keeps the original's aspect, which is all Telegram lays out from.
            Some(VideoDetails {
                duration_ms: duration_ms.max(0),
                width,
                height,
            })
        }
        _ => None,
    };
    OutgoingFile {
        filename,
        mime_type: Some(mime_type).filter(|mime| !mime.is_empty()),
        video,
    }
}

/// Playback copies are H.264/AAC MP4 (`docs/architecture/video-playback-copies.md`).
const PLAYBACK_MIME_TYPE: &str = "video/mp4";

/// `clip.mov` -> `clip.mp4`: the playback copy is an MP4 whatever the original was.
fn playback_filename(filename: &str) -> String {
    let stem = match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    };
    format!("{stem}.mp4")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_playback_copy_goes_as_an_mp4_of_the_same_name() {
        assert_eq!(playback_filename("IMG_0042.MOV"), "IMG_0042.mp4");
        assert_eq!(playback_filename("viaje.2024.mkv"), "viaje.2024.mp4");
        assert_eq!(playback_filename("sin-extension"), "sin-extension.mp4");
        assert_eq!(playback_filename(".oculto"), ".oculto.mp4");
    }

    #[test]
    fn the_tracker_shows_a_send_until_it_is_done_and_a_failure_for_a_while() {
        let tracker = Arc::new(TelegramSendTracker::default());
        let copy = TelegramFileCopy {
            chat_id: 1,
            message_id: 2,
            filename: "paseo.mov".into(),
            size_bytes: 1_000,
        };
        let id = tracker.start("asset_1", "paseo.mov", 1_000);
        assert_eq!(tracker.snapshot()[0].state, TelegramSendState::Preparing);
        tracker.progress(&id)(250, 1_000);
        let sending = &tracker.snapshot()[0];
        assert_eq!(
            (sending.state, sending.bytes_done, sending.bytes_total),
            (TelegramSendState::Sending, 250, 1_000)
        );
        tracker.finish(&id, &Ok(copy));
        assert!(tracker.snapshot().is_empty());

        let failing = tracker.start("asset_1", "paseo.mov", 1_000);
        tracker.finish(&failing, &Err(DomainError::storage_unavailable("telegram")));
        let failed = &tracker.snapshot()[0];
        assert_eq!(failed.state, TelegramSendState::Failed);
        assert_eq!(failed.error_code.as_deref(), Some("storage_unavailable"));
        // Trying the same file again replaces its failure.
        tracker.start("asset_1", "paseo.mov", 1_000);
        assert_eq!(tracker.snapshot().len(), 1);
        assert_eq!(tracker.snapshot()[0].state, TelegramSendState::Preparing);
    }

    #[test]
    fn versions_parse_from_the_api_words() {
        assert_eq!(ShareVersion::parse("original"), Some(ShareVersion::Original));
        assert_eq!(ShareVersion::parse("playback"), Some(ShareVersion::Playback));
        assert_eq!(ShareVersion::parse("light"), None);
    }
}
