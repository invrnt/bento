use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Map;

use bento_domain::errors::DomainError;
use bento_domain::telegram::{RemotePart, TelegramMediaKind};
use bento_domain::vault::VaultLayout;
use bento_ports::telegram::RemotePartStorePort;

use super::cloud::PostMessageOptions;
use super::model::{DocumentUpload, MESSAGE_DELETE_FORBIDDEN, io_error, validation_failed};
use super::session::FakeTelegramSession;
use super::store;

pub struct FakeRemotePartStore {
    session: Arc<FakeTelegramSession>,
}

impl FakeRemotePartStore {
    pub fn new(session: Arc<FakeTelegramSession>) -> Self {
        Self { session }
    }

    pub async fn upload_part(
        &self,
        layout: &VaultLayout,
        source: &Path,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        let channel_id = layout.files_channel_id;
        let options = PostMessageOptions {
            document: Some(
                DocumentUpload::from_path(source, filename)
                    .with_mime_type("application/octet-stream")
                    .with_kind(TelegramMediaKind::Document),
            ),
            ..PostMessageOptions::default()
        };
        let message = self
            .session
            .call_as(move |cloud, actor| cloud.post_message(channel_id, &options, Some(actor)))
            .await?;
        let size_bytes = message.media.map(|media| media.size_bytes).unwrap_or(0);
        Ok(RemotePart {
            channel_id,
            message_id: message.id,
            size_bytes,
        })
    }

    pub async fn download_part(&self, part: &RemotePart, destination: &Path) -> Result<PathBuf, DomainError> {
        let (channel_id, message_id) = (part.channel_id, part.message_id);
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

    pub async fn read_part_range(&self, part: &RemotePart, offset: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        if offset < 0 || length < 0 {
            return Err(validation_failed(
                "Range offset and length cannot be negative",
                Map::new(),
            ));
        }
        let (channel_id, message_id) = (part.channel_id, part.message_id);
        let path = self
            .session
            .call_as(move |cloud, actor| cloud.document_path(channel_id, message_id, Some(actor)))
            .await?;
        self.session
            .run(move |_| read_range(&path, offset as u64, length as u64))
            .await
    }

    pub async fn delete_parts(&self, parts: &[RemotePart]) -> Result<(), DomainError> {
        let actor = self.session.actor().await?;
        let mut by_channel: Vec<(i64, Vec<i64>)> = Vec::new();
        for part in parts {
            match by_channel
                .iter_mut()
                .find(|(channel_id, _)| *channel_id == part.channel_id)
            {
                Some((_, ids)) => ids.push(part.message_id),
                None => by_channel.push((part.channel_id, vec![part.message_id])),
            }
        }
        for (channel_id, message_ids) in by_channel {
            self.session
                .run(
                    move |cloud| match cloud.delete_messages(channel_id, &message_ids, Some(actor)) {
                        Err(error) if is_forbidden(&error) => {
                            for message_id in message_ids {
                                match cloud.delete_messages(channel_id, &[message_id], Some(actor)) {
                                    Err(error) if !is_forbidden(&error) => return Err(error),
                                    _ => {}
                                }
                            }
                            Ok(())
                        }
                        other => other.map(drop),
                    },
                )
                .await?;
        }
        Ok(())
    }

    pub async fn part_names(&self, parts: &[RemotePart]) -> Result<Vec<Option<String>>, DomainError> {
        let parts = parts.to_vec();
        self.session
            .call_as(move |cloud, actor| {
                parts
                    .iter()
                    .map(|part| {
                        let message = cloud.message(part.channel_id, part.message_id, Some(actor))?;
                        Ok(message.and_then(|message| message.media).map(|media| media.filename))
                    })
                    .collect()
            })
            .await
    }
}

fn is_forbidden(error: &DomainError) -> bool {
    error.details.get("reason").and_then(|reason| reason.as_str()) == Some(MESSAGE_DELETE_FORBIDDEN)
}

fn read_range(path: &Path, offset: u64, length: u64) -> Result<Vec<u8>, DomainError> {
    let mut handle = File::open(path).map_err(io_error)?;
    handle.seek(SeekFrom::Start(offset)).map_err(io_error)?;
    let mut data = Vec::new();
    handle.take(length).read_to_end(&mut data).map_err(io_error)?;
    Ok(data)
}

#[async_trait]
impl RemotePartStorePort for FakeRemotePartStore {
    async fn upload_part(
        &self,
        layout: &VaultLayout,
        source: &Path,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        FakeRemotePartStore::upload_part(self, layout, source, filename).await
    }
    async fn download_part(&self, part: &RemotePart, destination: &Path) -> Result<PathBuf, DomainError> {
        FakeRemotePartStore::download_part(self, part, destination).await
    }
    async fn read_part_range(&self, part: &RemotePart, offset: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        FakeRemotePartStore::read_part_range(self, part, offset, length).await
    }
    async fn part_names(&self, parts: &[RemotePart]) -> Result<Vec<Option<String>>, DomainError> {
        FakeRemotePartStore::part_names(self, parts).await
    }
    async fn delete_parts(&self, parts: &[RemotePart]) -> Result<(), DomainError> {
        FakeRemotePartStore::delete_parts(self, parts).await
    }
}
