//! Port of `bento/application/sharing.py`.
//!
//! Send a decrypted copy of a file to a Telegram chat the person picks (an explicit plaintext disclosure).

use std::sync::Arc;

use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_ports::content::AssetContentPort;
use bento_ports::repositories::AssetRepositoryPort;

use crate::telegram_import::ChatsResolver;

pub const MAX_CAPTION_CHARS: usize = 1024;

/// Python `Callable[[], AssetContentPort]`.
pub type ContentResolver = Arc<dyn Fn() -> Arc<dyn AssetContentPort> + Send + Sync>;

#[derive(Clone)]
pub struct SharingService {
    assets: Arc<dyn AssetRepositoryPort>,
    content: ContentResolver,
    chats: ChatsResolver,
}

impl SharingService {
    pub fn new(assets: Arc<dyn AssetRepositoryPort>, content: ContentResolver, chats: ChatsResolver) -> Self {
        Self { assets, content, chats }
    }

    /// Python default: `caption = None`.
    pub async fn share(&self, asset_id: &str, chat_id: i64, caption: Option<&str>) -> Result<(), DomainError> {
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
        let source = (self.content)().materialize_original(asset_id).await?;
        // The person sees the file under its current name in Bento, so that is the name the recipient gets.
        chats.send_file(chat_id, &source, &asset.filename, caption).await
    }
}
