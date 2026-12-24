//! Search use cases.

use std::sync::Arc;

use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::search::{SearchOrigin, SearchQuery, SearchResultType, SearchResults};
use bento_domain::spaces::SpaceScope;
use bento_ports::search::SearchIndexPort;

#[derive(Debug, Clone, PartialEq)]
pub struct SearchAssetsQuery {
    pub text: String,
    pub result_type: Option<SearchResultType>,
    pub folder_id: Option<String>,
    pub date_from: Option<DateTime<Utc>>,
    pub date_to: Option<DateTime<Utc>>,
    /// Default: 50; clamped to 1..=100 by the use case.
    pub limit: i64,
    pub cursor: Option<String>,
    pub origin: Option<SearchOrigin>,
    pub device_id: Option<String>,
    pub scope: SpaceScope,
}

impl SearchAssetsQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

impl Default for SearchAssetsQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            result_type: None,
            folder_id: None,
            date_from: None,
            date_to: None,
            limit: 50,
            cursor: None,
            origin: None,
            device_id: None,
            scope: SpaceScope::default(),
        }
    }
}

pub struct SearchUseCase {
    index: Arc<dyn SearchIndexPort>,
}

impl SearchUseCase {
    pub fn new(index: Arc<dyn SearchIndexPort>) -> Self {
        Self { index }
    }

    pub async fn execute(&self, query: &SearchAssetsQuery) -> Result<SearchResults, DomainError> {
        let mut results = self
            .index
            .search(&SearchQuery {
                text: query.text.clone(),
                result_type: query.result_type,
                folder_id: query.folder_id.clone(),
                date_from: query.date_from,
                date_to: query.date_to,
                limit: query.limit.min(100).max(1),
                cursor: query.scope.open_cursor(query.cursor.as_deref())?.map(str::to_string),
                origin: query.origin,
                device_id: query.device_id.clone(),
                scope: query.scope.clone(),
            })
            .await?;
        results.next_cursor = query.scope.seal_cursor(results.next_cursor);
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use bento_domain::assets::Asset;
    use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
    use parking_lot::Mutex;

    /// Records the query and answers with an error, so the test needs no `SearchResults`.
    #[derive(Default)]
    struct RecordingIndex {
        queries: Mutex<Vec<SearchQuery>>,
    }

    #[async_trait]
    impl SearchIndexPort for RecordingIndex {
        async fn index_asset(&self, _asset: &Asset) -> Result<(), DomainError> {
            Ok(())
        }

        async fn index_ocr(&self, _block: &OCRBlock) -> Result<(), DomainError> {
            Ok(())
        }

        async fn index_embedding(&self, _record: &EmbeddingRecord) -> Result<(), DomainError> {
            Ok(())
        }

        async fn remove_asset(&self, _asset_id: &str) -> Result<(), DomainError> {
            Ok(())
        }

        async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError> {
            self.queries.lock().push(query.clone());
            Err(DomainError::simple("recorded", "recorded"))
        }
    }

    #[tokio::test]
    async fn execute_clamps_the_limit_and_forwards_every_filter() {
        let index = Arc::new(RecordingIndex::default());
        let use_case = SearchUseCase::new(index.clone());

        for (limit, expected) in [(0, 1), (-5, 1), (50, 50), (100, 100), (500, 100)] {
            let query = SearchAssetsQuery {
                limit,
                folder_id: Some("folder_1".to_string()),
                device_id: Some("device_1".to_string()),
                cursor: Some("c".to_string()),
                ..SearchAssetsQuery::new("playa")
            };
            let _ = use_case.execute(&query).await;
            let sent = index.queries.lock().last().cloned().unwrap();
            assert_eq!(sent.limit, expected);
            assert_eq!(sent.text, "playa");
            assert_eq!(sent.folder_id.as_deref(), Some("folder_1"));
            assert_eq!(sent.device_id.as_deref(), Some("device_1"));
            assert_eq!(sent.cursor.as_deref(), Some("c"));
            assert_eq!(sent.scope, SpaceScope::default());
        }
    }

    #[tokio::test]
    async fn a_cursor_of_another_space_never_reaches_the_index() {
        let index = Arc::new(RecordingIndex::default());
        let use_case = SearchUseCase::new(index.clone());
        let scope = SpaceScope::one("spc_a");
        let ask = |cursor: Option<String>| SearchAssetsQuery {
            cursor,
            scope: scope.clone(),
            ..SearchAssetsQuery::new("playa")
        };
        let error = use_case.execute(&ask(Some("50".to_string()))).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(index.queries.lock().is_empty());
        let _ = use_case.execute(&ask(scope.seal_cursor(Some("50".to_string())))).await;
        let sent = index.queries.lock().last().cloned().unwrap();
        assert_eq!((sent.cursor.as_deref(), sent.scope), (Some("50"), scope));
    }
}
