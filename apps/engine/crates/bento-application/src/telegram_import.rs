//! Port of `bento/application/telegram_import.py`.
//!
//! Import photos, videos, and documents from Saved Messages or a chat the person picks.
//!
//! Original messages are never touched. Items are imported by the `telegram_import` job through the normal
//! ingestion service, which deduplicates by sha256.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::AssetOrigin;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobPriority, JobType};
use bento_domain::telegram::{TelegramChat, TelegramMediaItem};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::telegram::TelegramChatsPort;

use crate::inbox::{IngestionPort, new_temp_file, payload_i64, remove_temp_file, telegram_upload};
use crate::upload::source_hint;

pub const PAGE_SIZE: i64 = 60;
pub const MAX_RESOLVE_PAGES: usize = 20;
pub const MAX_IMPORT_ITEMS: usize = 1000;

/// Python `Callable[[], TelegramChatsPort | None]`. `Err` is what the Python callable raises (building the Telegram
/// runtime can fail, e.g. `telegram_not_available`); it reaches the caller unchanged.
pub type ChatsResolver = Arc<dyn Fn() -> Result<Option<Arc<dyn TelegramChatsPort>>, DomainError> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub struct MediaPage {
    pub items: Vec<TelegramMediaItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportQueued {
    pub job_id: String,
    pub queued: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImportResult {
    pub imported: i64,
    pub duplicates: i64,
    pub failed: i64,
}

#[derive(Clone)]
pub struct TelegramImportService {
    chats: ChatsResolver,
    jobs: Arc<dyn JobQueuePort>,
    ingestion: Option<Arc<dyn IngestionPort>>,
    temp_dir: Option<PathBuf>,
}

impl TelegramImportService {
    /// Python defaults: `ingestion = None`, `temp_dir = None` (the API process only lists and enqueues).
    pub fn new(
        chats: ChatsResolver,
        jobs: Arc<dyn JobQueuePort>,
        ingestion: Option<Arc<dyn IngestionPort>>,
        temp_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            chats,
            jobs,
            ingestion,
            temp_dir,
        }
    }

    /// Python defaults: `query = None`, `limit = 30`.
    pub async fn list_chats(&self, query: Option<&str>, limit: i64) -> Result<Vec<TelegramChat>, DomainError> {
        self.require_chats()?.list_chats(query, limit.clamp(1, 100)).await
    }

    /// Python defaults: `cursor = None`, `kind = "all"`.
    pub async fn list_media(&self, chat_id: i64, cursor: Option<&str>, kind: &str) -> Result<MediaPage, DomainError> {
        let before = parse_cursor(cursor)?;
        let items = self
            .require_chats()?
            .list_media(chat_id, before, PAGE_SIZE, kind)
            .await?;
        let next_cursor = if items.len() as i64 >= PAGE_SIZE {
            items.last().map(|item| item.message_id.to_string())
        } else {
            None
        };
        Ok(MediaPage { items, next_cursor })
    }

    /// Python defaults: `message_ids = ()`, `all_items = False`.
    pub async fn enqueue(
        &self,
        chat_id: i64,
        message_ids: &[i64],
        all_items: bool,
    ) -> Result<ImportQueued, DomainError> {
        if !all_items && message_ids.is_empty() {
            return Err(DomainError::validation_failed(
                "Choose what to import",
                Some(reason("nothing_selected")),
            ));
        }
        let wanted: HashSet<i64> = message_ids.iter().copied().collect();
        let mut found: Vec<TelegramMediaItem> = Vec::new();
        let chats = self.require_chats()?;
        let mut before: Option<i64> = None;
        for _ in 0..MAX_RESOLVE_PAGES {
            let page = chats.list_media(chat_id, before, PAGE_SIZE, "all").await?;
            found.extend(
                page.iter()
                    .filter(|item| all_items || wanted.contains(&item.message_id))
                    .cloned(),
            );
            if (page.len() as i64) < PAGE_SIZE
                || found.len() >= MAX_IMPORT_ITEMS
                || (!all_items && found.len() == wanted.len())
            {
                break;
            }
            before = page.last().map(|item| item.message_id);
        }
        found.truncate(MAX_IMPORT_ITEMS);
        let selected = found;
        if selected.is_empty() {
            return Err(DomainError::validation_failed(
                "Nothing to import in that chat",
                Some(reason("no_media")),
            ));
        }
        let mut payload = Map::new();
        payload.insert("chat_id".to_string(), Value::from(chat_id));
        payload.insert(
            "items".to_string(),
            Value::Array(
                selected
                    .iter()
                    .map(|item| {
                        let mut entry = Map::new();
                        entry.insert("message_id".to_string(), Value::from(item.message_id));
                        entry.insert("filename".to_string(), Value::from(item.filename.clone()));
                        entry.insert("mime_type".to_string(), Value::from(item.mime_type.clone()));
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
        let job = self
            .jobs
            .enqueue(
                JobType::TelegramImport,
                JobPriority::Metadata.value(),
                payload,
                EnqueueOptions::default(),
            )
            .await?;
        Ok(ImportQueued {
            job_id: job.id,
            queued: selected.len() as i64,
        })
    }

    /// `telegram_import` job. Item failures are skipped; the job fails only if nothing could be imported.
    pub async fn run(&self, job: &Job) -> Result<ImportResult, DomainError> {
        let (Some(ingestion), Some(temp_dir)) = (self.ingestion.as_ref(), self.temp_dir.as_ref()) else {
            return Err(DomainError::simple(
                "internal_error",
                "Telegram import needs an ingestion service",
            ));
        };
        let chat_id = payload_i64(&job.payload, "chat_id")?;
        let items: Vec<Value> = match job.payload.get("items") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        let chats = self.require_chats()?;
        tokio::fs::create_dir_all(temp_dir)
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))?;
        let mut result = ImportResult::default();
        let mut last_error: Option<DomainError> = None;
        for item in &items {
            let empty = Map::new();
            let entry = item.as_object().unwrap_or(&empty);
            let message_id = payload_i64(entry, "message_id")?;
            let temp_path = new_temp_file(temp_dir, "import-").await?;
            let outcome = async {
                chats.download_media(chat_id, message_id, &temp_path).await?;
                let filename = match entry.get("filename") {
                    Some(Value::String(name)) if !name.is_empty() => name.clone(),
                    _ => format!("telegram-{message_id}"),
                };
                let mime_type = match entry.get("mime_type") {
                    Some(Value::String(mime)) if !mime.is_empty() => Some(mime.clone()),
                    _ => None,
                };
                ingestion
                    .upload_file(telegram_upload(
                        temp_path.clone(),
                        filename,
                        mime_type,
                        AssetOrigin::TelegramImport,
                        source_hint(AssetSourceKind::Telegram, None, None, ""),
                    ))
                    .await
            }
            .await;
            remove_temp_file(&temp_path).await;
            match outcome {
                Ok(uploaded) => {
                    if uploaded.duplicate {
                        result.duplicates += 1;
                    } else {
                        result.imported += 1;
                    }
                }
                Err(exc) if exc.code == "telegram_flood_wait" => return Err(exc),
                Err(exc) => {
                    result.failed += 1;
                    tracing::warn!("Telegram item {} could not be imported: {}", message_id, exc.code);
                    last_error = Some(exc);
                }
            }
        }
        if !items.is_empty() && result.failed == items.len() as i64 {
            if let Some(error) = last_error {
                return Err(error);
            }
        }
        Ok(result)
    }

    fn require_chats(&self) -> Result<Arc<dyn TelegramChatsPort>, DomainError> {
        (self.chats)()?.ok_or_else(|| DomainError::storage_unavailable("telegram"))
    }
}

fn reason(value: &str) -> Map<String, Value> {
    let mut details = Map::new();
    details.insert("reason".to_string(), Value::from(value));
    details
}

pub fn parse_cursor(cursor: Option<&str>) -> Result<Option<i64>, DomainError> {
    let Some(raw) = cursor else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let invalid = || {
        let mut details = Map::new();
        details.insert("cursor".to_string(), Value::from(raw));
        DomainError::validation_failed("Invalid cursor", Some(details))
    };
    // Python's `int()` accepts surrounding whitespace, a sign and `_` separators between digits.
    let value: i64 = parse_python_int(raw).ok_or_else(invalid)?;
    if value <= 0 {
        return Err(invalid());
    }
    Ok(Some(value))
}

fn parse_python_int(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let cleaned: String = digits.chars().filter(|c| *c != '_').collect();
    if !cleaned.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<i64>().ok().map(|value| sign * value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests_support::{FakeChats, MemoryJobs};

    fn service(chats: Arc<FakeChats>, jobs: Arc<MemoryJobs>) -> TelegramImportService {
        let resolver: ChatsResolver = Arc::new(move || Ok(Some(chats.clone() as Arc<dyn TelegramChatsPort>)));
        TelegramImportService::new(resolver, jobs, None, None)
    }

    #[test]
    fn cursors_are_positive_message_ids() {
        assert_eq!(parse_cursor(None).unwrap(), None);
        assert_eq!(parse_cursor(Some("  ")).unwrap(), None);
        assert_eq!(parse_cursor(Some("42")).unwrap(), Some(42));
        assert_eq!(parse_cursor(Some(" 7 ")).unwrap(), Some(7));
        for bad in ["0", "-3", "abc", "1.5"] {
            let error = parse_cursor(Some(bad)).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.details.get("cursor"), Some(&Value::from(bad)));
        }
    }

    #[tokio::test]
    async fn media_pages_carry_a_cursor_only_when_full() {
        let chats = Arc::new(FakeChats::with_media(7, 130));
        let jobs = Arc::new(MemoryJobs::default());
        let import = service(chats, jobs);

        let first = import.list_media(7, None, "all").await.unwrap();
        assert_eq!(first.items.len() as i64, PAGE_SIZE);
        let cursor = first.next_cursor.clone().unwrap();
        let second = import.list_media(7, Some(&cursor), "all").await.unwrap();
        assert_eq!(second.items.len() as i64, PAGE_SIZE);
        let third = import
            .list_media(7, second.next_cursor.as_deref(), "all")
            .await
            .unwrap();
        assert_eq!(third.items.len(), 10);
        assert!(third.next_cursor.is_none());
    }

    #[tokio::test]
    async fn enqueue_selects_items_and_refuses_empty_choices() {
        let chats = Arc::new(FakeChats::with_media(7, 130));
        let jobs = Arc::new(MemoryJobs::default());
        let import = service(chats, jobs.clone());

        let nothing = import.enqueue(7, &[], false).await.unwrap_err();
        assert_eq!(nothing.details.get("reason"), Some(&Value::from("nothing_selected")));
        let missing = import.enqueue(7, &[100_000], false).await.unwrap_err();
        assert_eq!(missing.details.get("reason"), Some(&Value::from("no_media")));

        let queued = import.enqueue(7, &[3, 5], false).await.unwrap();
        assert_eq!(queued.queued, 2);
        let all = import.enqueue(7, &[], true).await.unwrap();
        assert_eq!(all.queued, 130);

        let enqueued = jobs.enqueued();
        assert_eq!(enqueued.len(), 2);
        let (job_type, payload) = &enqueued[0];
        assert_eq!(*job_type, JobType::TelegramImport);
        assert_eq!(payload.get("chat_id"), Some(&Value::from(7)));
        let ids: Vec<i64> = payload["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["message_id"].as_i64().unwrap())
            .collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(sorted, vec![3, 5]);
    }

    #[tokio::test]
    async fn without_telegram_the_service_is_unavailable() {
        let jobs = Arc::new(MemoryJobs::default());
        let import = TelegramImportService::new(Arc::new(|| Ok(None)), jobs, None, None);
        assert_eq!(
            import.list_chats(None, 30).await.unwrap_err().code,
            "storage_unavailable"
        );
    }

    #[tokio::test]
    async fn a_runtime_that_cannot_be_built_keeps_its_error() {
        let jobs = Arc::new(MemoryJobs::default());
        let import = TelegramImportService::new(
            Arc::new(|| Err(DomainError::simple("telegram_not_available", "no credentials"))),
            jobs,
            None,
            None,
        );
        assert_eq!(
            import.list_chats(None, 30).await.unwrap_err().code,
            "telegram_not_available"
        );
    }
}
