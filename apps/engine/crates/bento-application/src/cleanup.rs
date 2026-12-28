//! Guided cleanup ("Limpieza"): builds the review of one kind (`bento_domain::cleanup`) and, for similar photos,
//! hashes in bounded batches the thumbnails that have no difference hash yet. Moving the chosen items to the trash
//! is the ordinary bulk trash (`PhotosUseCases::bulk`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bento_domain::cleanup::{
    CleanupGroup, CleanupKind, SIMILAR_MAX_DISTANCE, first_groups, large_video_groups, screenshot_cutoff,
    screenshot_groups, similar_groups,
};
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;
use bento_ports::cleanup::{CleanupRepositoryPort, ThumbnailHashPort};
use bento_ports::repositories::ClockPort;

/// The most assets one review returns.
pub const MAX_REVIEW_ASSETS: i64 = 2_000;
pub const DEFAULT_REVIEW_ASSETS: i64 = 500;
/// The most photos the similar review compares (the newest ones).
pub const MAX_SIMILAR_CANDIDATES: i64 = 100_000;
/// How long a thumbnail that could not be fetched is left out of the hashing batches.
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(10 * 60);
/// The most screenshots or videos a review reads before grouping.
const MAX_LISTED_CANDIDATES: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HashBudget {
    /// Thumbnails hashed per request at most.
    pub batch: i64,
    /// Time spent hashing per request at most (the batch stops early past it).
    pub time: Duration,
}

impl Default for HashBudget {
    fn default() -> Self {
        Self {
            batch: 300,
            time: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CleanupQuery {
    pub kind: CleanupKind,
    pub scope: SpaceScope,
    /// Assets to return at most, across groups (whole groups only; the first one always whole).
    pub limit: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReview {
    pub kind: CleanupKind,
    pub groups: Vec<CleanupGroup>,
    /// Bytes of everything suggested in `groups`.
    pub selected_bytes: i64,
    /// More groups exist than `limit` let through.
    pub truncated: bool,
    /// Photos whose thumbnail is not hashed yet (similar photos only): asking again hashes the next batch.
    pub pending: i64,
}

pub struct CleanupUseCases {
    repository: Arc<dyn CleanupRepositoryPort>,
    hashes: Arc<dyn ThumbnailHashPort>,
    clock: Arc<dyn ClockPort>,
    budget: HashBudget,
    /// Thumbnails that could not be fetched, and when: skipped for `RETRY_FAILED_AFTER` instead of blocking the batch.
    failed: Mutex<HashMap<String, Instant>>,
}

impl CleanupUseCases {
    pub fn new(
        repository: Arc<dyn CleanupRepositoryPort>,
        hashes: Arc<dyn ThumbnailHashPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            repository,
            hashes,
            clock,
            budget: HashBudget::default(),
            failed: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_budget(mut self, budget: HashBudget) -> Self {
        self.budget = budget;
        self
    }

    pub async fn review(&self, query: &CleanupQuery) -> Result<CleanupReview, DomainError> {
        let limit = query.limit.clamp(1, MAX_REVIEW_ASSETS);
        let mut pending = 0;
        let groups = match query.kind {
            CleanupKind::Similar => {
                pending = self.hash_next_batch(&query.scope).await?;
                let candidates = self
                    .repository
                    .photo_candidates(&query.scope, MAX_SIMILAR_CANDIDATES)
                    .await?;
                similar_groups(&candidates, SIMILAR_MAX_DISTANCE)
            }
            CleanupKind::Screenshots => {
                let cutoff = screenshot_cutoff(self.clock.now());
                let candidates = self
                    .repository
                    .screenshot_candidates(&query.scope, &cutoff, MAX_LISTED_CANDIDATES)
                    .await?;
                screenshot_groups(&candidates)
            }
            CleanupKind::LargeVideos => {
                let candidates = self.repository.video_candidates(&query.scope, limit).await?;
                large_video_groups(&candidates)
            }
        };
        let (groups, truncated) = first_groups(groups, limit as usize);
        Ok(CleanupReview {
            kind: query.kind,
            selected_bytes: groups.iter().map(|group| group.selected_bytes).sum(),
            groups,
            truncated,
            pending,
        })
    }

    /// Hashes up to one batch of unhashed thumbnails within the time budget; returns how many are left. A thumbnail
    /// that cannot be decoded is stored as unreadable (not tried again); one that is not available now (no thumbnail
    /// yet, or not reachable) is skipped for `RETRY_FAILED_AFTER`.
    async fn hash_next_batch(&self, scope: &SpaceScope) -> Result<i64, DomainError> {
        let skipped: HashSet<String> = self
            .failed
            .lock()
            .map(|mut failed| {
                failed.retain(|_, at| at.elapsed() < RETRY_FAILED_AFTER);
                failed.keys().cloned().collect()
            })
            .unwrap_or_default();
        let ids: Vec<String> = self
            .repository
            .unhashed_photo_ids(scope, self.budget.batch + skipped.len() as i64)
            .await?
            .into_iter()
            .filter(|asset_id| !skipped.contains(asset_id))
            .take(self.budget.batch.max(0) as usize)
            .collect();
        if ids.is_empty() {
            return self.repository.count_unhashed_photos(scope).await;
        }
        let started = Instant::now();
        let mut hashes = Vec::with_capacity(ids.len());
        for asset_id in ids {
            match self.hashes.thumbnail_dhash(&asset_id).await {
                Ok(hash) => hashes.push((asset_id, hash)),
                Err(error) => {
                    tracing::debug!(code = %error.code, "thumbnail hash skipped");
                    if let Ok(mut failed) = self.failed.lock() {
                        failed.insert(asset_id, Instant::now());
                    }
                }
            }
            if started.elapsed() >= self.budget.time {
                break;
            }
        }
        self.repository.save_dhashes(&hashes, self.clock.now()).await?;
        self.repository.count_unhashed_photos(scope).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use chrono::{DateTime, Utc};

    use bento_domain::cleanup::CleanupCandidate;

    use super::*;

    struct Clock;

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            DateTime::parse_from_rfc3339("2026-12-28T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc)
        }
    }

    #[derive(Default)]
    struct Library {
        photos: Mutex<Vec<CleanupCandidate>>,
        screenshots: Vec<CleanupCandidate>,
        videos: Vec<CleanupCandidate>,
        hashed: Mutex<HashMap<String, Option<u64>>>,
        cutoffs: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl CleanupRepositoryPort for Library {
        async fn photo_candidates(&self, _: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError> {
            let hashed = self.hashed.lock().unwrap();
            Ok(self
                .photos
                .lock()
                .unwrap()
                .iter()
                .take(limit as usize)
                .map(|photo| CleanupCandidate {
                    dhash: hashed.get(&photo.asset_id).copied().flatten(),
                    ..photo.clone()
                })
                .collect())
        }

        async fn screenshot_candidates(
            &self,
            _: &SpaceScope,
            before: &str,
            _: i64,
        ) -> Result<Vec<CleanupCandidate>, DomainError> {
            self.cutoffs.lock().unwrap().push(before.to_string());
            Ok(self
                .screenshots
                .iter()
                .filter(|shot| shot.taken_local.as_deref().is_some_and(|taken| taken < before))
                .cloned()
                .collect())
        }

        async fn video_candidates(&self, _: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError> {
            Ok(self.videos.iter().take(limit as usize).cloned().collect())
        }

        async fn unhashed_photo_ids(&self, _: &SpaceScope, limit: i64) -> Result<Vec<String>, DomainError> {
            let hashed = self.hashed.lock().unwrap();
            Ok(self
                .photos
                .lock()
                .unwrap()
                .iter()
                .filter(|photo| !hashed.contains_key(&photo.asset_id))
                .take(limit as usize)
                .map(|photo| photo.asset_id.clone())
                .collect())
        }

        async fn count_unhashed_photos(&self, scope: &SpaceScope) -> Result<i64, DomainError> {
            Ok(self.unhashed_photo_ids(scope, i64::MAX).await?.len() as i64)
        }

        async fn save_dhashes(&self, hashes: &[(String, Option<u64>)], _: DateTime<Utc>) -> Result<(), DomainError> {
            self.hashed.lock().unwrap().extend(hashes.iter().cloned());
            Ok(())
        }
    }

    /// Thumbnails by id: `Ok(None)` unreadable, `Err` not reachable now.
    struct Thumbnails(HashMap<String, Result<Option<u64>, DomainError>>);

    #[async_trait]
    impl ThumbnailHashPort for Thumbnails {
        async fn thumbnail_dhash(&self, asset_id: &str) -> Result<Option<u64>, DomainError> {
            self.0.get(asset_id).cloned().unwrap_or(Ok(None))
        }
    }

    fn photo(id: &str, taken: &str, size: i64) -> CleanupCandidate {
        CleanupCandidate {
            asset_id: id.to_string(),
            dhash: None,
            size_bytes: size,
            width: Some(4000),
            height: Some(3000),
            favorite: false,
            taken_local: Some(taken.to_string()),
        }
    }

    fn use_cases(library: Arc<Library>, thumbnails: Thumbnails, batch: i64) -> CleanupUseCases {
        CleanupUseCases::new(library, Arc::new(thumbnails), Arc::new(Clock)).with_budget(HashBudget {
            batch,
            time: Duration::from_secs(60),
        })
    }

    fn query(kind: CleanupKind) -> CleanupQuery {
        CleanupQuery {
            kind,
            scope: SpaceScope::default(),
            limit: DEFAULT_REVIEW_ASSETS,
        }
    }

    #[tokio::test]
    async fn similar_photos_are_hashed_in_batches_then_grouped() {
        let library = Arc::new(Library::default());
        *library.photos.lock().unwrap() = vec![
            photo("a", "2026-05-01T10:00:00", 3_000),
            photo("b", "2026-05-01T10:00:01", 2_000),
            photo("c", "2026-05-01T10:00:02", 1_000),
            photo("unreadable", "2026-05-01T10:00:03", 1_000),
            photo("offline", "2026-05-01T10:00:04", 1_000),
        ];
        let thumbnails = Thumbnails(HashMap::from([
            ("a".to_string(), Ok(Some(0b1111))),
            ("b".to_string(), Ok(Some(0b1110))),
            ("c".to_string(), Ok(Some(u64::MAX))),
            ("unreadable".to_string(), Ok(None)),
            ("offline".to_string(), Err(DomainError::invalid("not now"))),
        ]));
        let cleanup = use_cases(library.clone(), thumbnails, 2);

        let first = cleanup.review(&query(CleanupKind::Similar)).await.unwrap();
        assert_eq!(first.pending, 3);
        assert_eq!(first.groups.len(), 1);
        let group = &first.groups[0];
        assert_eq!(group.asset_ids, vec!["a", "b"]);
        assert_eq!(group.keep_asset_id.as_deref(), Some("a"));
        assert_eq!(group.selected_asset_ids, vec!["b"]);
        assert_eq!(first.selected_bytes, 2_000);

        assert_eq!(cleanup.review(&query(CleanupKind::Similar)).await.unwrap().pending, 1);
        // The offline thumbnail stays pending (never stored as unreadable) and does not hold up the next batches.
        assert_eq!(cleanup.review(&query(CleanupKind::Similar)).await.unwrap().pending, 1);
        assert_eq!(
            library.unhashed_photo_ids(&SpaceScope::default(), 10).await.unwrap(),
            vec!["offline"]
        );
        library
            .photos
            .lock()
            .unwrap()
            .push(photo("late", "2026-05-01T10:00:05", 1_000));
        assert_eq!(cleanup.review(&query(CleanupKind::Similar)).await.unwrap().pending, 1);
        assert_eq!(library.hashed.lock().unwrap().get("late"), Some(&None));
        assert_eq!(library.hashed.lock().unwrap().get("unreadable"), Some(&None));
    }

    #[tokio::test]
    async fn screenshots_older_than_a_month_by_month() {
        let library = Arc::new(Library {
            screenshots: vec![
                photo("recent", "2026-12-20T10:00:00", 10),
                photo("nov", "2026-11-02T10:00:00", 10),
                photo("oct", "2026-10-02T10:00:00", 15),
            ],
            ..Library::default()
        });
        let review = use_cases(library.clone(), Thumbnails(HashMap::new()), 10)
            .review(&query(CleanupKind::Screenshots))
            .await
            .unwrap();
        assert_eq!(library.cutoffs.lock().unwrap().as_slice(), ["2026-11-28T00:00:00"]);
        let keys: Vec<&str> = review.groups.iter().map(|group| group.key.as_str()).collect();
        assert_eq!(keys, vec!["2026-11", "2026-10"]);
        assert_eq!(
            (review.selected_bytes, review.pending, review.truncated),
            (25, 0, false)
        );
    }

    #[tokio::test]
    async fn large_videos_are_capped_by_the_limit_and_suggest_nothing() {
        let library = Arc::new(Library {
            videos: vec![
                photo("big", "2026-01-01T00:00:00", 900),
                photo("small", "2026-01-01T00:00:00", 10),
            ],
            ..Library::default()
        });
        let review = use_cases(library, Thumbnails(HashMap::new()), 10)
            .review(&CleanupQuery {
                limit: 1,
                ..query(CleanupKind::LargeVideos)
            })
            .await
            .unwrap();
        assert_eq!(review.groups[0].asset_ids, vec!["big"]);
        assert_eq!(review.selected_bytes, 0);
    }

    #[tokio::test]
    async fn an_empty_library_has_nothing_to_review() {
        let cleanup = use_cases(Arc::new(Library::default()), Thumbnails(HashMap::new()), 10);
        for kind in [CleanupKind::Similar, CleanupKind::Screenshots, CleanupKind::LargeVideos] {
            let review = cleanup.review(&query(kind)).await.unwrap();
            assert!(review.groups.is_empty(), "{kind:?}");
            assert_eq!((review.selected_bytes, review.pending), (0, 0));
        }
    }
}
