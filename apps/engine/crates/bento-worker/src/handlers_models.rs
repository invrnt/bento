//! Port of `bento/interfaces/worker/handlers_models.py`: the worker handler for `model_download` jobs (smart search
//! model files).
//!
//! The handler is thin: `SmartSearchActivationService::run_download_job` owns the flow. A network outage that
//! outlasts the in-job waits fails with `ModelDownloadRetryLater`, so the queue retries the job with backoff and the
//! status keeps `waiting_network`; on the job's last attempt the status becomes `error(download)` instead.
//! `WorkBudgetExceeded` (bounded runs) propagates, so the dispatcher requeues the job without spending an attempt.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::db::Database;
use bento_adapters::models::http_downloader::{HttpModelDownloader, HttpModelDownloaderOptions};
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_application::smart_search::activation::{
    DownloadJobResult, NoopSmartSearchHooks, SmartSearchActivationService, SmartSearchHooksPort,
    SmartSearchProviderSwitchPort,
};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobType};
use bento_domain::smart_search::ModelSpec;
use bento_infrastructure::models::{
    download_user_agent, license_text, model_notice_text, model_store, packaged_model_catalog,
};
use bento_ports::jobs::JobQueuePort;
use bento_ports::repositories::ClockPort;

const LOGGER: &str = "bento.worker.models";

pub const MODEL_JOB_TYPES: &[JobType] = &[JobType::ModelDownload];

pub struct ModelDownloadJobHandler {
    pub activation: Arc<SmartSearchActivationService>,
}

impl ModelDownloadJobHandler {
    pub fn new(activation: Arc<SmartSearchActivationService>) -> Self {
        Self { activation }
    }

    pub fn handles(&self, job_type: JobType) -> bool {
        MODEL_JOB_TYPES.contains(&job_type)
    }

    pub async fn handle(&self, job: &Job) -> anyhow::Result<DownloadJobResult> {
        if job.type_ != JobType::ModelDownload {
            anyhow::bail!("No model handler for {}", job.type_.as_str());
        }
        let final_attempt = job.attempts + 1 >= job.max_attempts;
        let result = self.activation.run_download_job(&job.payload, final_attempt).await?;
        tracing::info!(target: LOGGER, "Model download job {} finished: {}", job.id, result.as_str());
        Ok(result)
    }
}

/// The worker never changes `embeddings_provider`; only the API's activation flow does.
#[derive(Debug, Default, Clone, Copy)]
pub struct _WorkerProviderSwitch;

#[async_trait]
impl SmartSearchProviderSwitchPort for _WorkerProviderSwitch {
    async fn locked(&self) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn enable(&self) -> Result<(), DomainError> {
        Ok(())
    }

    async fn disable(&self) -> Result<(), DomainError> {
        Ok(())
    }
}

/// Arguments of [`build_model_download_handler`] (all keyword-only in Python).
pub struct ModelDownloadHandlerOptions<'a> {
    pub data_dir: &'a Path,
    pub session_factory: Database,
    pub clock: Arc<dyn ClockPort>,
    pub jobs: Arc<dyn JobQueuePort>,
    pub app_version: &'a str,
    /// `hooks.starting` is where the runtime owner starts llama-server for the verified space.
    pub hooks: Option<Arc<dyn SmartSearchHooksPort>>,
}

/// Composition for `main_module::_create_dispatcher` (`model_download = build_model_download_handler(...)`).
///
/// Fails only when the packaged manifest is unreadable or the HTTP client cannot be built (Python raised at import or
/// construction time).
pub fn build_model_download_handler(
    options: ModelDownloadHandlerOptions<'_>,
) -> Result<ModelDownloadJobHandler, DomainError> {
    let store = Arc::new(model_store(options.data_dir));
    let license_store = store.clone();
    let write_license = Arc::new(move |spec: &ModelSpec| -> Result<(), DomainError> {
        let license = license_text(&spec.license_spdx)
            .map_err(|error| DomainError::new("license_not_found", error.to_string(), Default::default()))?;
        license_store.write_license(spec, &license, model_notice_text(&spec.model_id).as_deref())
    });
    let hooks: Arc<dyn SmartSearchHooksPort> = options.hooks.unwrap_or_else(|| Arc::new(NoopSmartSearchHooks));
    let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
        user_agent: download_user_agent(options.app_version),
        ..Default::default()
    })?;
    let mut activation = SmartSearchActivationService::new(
        Arc::new(packaged_model_catalog()?),
        store,
        Arc::new(SQLiteSmartSearchStatusRepository::new(
            options.session_factory,
            options.clock,
        )),
        options.jobs,
        Arc::new(_WorkerProviderSwitch),
    );
    activation.hooks = hooks;
    activation.downloader = Some(Arc::new(downloader));
    activation.write_license = Some(write_license);
    Ok(ModelDownloadJobHandler::new(Arc::new(activation)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_worker_never_switches_the_provider() {
        let switch = _WorkerProviderSwitch;
        assert!(!switch.locked().await.expect("locked"));
        switch.enable().await.expect("enable");
        switch.disable().await.expect("disable");
    }

    #[test]
    fn only_model_downloads_are_handled() {
        assert_eq!(MODEL_JOB_TYPES, &[JobType::ModelDownload]);
        assert!(!MODEL_JOB_TYPES.contains(&JobType::Reembed));
    }
}
