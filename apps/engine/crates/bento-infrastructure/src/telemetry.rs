//! Wires usage statistics: one [`TelemetryService`] per data directory, shared by the API and the worker.

use std::collections::HashMap;
use std::sync::Arc;

use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::telemetry::{HttpTelemetryTransport, JsonTelemetryState, SQLiteTelemetrySnapshot};
use bento_application::telemetry::{TelemetryDeps, TelemetryService};
use bento_domain::errors::DomainError;
use bento_domain::telemetry::{TelemetryContext, TelemetryEnvironment, arch_name, os_major, platform_name};
use once_cell::sync::Lazy;
use parking_lot::Mutex;

use crate::settings::Settings;

static SERVICES: Lazy<Mutex<HashMap<String, Arc<TelemetryService>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// The device facts every batch carries.
pub fn telemetry_context(settings: &Settings) -> TelemetryContext {
    let phone = bento_domain::settings_registry::is_phone(&settings.platform);
    let runtime = if phone {
        settings.platform.as_str()
    } else if settings.runtime_mode == "desktop" {
        "desktop"
    } else {
        "headless"
    };
    TelemetryContext {
        app_version: settings.app_version.clone(),
        platform: platform_name(std::env::consts::OS, phone.then_some(settings.platform.as_str())).to_string(),
        runtime: runtime.to_string(),
        os_major: os_major(&sysinfo::System::os_version().unwrap_or_default()),
        arch: arch_name(std::env::consts::ARCH).to_string(),
    }
}

/// Only optimized builds against the real Telegram backend send: `cargo run`, tests and the fake cloud never do.
pub fn release_build(settings: &Settings) -> bool {
    !cfg!(debug_assertions) && settings.storage_backend == "telegram"
}

/// The process's statistics service for `settings.data_dir`, created on first use.
pub fn get_telemetry(settings: &Settings, database: &Database) -> Result<Arc<TelemetryService>, DomainError> {
    let mut services = SERVICES.lock();
    if let Some(service) = services.get(&settings.data_dir) {
        return Ok(service.clone());
    }
    let service = Arc::new(TelemetryService::new(TelemetryDeps {
        state: Arc::new(JsonTelemetryState::new(&settings.data_dir)),
        transport: Arc::new(HttpTelemetryTransport::new(
            std::env::var("BENTO_TELEMETRY_ENDPOINT").ok(),
        )?),
        snapshot: Arc::new(SQLiteTelemetrySnapshot::new(
            database.clone(),
            settings.ocr_provider != "disabled",
            settings.embeddings_provider != "disabled",
        )),
        clock: Arc::new(SystemClock),
        context: telemetry_context(settings),
        environment: TelemetryEnvironment::from_lookup(|name| std::env::var(name).ok()),
        release_build: release_build(settings),
        region: None,
    }));
    services.insert(settings.data_dir.clone(), service.clone());
    Ok(service)
}
