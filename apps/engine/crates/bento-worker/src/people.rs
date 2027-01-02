//! People (`docs/design/people.md`): the `faces` job (one batch of photos, then the next while photos wait) and the
//! loop that installs the face addon on desktops, queues analysis and keeps the grouping current.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Map;
use tokio_util::sync::CancellationToken;

use bento_adapters::backup::repositories::SQLiteBackupJobs;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::runtime::addon_manager::{RuntimeAddonManager, RuntimeAddonManagerOptions};
use bento_application::people::{FACES_BATCH, PeopleService};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobPriority, JobType};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};

const LOGGER: &str = "bento.worker.people";
/// How often the loop looks for photos to analyze (a finished batch queues the next one at once).
pub const PEOPLE_LOOP_SECONDS: u64 = 5 * 60;
/// The first look, after the worker settled.
pub const PEOPLE_FIRST_LOOK_SECONDS: u64 = 60;
/// Wait before trying to install the face addon again after a failed download.
pub const ADDON_RETRY_SECONDS: u64 = 6 * 60 * 60;

pub struct PeopleJobHandler {
    pub people: Arc<PeopleService>,
    pub jobs: Arc<SQLiteJobQueue>,
}

impl PeopleJobHandler {
    pub fn new(people: Arc<PeopleService>, jobs: Arc<SQLiteJobQueue>) -> Self {
        Self { people, jobs }
    }

    pub async fn handle(&self) -> anyhow::Result<()> {
        let outcome = self.people.analyze_batch(FACES_BATCH).await?;
        if outcome.analyzed > 0 {
            tracing::info!(target: LOGGER, "Looked for faces in {} photos", outcome.analyzed);
        }
        if outcome.more {
            self.enqueue().await?;
        }
        Ok(())
    }

    pub async fn enqueue(&self) -> Result<(), DomainError> {
        self.jobs
            .enqueue(
                JobType::Faces,
                JobPriority::Embedding as i64,
                Map::new(),
                EnqueueOptions::default(),
            )
            .await
            .map(|_| ())
    }
}

/// Desktops only: the face addon is installed (People is on by default), photos that wait get a `faces` job, and
/// faces that arrived from other devices are grouped.
pub async fn run_people_loop(
    handler: Arc<PeopleJobHandler>,
    waiting: Arc<SQLiteBackupJobs>,
    data_dir: PathBuf,
    app_version: String,
    wake: Arc<dyn Fn() + Send + Sync>,
    stop: CancellationToken,
) {
    let installs_addon = !cfg!(any(target_os = "android", target_os = "ios"));
    let mut addon_tried_at: Option<std::time::Instant> = None;
    let mut delay = Duration::from_secs(PEOPLE_FIRST_LOOK_SECONDS);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
        delay = Duration::from_secs(PEOPLE_LOOP_SECONDS);
        let people = &handler.people;
        let status = match people.status().await {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(target: LOGGER, "Could not read the People status: {}", error.code);
                continue;
            }
        };
        if !status.enabled {
            continue;
        }
        let retry_due = addon_tried_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(ADDON_RETRY_SECONDS));
        if installs_addon && !status.analyzer_available && retry_due && status.counts.photos > 0 {
            addon_tried_at = Some(std::time::Instant::now());
            let manager = RuntimeAddonManager::new(
                &data_dir,
                RuntimeAddonManagerOptions {
                    app_version: Some(app_version.clone()),
                    ..Default::default()
                },
            );
            match manager.install("faces", None).await {
                Ok(_) => tracing::info!(target: LOGGER, "Installed the face addon"),
                Err(error) => tracing::warn!(target: LOGGER, "Could not install the face addon: {error}"),
            }
        }
        match people.has_pending().await {
            Ok(true) => match waiting.has_waiting(JobType::Faces, None).await {
                Ok(false) => match handler.enqueue().await {
                    Ok(()) => wake(),
                    Err(error) => tracing::warn!(target: LOGGER, "Could not queue face analysis: {}", error.code),
                },
                Ok(true) => {}
                Err(error) => tracing::warn!(target: LOGGER, "Could not read the job queue: {}", error.code),
            },
            Ok(false) => {}
            Err(error) => tracing::warn!(target: LOGGER, "Could not look for photos to analyze: {}", error.code),
        }
        if let Err(error) = people.regroup().await {
            tracing::warn!(target: LOGGER, "Could not group faces: {}", error.code);
        }
    }
}
