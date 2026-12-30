//! `reembed` job: move indexable files into a new embedding space (blue/green).
//!
//! Contract: `docs/api/smart-search-contract.md` §Re-indexing. Activating a different space (model, revision or
//! dims) registers it as `building` and queues `reembed`. The job pages through indexable assets (this device's own
//! files plus eligible peer files when `index_peer_assets` is enabled; never Telegram-origin assets) and queues one
//! `embedding` job per asset that has no vectors in the new space yet. Search keeps the `active` space until the new
//! one reaches 100 % (every indexable asset has vectors in it, or its embedding job finished without them), or until
//! the person chooses "Usar ya". Then one transaction flips the active pointer, retires the old space and drops its
//! rows and search table; only after that are the old model files deleted.
//!
//! Progress comes from the database: a scan counts the indexable assets and the ones still waiting for an embedding
//! job (no vectors in the space yet, and a queued/running job), so `indexing.done/total` survives restarts. The
//! worker calls `embedding_job_finished(asset_id, space_id)` when an embedding job ends for good (done, or failed on
//! its last attempt). Between scans that advances `indexing.done` by one per asset, whatever the job retries were;
//! a new scan runs at least every `PROGRESS_RESCAN_SECONDS`, when the last pending asset finished (the final check:
//! flip, `ready`), and for a space this process has not scanned yet (after a restart, the job's `payload.space_id`
//! names it). While embedding jobs are still pending the job also re-queues itself (`phase: "wait"`) as a fallback;
//! it has a lower priority than the embedding jobs, so it only runs once they drained.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::Value;

use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobPriority, JobStatus, JobType};
use bento_domain::smart_search::{EmbeddingSpaceState, parse_space_id};
use bento_ports::indexing::AssetSourceKindsPort;
use bento_ports::jobs::{ActiveJobsPort, EnqueueOptions, JobQueuePort, NewJob};
use bento_ports::models::{ModelCatalogPort, ModelStorePort};
use bento_ports::repositories::ClockPort;

use crate::indexing::reindex::{
    IndexableAssetsPort, REINDEX_PAGE_SIZE, SpaceVectorsPort, embedding_payload, indexable_asset_pages,
};
use crate::smart_search::activation::ReembedControlPort;

pub use bento_ports::models::EmbeddingSpacesPort;

const LOG_TARGET: &str = "bento.smart_search.reembed";

/// After the embedding jobs it queues, so a `wait` check runs once they drained.
pub const REEMBED_PRIORITY: i64 = JobPriority::Embedding as i64 + 1;
pub const REEMBED_POLL_SECONDS: i64 = 60;
/// Live progress is re-read from the database at least this often while a space fills.
pub const PROGRESS_RESCAN_SECONDS: i64 = 10;
pub const PHASE_QUEUE: &str = "queue";
pub const PHASE_WAIT: &str = "wait";

const INVALID_EMBEDDING_SPACE: &str = "invalid_embedding_space";

fn embedding_types() -> HashSet<JobType> {
    HashSet::from([JobType::Embedding])
}

/// Reports progress to the smart search status (`indexing.done/total`) and the flip.
#[async_trait]
pub trait ReembedObserverPort: Send + Sync {
    async fn progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError>;

    async fn activated(&self, space_id: &str, dropped_space_ids: &[String]) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReembedProgress {
    pub space_id: String,
    pub done: i64,
    pub total: i64,
    pub queued: i64,
    /// The space serves search (it was active already or the flip just happened).
    pub active: bool,
    pub dropped_space_ids: Vec<String>,
    pub scheduled_check: bool,
}

impl ReembedProgress {
    fn empty(space_id: &str) -> Self {
        Self {
            space_id: space_id.to_string(),
            ..Self::default()
        }
    }

    pub fn complete(&self) -> bool {
        self.done >= self.total
    }
}

/// A space's last scan in this process: its asset count, the assets still waiting for an embedding job, and when.
#[derive(Debug, Clone)]
struct Tracked {
    total: i64,
    pending: HashSet<String>,
    scanned_at: DateTime<Utc>,
}

/// What a finished embedding job means for one space.
enum Step {
    Skip,
    Rescan,
    Report(i64, i64),
}

/// Keyword arguments of `ReembedService(...)` that have defaults.
#[derive(Clone)]
pub struct ReembedServiceOptions {
    pub catalog: Option<Arc<dyn ModelCatalogPort>>,
    pub store: Option<Arc<dyn ModelStorePort>>,
    pub observer: Option<Arc<dyn ReembedObserverPort>>,
    pub source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    /// A live boolean setting, default `false`.
    pub allow_peer_assets: Arc<dyn Fn() -> bool + Send + Sync>,
    pub page_size: i64,
    pub poll_seconds: i64,
    /// False on a phone (`embeds_documents`): it queues no embedding jobs, so a new space is complete once the
    /// already queued ones drained, and search uses the vectors that sync brings from a desktop.
    pub embeds_documents: bool,
}

impl Default for ReembedServiceOptions {
    fn default() -> Self {
        Self {
            catalog: None,
            store: None,
            observer: None,
            source_kinds: None,
            allow_peer_assets: Arc::new(|| false),
            page_size: REINDEX_PAGE_SIZE,
            poll_seconds: REEMBED_POLL_SECONDS,
            embeds_documents: true,
        }
    }
}

pub struct ReembedService {
    assets: Arc<dyn IndexableAssetsPort>,
    spaces: Arc<dyn EmbeddingSpacesPort>,
    vectors: Arc<dyn SpaceVectorsPort>,
    jobs: Arc<dyn JobQueuePort>,
    active: Arc<dyn ActiveJobsPort>,
    clock: Arc<dyn ClockPort>,
    catalog: Option<Arc<dyn ModelCatalogPort>>,
    store: Option<Arc<dyn ModelStorePort>>,
    observer: Option<Arc<dyn ReembedObserverPort>>,
    source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    peer_indexing_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    page_size: i64,
    poll_seconds: i64,
    embeds_documents: bool,
    tracked: Mutex<HashMap<String, Tracked>>,
    /// Spaces whose last scan found nothing pending (or that are gone): a finished job naming one needs no scan.
    settled: Mutex<HashSet<String>>,
    /// The `wait` check job id last scheduled per space, dropped once live progress completed the space.
    checks: Mutex<HashMap<String, String>>,
}

impl ReembedService {
    pub fn new(
        assets: Arc<dyn IndexableAssetsPort>,
        spaces: Arc<dyn EmbeddingSpacesPort>,
        vectors: Arc<dyn SpaceVectorsPort>,
        jobs: Arc<dyn JobQueuePort>,
        active: Arc<dyn ActiveJobsPort>,
        clock: Arc<dyn ClockPort>,
        options: ReembedServiceOptions,
    ) -> Self {
        Self {
            assets,
            spaces,
            vectors,
            jobs,
            active,
            clock,
            catalog: options.catalog,
            store: options.store,
            observer: options.observer,
            source_kinds: options.source_kinds,
            peer_indexing_enabled: options.allow_peer_assets,
            page_size: options.page_size.max(1),
            poll_seconds: options.poll_seconds.max(1),
            embeds_documents: options.embeds_documents,
            tracked: Mutex::new(HashMap::new()),
            settled: Mutex::new(HashSet::new()),
            checks: Mutex::new(HashMap::new()),
        }
    }

    /// Queue the `reembed` job for a registered space (the activation flow calls this).
    pub async fn start(&self, space_id: &str) -> Result<Job, DomainError> {
        parse_space_id(space_id)?;
        self.jobs
            .enqueue(
                JobType::Reembed,
                REEMBED_PRIORITY,
                details! {"space_id" => space_id, "phase" => PHASE_QUEUE},
                EnqueueOptions::default(),
            )
            .await
    }

    pub async fn handle(&self, job: &Job) -> Result<ReembedProgress, DomainError> {
        let space_id = match job.payload.get("space_id") {
            Some(Value::String(space_id)) if !space_id.is_empty() => space_id.clone(),
            // A wiring bug.
            _ => return Err(DomainError::simple("internal_error", "Re-embed job missing space_id")),
        };
        let phase = match job.payload.get("phase") {
            Some(Value::String(phase)) => phase.clone(),
            Some(other) => other.to_string(),
            None => PHASE_QUEUE.to_string(),
        };
        {
            let mut checks = self.checks.lock();
            if checks.get(&space_id) == Some(&job.id) {
                checks.remove(&space_id);
            }
        }
        self.run(&space_id, phase != PHASE_WAIT, true).await
    }

    /// Scan, report progress, and flip once nothing is pending. `schedule = false` adds no `wait` check (the caller
    /// already has one queued). Defaults: `queue = True`, `schedule = True`.
    pub async fn run(&self, space_id: &str, queue: bool, schedule: bool) -> Result<ReembedProgress, DomainError> {
        let mut state = self.spaces.space_state(space_id).await?;
        if matches!(state, None | Some(EmbeddingSpaceState::Retired)) {
            self.tracked.lock().remove(space_id);
            self.settled.lock().insert(space_id.to_string());
            tracing::info!(target: LOG_TARGET, "Skipped re-embedding into a space that is no longer in use");
            return Ok(ReembedProgress::empty(space_id));
        }

        let mut dropped: Vec<String> = Vec::new();
        if state == Some(EmbeddingSpaceState::Building) && self.spaces.active_space_id().await?.is_none() {
            dropped = self.activate(space_id).await?; // nothing to keep serving: the first space is live at once
            state = Some(EmbeddingSpaceState::Active);
        }

        let (total, pending_ids, queued) = self.scan(space_id, queue && self.embeds_documents).await?;
        let pending = pending_ids.len() as i64;
        let done = total - pending;
        if pending > 0 {
            self.tracked.lock().insert(
                space_id.to_string(),
                Tracked {
                    total,
                    pending: pending_ids,
                    scanned_at: self.clock.now(),
                },
            );
            self.settled.lock().remove(space_id);
        } else {
            self.tracked.lock().remove(space_id);
            self.settled.lock().insert(space_id.to_string());
        }
        if let Some(observer) = &self.observer {
            observer.progress(space_id, done, total).await?;
        }

        if pending == 0 {
            if state != Some(EmbeddingSpaceState::Active) {
                dropped = self.activate(space_id).await?;
            }
            return Ok(ReembedProgress {
                space_id: space_id.to_string(),
                done,
                total,
                queued,
                active: true,
                dropped_space_ids: dropped,
                scheduled_check: false,
            });
        }

        if schedule {
            self.schedule_check(space_id).await?;
        }
        Ok(ReembedProgress {
            space_id: space_id.to_string(),
            done,
            total,
            queued,
            active: state == Some(EmbeddingSpaceState::Active),
            dropped_space_ids: dropped,
            scheduled_check: schedule,
        })
    }

    /// An embedding job for `asset_id` ended for good (no space named; see [`Self::embedding_job_finished`]).
    pub async fn embedding_finished(&self, asset_id: &str) -> Result<(), DomainError> {
        self.embedding_job_finished(asset_id, None).await
    }

    /// An embedding job for `asset_id` (filling `space_id`, its `payload.space_id`) ended for good. Idempotent: an
    /// asset counts once per scan, so retries and duplicate jobs never over-count.
    ///
    /// The count is re-read from the database when this process has not scanned the space yet (a worker restart
    /// lost the in-memory state), when the scan is older than `PROGRESS_RESCAN_SECONDS`, and when the last pending
    /// asset finished; then the final check runs at once (no waiting for the next `wait` job).
    pub async fn embedding_job_finished(&self, asset_id: &str, space_id: Option<&str>) -> Result<(), DomainError> {
        let mut space_ids: Vec<String> = self.tracked.lock().keys().cloned().collect();
        if let Some(hint) = space_id.filter(|id| !id.is_empty()) {
            if !space_ids.iter().any(|id| id == hint) && !self.settled.lock().contains(hint) {
                space_ids.push(hint.to_string());
            }
        }
        let now = self.clock.now();
        for space_id in space_ids {
            let step = {
                let mut tracked = self.tracked.lock();
                match tracked.get_mut(&space_id) {
                    None => Step::Rescan,
                    Some(entry) => {
                        if !entry.pending.remove(asset_id) {
                            Step::Skip
                        } else if entry.pending.is_empty()
                            || now - entry.scanned_at >= Duration::seconds(PROGRESS_RESCAN_SECONDS)
                        {
                            Step::Rescan
                        } else {
                            Step::Report(entry.total - entry.pending.len() as i64, entry.total)
                        }
                    }
                }
            };
            match step {
                Step::Skip => {}
                Step::Rescan => {
                    let progress = self.run(&space_id, false, false).await?;
                    if progress.complete() {
                        self.drop_check(&space_id).await?;
                    }
                }
                Step::Report(done, total) => {
                    if let Some(observer) = &self.observer {
                        observer.progress(&space_id, done, total).await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Flip to the space before it reaches 100 % ("Usar ya"); the queued embedding jobs keep filling it.
    pub async fn use_now(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        match self.spaces.space_state(space_id).await? {
            None | Some(EmbeddingSpaceState::Retired) => Err(DomainError::new(
                INVALID_EMBEDDING_SPACE,
                "Unknown embedding space",
                details! {"space_id" => space_id},
            )),
            Some(EmbeddingSpaceState::Active) => Ok(Vec::new()),
            Some(EmbeddingSpaceState::Building) => self.activate(space_id).await,
        }
    }

    /// (indexable assets, the ids of those still waiting for an embedding job, jobs queued now).
    async fn scan(&self, space_id: &str, queue: bool) -> Result<(i64, HashSet<String>, i64), DomainError> {
        let mut total = 0i64;
        let mut queued = 0i64;
        let mut pending: HashSet<String> = HashSet::new();
        let types = embedding_types();
        let mut pages = indexable_asset_pages(
            self.assets.clone(),
            self.source_kinds.clone(),
            (self.peer_indexing_enabled)(),
            self.page_size,
        );
        while let Some(page) = pages.next_page().await? {
            total += page.len() as i64;
            let ids: Vec<String> = page.iter().map(|asset| asset.id.clone()).collect();
            let embedded = self.vectors.assets_with_vectors(space_id, &ids).await?;
            let missing: Vec<String> = ids.into_iter().filter(|id| !embedded.contains(id)).collect();
            let active = self.active.active_asset_ids(&missing, &types).await?;
            let mut new_jobs = Vec::new();
            for asset_id in missing {
                if active.contains(&asset_id) {
                    pending.insert(asset_id);
                } else if queue {
                    new_jobs.push(NewJob {
                        r#type: JobType::Embedding,
                        priority: JobPriority::Embedding as i64,
                        payload: embedding_payload(&asset_id, Some(space_id)),
                        options: EnqueueOptions {
                            asset_id: Some(asset_id.clone()),
                            ..EnqueueOptions::default()
                        },
                    });
                    pending.insert(asset_id);
                }
                // Otherwise its job already ran and produced no vector (no text, a failure): it counts as done.
            }
            if !new_jobs.is_empty() {
                // One transaction per page: thousands of single-row commits would starve the catalog's other writers.
                queued += new_jobs.len() as i64;
                self.jobs.enqueue_many(new_jobs).await?;
            }
        }
        Ok((total, pending, queued))
    }

    async fn schedule_check(&self, space_id: &str) -> Result<(), DomainError> {
        let job = self
            .jobs
            .enqueue(
                JobType::Reembed,
                REEMBED_PRIORITY,
                details! {"space_id" => space_id, "phase" => PHASE_WAIT},
                EnqueueOptions::default(),
            )
            .await?;
        let scheduled = Job {
            run_after: Some(self.clock.now() + Duration::seconds(self.poll_seconds)),
            ..job
        };
        self.jobs.save(&scheduled).await?;
        self.checks.lock().insert(space_id.to_string(), scheduled.id);
        Ok(())
    }

    /// Live progress finished the space: its `wait` check has nothing left to do. Left queued, it could run after a
    /// removal and a new activation of the same space and count the new space's files as done.
    async fn drop_check(&self, space_id: &str) -> Result<(), DomainError> {
        let Some(job_id) = self.checks.lock().remove(space_id) else {
            return Ok(());
        };
        if let Some(job) = self.jobs.get(&job_id).await? {
            if job.status == JobStatus::Queued {
                self.jobs.save(&job.complete(self.clock.now())).await?;
            }
        }
        Ok(())
    }

    async fn activate(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        let dropped = self.spaces.activate_space(space_id).await?;
        tracing::info!(
            target: LOG_TARGET,
            "Search now uses the new embedding space ({} older spaces dropped)",
            dropped.len()
        );
        self.remove_model_files(space_id, &dropped);
        if let Some(observer) = &self.observer {
            observer.activated(space_id, &dropped).await?;
        }
        Ok(dropped)
    }

    /// Delete the files of models no longer used by the active space (after the flip committed).
    fn remove_model_files(&self, space_id: &str, dropped: &[String]) {
        let (Some(catalog), Some(store)) = (&self.catalog, &self.store) else {
            return;
        };
        let Ok((model_id, revision, _)) = parse_space_id(space_id) else {
            return;
        };
        let mut seen: HashSet<&str> = HashSet::new();
        for old in dropped {
            if !seen.insert(old.as_str()) {
                continue;
            }
            let Ok((old_model, old_revision, _)) = parse_space_id(old) else {
                continue;
            };
            // Legacy spaces have no managed files; a dims change keeps the same model.
            if old_revision.is_empty() || (old_model == model_id && old_revision == revision) {
                continue;
            }
            let Some(spec) = catalog.get(&old_model, Some(&old_revision)) else {
                continue;
            };
            match store.remove(&spec) {
                Ok(freed) => tracing::info!(target: LOG_TARGET, "Deleted an old model's files ({freed} bytes)"),
                // Leftover files never undo the flip.
                Err(error) => {
                    tracing::warn!(target: LOG_TARGET, code = %error.code, "Could not delete an old model's files")
                }
            }
        }
    }
}

#[async_trait]
impl ReembedControlPort for ReembedService {
    async fn start(&self, space_id: &str) -> Result<(), DomainError> {
        ReembedService::start(self, space_id).await.map(|_| ())
    }

    async fn use_now(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        ReembedService::use_now(self, space_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState};
    use bento_domain::smart_search::{Modality, ModelFile, ModelFileRole, ModelSpec, Pooling, space_id_for};
    use bento_ports::jobs::ClaimOptions;
    use bento_ports::models::InstalledModel;
    use chrono::{DateTime, TimeZone, Utc};
    use serde_json::{Map, json};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap()
    }

    fn old() -> String {
        space_id_for("old-model", &"a".repeat(40), 512)
    }

    fn new_space() -> String {
        space_id_for("new-model", &"b".repeat(40), 512)
    }

    fn new_smaller() -> String {
        space_id_for("old-model", &"a".repeat(40), 256)
    }

    fn asset(id: &str, origin: Option<AssetOrigin>) -> Asset {
        let metadata = AssetMetadata::new(format!("{id}.txt"), "text/plain", 1, "a".repeat(64)).unwrap();
        let mut asset = Asset::new(
            id,
            AssetKind::Document,
            AssetMode::Drive,
            None,
            format!("{id}.txt"),
            metadata,
            ProcessingState::Indexed,
            false,
            now(),
            now(),
        )
        .unwrap();
        asset.origin = origin;
        asset
    }

    fn library() -> Vec<Asset> {
        vec![
            asset("asset_1", Some(AssetOrigin::Device)),
            asset("asset_2", Some(AssetOrigin::Device)),
            asset("asset_3", Some(AssetOrigin::Device)),
            asset("asset_4", Some(AssetOrigin::Device)),
            asset("asset_5", Some(AssetOrigin::Device)),
            asset("asset_inbox", Some(AssetOrigin::TelegramInbox)),
            asset("asset_import", Some(AssetOrigin::TelegramImport)),
            asset("asset_peer", None),
        ]
    }

    struct Clock(Mutex<DateTime<Utc>>);

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock()
        }
    }

    struct Assets {
        items: Vec<Asset>,
        calls: Mutex<Vec<(Option<String>, i64)>>,
    }

    #[async_trait]
    impl IndexableAssetsPort for Assets {
        async fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DomainError> {
            self.calls.lock().push((after_id.map(str::to_string), limit));
            let mut ordered = self.items.clone();
            ordered.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(ordered
                .into_iter()
                .filter(|asset| after_id.is_none_or(|after| asset.id.as_str() > after))
                .take(limit as usize)
                .collect())
        }
    }

    struct Spaces {
        states: Mutex<Vec<(String, EmbeddingSpaceState)>>,
        flips: Mutex<Vec<String>>,
    }

    impl Spaces {
        fn state(&self, space_id: &str) -> Option<EmbeddingSpaceState> {
            self.states
                .lock()
                .iter()
                .find(|(id, _)| id == space_id)
                .map(|(_, state)| *state)
        }

        fn set(&self, space_id: &str, state: EmbeddingSpaceState) {
            let mut states = self.states.lock();
            match states.iter_mut().find(|(id, _)| id == space_id) {
                Some(entry) => entry.1 = state,
                None => states.push((space_id.to_string(), state)),
            }
        }
    }

    #[async_trait]
    impl EmbeddingSpacesPort for Spaces {
        async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
            Ok(self
                .states
                .lock()
                .iter()
                .find(|(_, state)| *state == EmbeddingSpaceState::Active)
                .map(|(id, _)| id.clone()))
        }

        async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
            Ok(self.state(space_id))
        }

        async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
            let dropped: Vec<String> = self
                .states
                .lock()
                .iter()
                .filter(|(_, state)| *state == EmbeddingSpaceState::Active)
                .map(|(id, _)| id.clone())
                .collect();
            for space in &dropped {
                self.set(space, EmbeddingSpaceState::Retired);
            }
            self.set(space_id, EmbeddingSpaceState::Active);
            self.flips.lock().push(space_id.to_string());
            Ok(dropped)
        }
    }

    #[derive(Default)]
    struct Vectors {
        embedded: Mutex<HashMap<String, HashSet<String>>>,
    }

    #[async_trait]
    impl SpaceVectorsPort for Vectors {
        async fn assets_with_vectors(
            &self,
            space_id: &str,
            asset_ids: &[String],
        ) -> Result<HashSet<String>, DomainError> {
            let embedded = self.embedded.lock();
            let known = embedded.get(space_id).cloned().unwrap_or_default();
            Ok(asset_ids.iter().filter(|id| known.contains(*id)).cloned().collect())
        }
    }

    struct Jobs {
        clock: Arc<Clock>,
        jobs: Mutex<Vec<Job>>,
    }

    impl Jobs {
        fn of_type(&self, job_type: JobType) -> Vec<Job> {
            self.jobs
                .lock()
                .iter()
                .filter(|job| job.type_ == job_type)
                .cloned()
                .collect()
        }

        fn finish_embeddings(&self, asset_ids: &[&str]) {
            let now = self.clock.now();
            for job in self.jobs.lock().iter_mut() {
                if job.type_ == JobType::Embedding && job.asset_id.as_deref().is_some_and(|id| asset_ids.contains(&id))
                {
                    *job = job.complete(now);
                }
            }
        }
    }

    #[async_trait]
    impl JobQueuePort for Jobs {
        async fn enqueue(
            &self,
            r#type: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            let now = self.clock.now();
            let mut jobs = self.jobs.lock();
            let job = Job {
                id: format!("job_{}", jobs.len() + 1),
                type_: r#type,
                status: JobStatus::Queued,
                priority,
                payload,
                attempts: 0,
                max_attempts: options.max_attempts,
                created_at: now,
                updated_at: now,
                asset_id: options.asset_id,
                locked_by: None,
                locked_at: None,
                run_after: None,
                error: None,
                abandoned: 0,
            };
            jobs.push(job.clone());
            Ok(job)
        }

        async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
            Ok(self.jobs.lock().iter().find(|job| job.id == job_id).cloned())
        }

        async fn save(&self, job: &Job) -> Result<(), DomainError> {
            for existing in self.jobs.lock().iter_mut() {
                if existing.id == job.id {
                    *existing = job.clone();
                }
            }
            Ok(())
        }

        async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
            Ok((self.jobs.lock().clone(), None))
        }

        async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
            Ok(Vec::new())
        }
    }

    #[async_trait]
    impl ActiveJobsPort for Jobs {
        async fn has_active(
            &self,
            asset_id: &str,
            types: &HashSet<JobType>,
            exclude_job_id: Option<&str>,
        ) -> Result<bool, DomainError> {
            Ok(self.jobs.lock().iter().any(|job| {
                job.asset_id.as_deref() == Some(asset_id)
                    && types.contains(&job.type_)
                    && Some(job.id.as_str()) != exclude_job_id
                    && matches!(job.status, JobStatus::Queued | JobStatus::Running | JobStatus::Retrying)
            }))
        }
    }

    struct Catalog(Vec<ModelSpec>);

    impl ModelCatalogPort for Catalog {
        fn default(&self) -> ModelSpec {
            self.0[0].clone()
        }

        fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec> {
            self.0
                .iter()
                .find(|spec| spec.model_id == model_id && spec.revision == revision.unwrap_or(""))
                .cloned()
        }

        fn all(&self) -> Vec<ModelSpec> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct Store {
        removed: Mutex<Vec<String>>,
    }

    impl ModelStorePort for Store {
        fn installed(&self) -> Result<Vec<InstalledModel>, DomainError> {
            Ok(Vec::new())
        }

        fn path_for(&self, _spec: &ModelSpec, _file: &ModelFile) -> PathBuf {
            PathBuf::new()
        }

        fn part_path_for(&self, _spec: &ModelSpec, _file: &ModelFile) -> PathBuf {
            PathBuf::new()
        }

        fn free_bytes(&self) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn remove(&self, spec: &ModelSpec) -> Result<i64, DomainError> {
            self.removed.lock().push(spec.model_id.clone());
            Ok(123)
        }

        fn verify(&self, _spec: &ModelSpec) -> Result<bool, DomainError> {
            Ok(true)
        }
    }

    #[derive(Default)]
    struct Observer {
        progress_calls: Mutex<Vec<(String, i64, i64)>>,
        activations: Mutex<Vec<(String, Vec<String>)>>,
    }

    #[async_trait]
    impl ReembedObserverPort for Observer {
        async fn progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError> {
            self.progress_calls.lock().push((space_id.to_string(), done, total));
            Ok(())
        }

        async fn activated(&self, space_id: &str, dropped_space_ids: &[String]) -> Result<(), DomainError> {
            self.activations
                .lock()
                .push((space_id.to_string(), dropped_space_ids.to_vec()));
            Ok(())
        }
    }

    fn spec(model_id: &str, revision: &str) -> ModelSpec {
        ModelSpec {
            model_id: model_id.to_string(),
            revision: revision.to_string(),
            display_name: model_id.to_string(),
            license_spdx: "Apache-2.0".to_string(),
            source_url: "https://bento.example/model".to_string(),
            files: vec![ModelFile {
                name: format!("{model_id}.gguf"),
                role: ModelFileRole::Weights,
                urls: vec!["https://bento.example/model.gguf".to_string()],
                size_bytes: 10,
                sha256: "c".repeat(64),
            }],
            native_dims: 512,
            matryoshka_dims: vec![512, 256],
            default_dims: 512,
            pooling: Pooling::Mean,
            context_tokens: 2048,
            ubatch_tokens: 2048,
            query_template: "q: {q}".to_string(),
            document_template: "d: {text}".to_string(),
            modalities: [Modality::Text].into_iter().collect(),
            chunk_tokens: 512,
            min_similarity: Vec::new(),
            similarity_margin: None,
        }
    }

    struct World {
        assets: Arc<Assets>,
        spaces: Arc<Spaces>,
        vectors: Arc<Vectors>,
        jobs: Arc<Jobs>,
        clock: Arc<Clock>,
        store: Arc<Store>,
        observer: Arc<Observer>,
        service: ReembedService,
    }

    impl World {
        async fn finish(&self, asset_id: &str, embedded: bool) {
            if embedded {
                self.vectors
                    .embedded
                    .lock()
                    .entry(new_space())
                    .or_default()
                    .insert(asset_id.to_string());
            }
            self.jobs.finish_embeddings(&[asset_id]);
            self.service.embedding_finished(asset_id).await.unwrap();
        }
    }

    fn world(states: Vec<(String, EmbeddingSpaceState)>, items: Vec<Asset>, page_size: i64) -> World {
        world_with(states, items, page_size, true)
    }

    fn world_with(
        states: Vec<(String, EmbeddingSpaceState)>,
        items: Vec<Asset>,
        page_size: i64,
        embeds_documents: bool,
    ) -> World {
        let clock = Arc::new(Clock(Mutex::new(now())));
        let assets = Arc::new(Assets {
            items,
            calls: Mutex::new(Vec::new()),
        });
        let spaces = Arc::new(Spaces {
            states: Mutex::new(states),
            flips: Mutex::new(Vec::new()),
        });
        let vectors = Arc::new(Vectors::default());
        let jobs = Arc::new(Jobs {
            clock: clock.clone(),
            jobs: Mutex::new(Vec::new()),
        });
        let store = Arc::new(Store::default());
        let observer = Arc::new(Observer::default());
        let catalog = Arc::new(Catalog(vec![
            spec("old-model", &"a".repeat(40)),
            spec("new-model", &"b".repeat(40)),
        ]));
        let service = ReembedService::new(
            assets.clone(),
            spaces.clone(),
            vectors.clone(),
            jobs.clone(),
            jobs.clone(),
            clock.clone(),
            ReembedServiceOptions {
                catalog: Some(catalog),
                store: Some(store.clone()),
                observer: Some(observer.clone()),
                page_size,
                poll_seconds: 60,
                embeds_documents,
                ..ReembedServiceOptions::default()
            },
        );
        World {
            assets,
            spaces,
            vectors,
            jobs,
            clock,
            store,
            observer,
            service,
        }
    }

    fn building() -> Vec<(String, EmbeddingSpaceState)> {
        vec![
            (old(), EmbeddingSpaceState::Active),
            (new_space(), EmbeddingSpaceState::Building),
        ]
    }

    #[tokio::test]
    async fn reembed_pages_through_own_assets_and_never_queues_telegram_or_peer_files() {
        let world = world(building(), library(), 3);

        let progress = world.service.run(&new_space(), true, true).await.unwrap();

        let embedding_jobs = world.jobs.of_type(JobType::Embedding);
        let mut ids: Vec<String> = embedding_jobs.iter().filter_map(|job| job.asset_id.clone()).collect();
        ids.sort();
        assert_eq!(ids, ["asset_1", "asset_2", "asset_3", "asset_4", "asset_5"]);
        for job in &embedding_jobs {
            assert_eq!(
                Value::Object(job.payload.clone()),
                json!({"asset_id": job.asset_id, "space_id": new_space()})
            );
        }
        assert_eq!((progress.total, progress.done, progress.queued), (5, 0, 5));
        let calls = world.assets.calls.lock().clone();
        let afters: Vec<Option<String>> = calls.iter().map(|call| call.0.clone()).collect();
        assert_eq!(
            afters,
            vec![None, Some("asset_3".to_string()), Some("asset_import".to_string())]
        );
        assert!(calls.iter().all(|(_, limit)| *limit == 3));
    }

    #[tokio::test]
    async fn a_phone_queues_nothing_and_switches_to_the_new_space_at_once() {
        let world = world_with(building(), library(), 3, false);

        let progress = world.service.run(&new_space(), true, true).await.unwrap();

        assert!(world.jobs.of_type(JobType::Embedding).is_empty());
        assert_eq!((progress.total, progress.done, progress.queued), (5, 5, 0));
        assert!(progress.active);
        assert_eq!(progress.dropped_space_ids, vec![old()]);
    }

    #[tokio::test]
    async fn reembed_skips_assets_already_in_the_space_and_assets_with_a_pending_job() {
        let world = world(building(), library(), 2);
        world
            .vectors
            .embedded
            .lock()
            .insert(new_space(), HashSet::from(["asset_1".to_string()]));
        world
            .jobs
            .enqueue(
                JobType::Embedding,
                4,
                details! {"asset_id" => "asset_2"},
                EnqueueOptions {
                    asset_id: Some("asset_2".to_string()),
                    ..EnqueueOptions::default()
                },
            )
            .await
            .unwrap();

        let progress = world.service.run(&new_space(), true, true).await.unwrap();

        assert_eq!(progress.queued, 3);
        assert_eq!((progress.done, progress.total), (1, 5));
        let for_asset_2 = world
            .jobs
            .of_type(JobType::Embedding)
            .into_iter()
            .filter(|job| job.asset_id.as_deref() == Some("asset_2"))
            .count();
        assert_eq!(for_asset_2, 1);
    }

    #[tokio::test]
    async fn search_keeps_the_old_space_until_the_new_one_reaches_100_percent() {
        let world = world(building(), library(), 2);

        let first = world.service.run(&new_space(), true, true).await.unwrap();
        assert!(!first.active && first.scheduled_check);
        assert!(world.spaces.flips.lock().is_empty());
        let checks = world.jobs.of_type(JobType::Reembed);
        assert_eq!(checks.len(), 1);
        assert_eq!(
            Value::Object(checks[0].payload.clone()),
            json!({"space_id": new_space(), "phase": PHASE_WAIT})
        );
        assert_eq!(checks[0].priority, REEMBED_PRIORITY);
        assert_eq!(checks[0].run_after, Some(now() + Duration::seconds(60)));

        world.vectors.embedded.lock().insert(
            new_space(),
            ["asset_1", "asset_2", "asset_3"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        );
        world.jobs.finish_embeddings(&["asset_1", "asset_2", "asset_3"]);
        let second = world.service.handle(&checks[0]).await.unwrap();
        assert_eq!((second.done, second.total), (3, 5));
        assert_eq!(world.spaces.state(&old()), Some(EmbeddingSpaceState::Active));
        assert!(world.store.removed.lock().is_empty());

        world
            .vectors
            .embedded
            .lock()
            .get_mut(&new_space())
            .unwrap()
            .insert("asset_4".to_string());
        world.jobs.finish_embeddings(&["asset_4", "asset_5"]);
        let last_check = world.jobs.of_type(JobType::Reembed).last().cloned().unwrap();
        let third = world.service.handle(&last_check).await.unwrap();

        assert!(third.active && third.complete() && !third.scheduled_check);
        assert_eq!(third.dropped_space_ids, vec![old()]);
        assert_eq!(world.spaces.state(&old()), Some(EmbeddingSpaceState::Retired));
        assert_eq!(world.spaces.state(&new_space()), Some(EmbeddingSpaceState::Active));
        assert_eq!(*world.spaces.flips.lock(), vec![new_space()]);
        assert_eq!(*world.store.removed.lock(), vec!["old-model".to_string()]);
        assert_eq!(*world.observer.activations.lock(), vec![(new_space(), vec![old()])]);
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 5, 5))
        );
        assert_eq!(world.jobs.of_type(JobType::Embedding).len(), 5);
    }

    #[tokio::test]
    async fn use_now_flips_before_100_percent_and_embedding_continues() {
        let world = world(building(), library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();

        let dropped = world.service.use_now(&new_space()).await.unwrap();

        assert_eq!(dropped, vec![old()]);
        assert_eq!(world.spaces.state(&new_space()), Some(EmbeddingSpaceState::Active));
        let check = world.jobs.of_type(JobType::Reembed).last().cloned().unwrap();
        let later = world.service.handle(&check).await.unwrap();
        assert!(later.active && later.dropped_space_ids.is_empty());
        assert_eq!(*world.spaces.flips.lock(), vec![new_space()]);
        assert!(world.service.use_now(&new_space()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_first_space_serves_search_at_once() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);

        let progress = world.service.run(&new_space(), true, true).await.unwrap();

        assert!(progress.active && progress.queued == 5);
        assert_eq!(*world.spaces.flips.lock(), vec![new_space()]);
        assert!(world.store.removed.lock().is_empty());
    }

    #[tokio::test]
    async fn a_dims_change_keeps_the_model_files() {
        let world = world(
            vec![
                (old(), EmbeddingSpaceState::Active),
                (new_smaller(), EmbeddingSpaceState::Building),
            ],
            vec![asset("asset_1", Some(AssetOrigin::Device))],
            2,
        );
        world
            .vectors
            .embedded
            .lock()
            .insert(new_smaller(), HashSet::from(["asset_1".to_string()]));

        let progress = world.service.run(&new_smaller(), true, true).await.unwrap();

        assert!(progress.active);
        assert_eq!(progress.dropped_space_ids, vec![old()]);
        assert!(world.store.removed.lock().is_empty());
    }

    #[tokio::test]
    async fn a_job_for_a_retired_or_unknown_space_does_nothing() {
        let world = world(
            vec![
                (old(), EmbeddingSpaceState::Active),
                (new_space(), EmbeddingSpaceState::Retired),
            ],
            library(),
            2,
        );

        let progress = world.service.run(&new_space(), true, true).await.unwrap();
        let unknown = world
            .service
            .run(&space_id_for("other-model", &"c".repeat(40), 512), true, true)
            .await
            .unwrap();

        assert_eq!(progress.total, 0);
        assert!(!progress.active);
        assert_eq!(unknown.total, 0);
        assert!(world.jobs.jobs.lock().is_empty());
        assert_eq!(
            world.service.use_now(&new_space()).await.unwrap_err().code,
            INVALID_EMBEDDING_SPACE
        );
    }

    #[tokio::test]
    async fn start_queues_the_reembed_job_and_handle_requires_a_space() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], Vec::new(), 2);

        let job = world.service.start(&new_space()).await.unwrap();

        assert_eq!(job.type_, JobType::Reembed);
        assert_eq!(
            Value::Object(job.payload.clone()),
            json!({"space_id": new_space(), "phase": PHASE_QUEUE})
        );
        assert_eq!(job.priority, REEMBED_PRIORITY);
        assert_eq!(
            world.service.start("not a space").await.unwrap_err().code,
            INVALID_EMBEDDING_SPACE
        );
        let broken = Job {
            payload: Map::new(),
            ..job
        };
        assert!(world.service.handle(&broken).await.is_err());
    }

    #[tokio::test]
    async fn progress_advances_with_each_finished_embedding_job() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        assert_eq!(*world.observer.progress_calls.lock(), vec![(new_space(), 0, 5)]);

        for asset_id in ["asset_1", "asset_2", "asset_3", "asset_4"] {
            world.finish(asset_id, true).await;
        }

        let done: Vec<i64> = world.observer.progress_calls.lock().iter().map(|call| call.1).collect();
        assert_eq!(done, vec![0, 1, 2, 3, 4]);
    }

    #[tokio::test]
    async fn the_last_finished_job_completes_the_space_without_waiting_for_the_check() {
        let world = world(building(), library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        let check = world.jobs.of_type(JobType::Reembed)[0].clone();

        for asset_id in ["asset_1", "asset_2", "asset_3", "asset_4"] {
            world.finish(asset_id, true).await;
        }
        assert!(world.spaces.flips.lock().is_empty());
        world.finish("asset_5", false).await; // no text: its job ended without a vector, which counts as done

        assert_eq!(world.clock.now(), now());
        assert_eq!(*world.spaces.flips.lock(), vec![new_space()]);
        assert_eq!(world.spaces.state(&old()), Some(EmbeddingSpaceState::Retired));
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 5, 5))
        );
        assert_eq!(*world.observer.activations.lock(), vec![(new_space(), vec![old()])]);
        let checks = world.jobs.of_type(JobType::Reembed);
        assert_eq!(
            checks.iter().map(|job| job.id.clone()).collect::<Vec<_>>(),
            vec![check.id]
        );
        assert_eq!(checks[0].status, JobStatus::Succeeded);
    }

    #[tokio::test]
    async fn retries_and_duplicate_reports_never_over_count() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();

        world.finish("asset_1", true).await;
        world.service.embedding_finished("asset_1").await.unwrap();
        world.service.embedding_finished("asset_peer").await.unwrap();
        world.service.embedding_finished("asset_unknown").await.unwrap();

        assert_eq!(
            *world.observer.progress_calls.lock(),
            vec![(new_space(), 0, 5), (new_space(), 1, 5)]
        );
    }

    #[tokio::test]
    async fn a_rescan_resets_the_live_count_to_the_exact_numbers() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        world.finish("asset_1", true).await;
        world
            .vectors
            .embedded
            .lock()
            .get_mut(&new_space())
            .unwrap()
            .insert("asset_2".to_string());
        world.jobs.finish_embeddings(&["asset_2"]);

        let progress = world.service.run(&new_space(), false, true).await.unwrap();
        world.finish("asset_3", true).await;

        assert_eq!((progress.done, progress.total), (2, 5));
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 3, 5))
        );
    }

    #[tokio::test]
    async fn a_retired_space_stops_counting() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        world.spaces.set(&new_space(), EmbeddingSpaceState::Retired);
        world.service.run(&new_space(), false, true).await.unwrap();
        let calls = world.observer.progress_calls.lock().clone();

        world.finish("asset_1", true).await;

        assert_eq!(*world.observer.progress_calls.lock(), calls);
    }

    fn restarted(world: &World) -> ReembedService {
        ReembedService::new(
            world.assets.clone(),
            world.spaces.clone(),
            world.vectors.clone(),
            world.jobs.clone(),
            world.jobs.clone(),
            world.clock.clone(),
            ReembedServiceOptions {
                observer: Some(world.observer.clone()),
                page_size: 2,
                ..ReembedServiceOptions::default()
            },
        )
    }

    #[tokio::test]
    async fn progress_is_read_from_the_database_after_a_worker_restart() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        world.finish("asset_1", true).await;
        world.finish("asset_2", true).await;

        // A new process: nothing tracked in memory. A job that names no space cannot tell which one to count.
        let service = restarted(&world);
        let calls = world.observer.progress_calls.lock().len();
        world
            .vectors
            .embedded
            .lock()
            .get_mut(&new_space())
            .unwrap()
            .insert("asset_3".into());
        world.jobs.finish_embeddings(&["asset_3"]);
        service.embedding_finished("asset_3").await.unwrap();
        assert_eq!(world.observer.progress_calls.lock().len(), calls);

        // The space named by the job's payload is rescanned from the database: 3 of 5, not 0 or 1.
        service
            .embedding_job_finished("asset_3", Some(&new_space()))
            .await
            .unwrap();
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 3, 5))
        );
        // Then it counts live again, and the last one completes the space.
        world
            .vectors
            .embedded
            .lock()
            .get_mut(&new_space())
            .unwrap()
            .insert("asset_4".into());
        world.jobs.finish_embeddings(&["asset_4"]);
        service
            .embedding_job_finished("asset_4", Some(&new_space()))
            .await
            .unwrap();
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 4, 5))
        );
        world.jobs.finish_embeddings(&["asset_5"]);
        service
            .embedding_job_finished("asset_5", Some(&new_space()))
            .await
            .unwrap();
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 5, 5))
        );
        assert_eq!(world.spaces.state(&new_space()), Some(EmbeddingSpaceState::Active));

        // A settled space is not rescanned for every later job.
        let calls = world.observer.progress_calls.lock().len();
        service
            .embedding_job_finished("asset_5", Some(&new_space()))
            .await
            .unwrap();
        assert_eq!(world.observer.progress_calls.lock().len(), calls);
    }

    #[tokio::test]
    async fn live_progress_is_reread_from_the_database_periodically() {
        let world = world(vec![(new_space(), EmbeddingSpaceState::Building)], library(), 2);
        world.service.run(&new_space(), true, true).await.unwrap();
        // Another writer embedded asset_2 meanwhile (this process never heard of it).
        world
            .vectors
            .embedded
            .lock()
            .entry(new_space())
            .or_default()
            .insert("asset_2".into());
        world.jobs.finish_embeddings(&["asset_2"]);
        *world.clock.0.lock() = now() + Duration::seconds(PROGRESS_RESCAN_SECONDS);
        world.finish("asset_1", true).await;
        assert_eq!(
            world.observer.progress_calls.lock().last().cloned(),
            Some((new_space(), 2, 5))
        );
    }
}

#[cfg(test)]
#[path = "reembed_peer_tests.rs"]
mod peer_tests;
