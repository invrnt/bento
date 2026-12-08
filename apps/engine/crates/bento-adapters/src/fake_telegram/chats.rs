//! Port of `bento/adapters/fake_telegram/chats.py`.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::telegram::{TelegramChat, TelegramChatKind, TelegramMediaItem, TelegramMediaKind};
use bento_ports::telegram::TelegramChatsPort;

use super::cloud::PostMessageOptions;
use super::model::{DocumentUpload, FakeChat, details, io_error, validation_failed};
use super::session::FakeTelegramSession;
use super::store;

const MARKER_PREFIX: &str = "bento:v1:";

/// Dialogs the user may pick for sharing/import. Channels with any Bento marker (vaults and shared spaces,
/// owned or not) are never offered.
pub struct FakeTelegramChats {
    session: Arc<FakeTelegramSession>,
}

impl FakeTelegramChats {
    pub fn new(session: Arc<FakeTelegramSession>) -> Self {
        Self { session }
    }

    pub async fn list_chats(&self, query: Option<&str>, limit: i64) -> Result<Vec<TelegramChat>, DomainError> {
        let dialogs = self.session.call_as(|cloud, actor| cloud.dialogs(Some(actor))).await?;
        let needle = query.unwrap_or("").trim().to_lowercase();
        let mut visible: Vec<FakeChat> = dialogs
            .into_iter()
            .filter(|chat| {
                !(chat.kind == TelegramChatKind::Channel && has_bento_marker(&chat.about))
                    && chat.title.to_lowercase().contains(&needle)
            })
            .collect();
        visible.sort_by_key(dialog_order);
        Ok(visible
            .into_iter()
            .take(limit.max(0) as usize)
            .map(|chat| TelegramChat {
                id: chat.id,
                title: chat.title,
                kind: chat.kind,
            })
            .collect())
    }

    pub async fn send_file(
        &self,
        chat_id: i64,
        source: &Path,
        filename: &str,
        caption: Option<&str>,
    ) -> Result<(), DomainError> {
        let options = PostMessageOptions {
            text: caption.map(str::to_owned),
            document: Some(DocumentUpload::from_path(source, filename).with_kind(TelegramMediaKind::Document)),
            ..PostMessageOptions::default()
        };
        self.session
            .call_as(move |cloud, actor| cloud.post_message(chat_id, &options, Some(actor)))
            .await?;
        Ok(())
    }

    pub async fn list_media(
        &self,
        chat_id: i64,
        before_message_id: Option<i64>,
        limit: i64,
        kind: &str,
    ) -> Result<Vec<TelegramMediaItem>, DomainError> {
        if kind != "all" && kind.parse::<TelegramMediaKind>().is_err() {
            return Err(validation_failed(
                "Unknown media kind",
                details(&[("kind", Value::from(kind))]),
            ));
        }
        let (_, messages) = self
            .session
            .call_as(move |cloud, actor| cloud.read_chat(chat_id, Some(actor)))
            .await?;
        Ok(messages
            .into_iter()
            .rev()
            .filter_map(|message| {
                let media = message.media?;
                let wanted = before_message_id.is_none_or(|before| message.id < before)
                    && (kind == "all" || media.kind.as_str() == kind);
                wanted.then(|| TelegramMediaItem {
                    chat_id,
                    message_id: message.id,
                    kind: media.kind,
                    filename: media.filename,
                    mime_type: media.mime_type,
                    size_bytes: Some(media.size_bytes),
                    date: message.date,
                })
            })
            .take(limit.max(0) as usize)
            .collect())
    }

    pub async fn download_media(
        &self,
        chat_id: i64,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        let path = self
            .session
            .call_as(move |cloud, actor| cloud.document_path(chat_id, message_id, Some(actor)))
            .await?;
        let target = destination.to_path_buf();
        let copied = target.clone();
        self.session
            .run(move |_| store::copy_file(&path, &copied).map_err(io_error))
            .await?;
        Ok(target)
    }
}

fn has_bento_marker(about: &str) -> bool {
    about.lines().any(|line| line.trim().starts_with(MARKER_PREFIX))
}

/// Saved Messages first, then most recent activity.
fn dialog_order(chat: &FakeChat) -> (bool, Reverse<i64>) {
    (
        chat.kind != TelegramChatKind::Saved,
        Reverse(
            chat.last_message_at
                .map(|date| date.timestamp_micros())
                .unwrap_or(i64::MIN),
        ),
    )
}

#[async_trait]
impl TelegramChatsPort for FakeTelegramChats {
    async fn list_chats(&self, query: Option<&str>, limit: i64) -> Result<Vec<TelegramChat>, DomainError> {
        FakeTelegramChats::list_chats(self, query, limit).await
    }
    async fn send_file(
        &self,
        chat_id: i64,
        source: &Path,
        filename: &str,
        caption: Option<&str>,
    ) -> Result<(), DomainError> {
        FakeTelegramChats::send_file(self, chat_id, source, filename, caption).await
    }
    async fn list_media(
        &self,
        chat_id: i64,
        before_message_id: Option<i64>,
        limit: i64,
        kind: &str,
    ) -> Result<Vec<TelegramMediaItem>, DomainError> {
        FakeTelegramChats::list_media(self, chat_id, before_message_id, limit, kind).await
    }
    async fn download_media(&self, chat_id: i64, message_id: i64, destination: &Path) -> Result<PathBuf, DomainError> {
        FakeTelegramChats::download_media(self, chat_id, message_id, destination).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_telegram::account::tests::{make_device, sign_in};
    use crate::fake_telegram::cloud::tests::{ManualClock, START};
    use crate::fake_telegram::people::DEFAULT_USER_ID;

    #[tokio::test]
    async fn chats_list_send_and_media() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |_| {});
        sign_in(&device, None).await;
        let chats = FakeTelegramChats::new(Arc::clone(&device.session));
        device
            .session
            .call_as(|cloud, actor| {
                cloud.create_channel("Bento · Sync", "bento:v1:sync:vlt_x\nnota", true, Some(actor))
            })
            .await
            .unwrap();
        let listed = chats.list_chats(None, 30).await.unwrap();
        let titles: Vec<&str> = listed.iter().map(|chat| chat.title.as_str()).collect();
        assert_eq!(titles[0], "Saved Messages");
        assert!(titles.contains(&"Familia") && titles.contains(&"Carlos Ruiz"));
        assert!(!titles.contains(&"Bento · Sync"));
        assert_eq!(chats.list_chats(Some("fami"), 30).await.unwrap().len(), 1);
        assert_eq!(chats.list_chats(None, 1).await.unwrap().len(), 1);

        let photos = chats.list_media(DEFAULT_USER_ID, None, 60, "photo").await.unwrap();
        assert_eq!(photos.len(), 1);
        assert_eq!(photos[0].filename, "atardecer.jpg");
        let all = chats.list_media(DEFAULT_USER_ID, None, 60, "all").await.unwrap();
        assert_eq!(all.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![3, 2]);
        assert_eq!(
            chats
                .list_media(DEFAULT_USER_ID, Some(3), 60, "all")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            chats
                .list_media(DEFAULT_USER_ID, None, 60, "gif")
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );

        let target = directory.path().join("out").join("atardecer.jpg");
        chats
            .download_media(DEFAULT_USER_ID, photos[0].message_id, &target)
            .await
            .unwrap();
        assert!(std::fs::read(&target).unwrap().starts_with(&[0xFF, 0xD8]));

        let source = directory.path().join("factura.pdf");
        std::fs::write(&source, b"%PDF-1.4 test").unwrap();
        chats
            .send_file(DEFAULT_USER_ID, &source, "factura.pdf", Some("La factura"))
            .await
            .unwrap();
        let sent = chats.list_media(DEFAULT_USER_ID, None, 1, "document").await.unwrap();
        assert_eq!(sent[0].filename, "factura.pdf");
        assert_eq!(sent[0].kind, TelegramMediaKind::Document);
    }
}
