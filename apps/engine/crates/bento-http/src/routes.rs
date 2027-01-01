//! The `/api` router, every HTTP route module merged in a fixed order
//! (each `routes_*` module exposes `pub fn router() -> Router<AppState>` with paths relative to `/api`).

use axum::Router;

use crate::main_module::AppState;

pub use crate::routes_system::StorageMaintenanceDependencies;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crate::routes_search::router())
        .merge(crate::routes_settings::router())
        .merge(crate::routes_dev::router())
        .merge(crate::routes_account::router())
        .merge(crate::routes_vault::router())
        .merge(crate::routes_telegram::router())
        .merge(crate::routes_public_links::router())
        .merge(crate::routes_pairing::router())
        .merge(crate::routes_devices::router())
        .merge(crate::routes_content::router())
        .merge(crate::routes_backup::router())
        .merge(crate::routes_takeout::router())
        .merge(crate::routes_trash::router())
        .merge(crate::routes_activity::router())
        .merge(crate::routes_sync::router())
        .merge(crate::routes_spaces::router())
        .merge(crate::routes_drive_paths::router())
        .merge(crate::routes_android::router())
        .merge(crate::routes_events::router())
        .merge(crate::routes_smart_search::router())
        .merge(crate::routes_addons::router())
        .merge(crate::routes_system::router())
        .merge(crate::routes_drive::router())
        .merge(crate::routes_people::router())
        .merge(crate::routes_photos::router())
        .merge(crate::routes_jobs::router())
        .merge(crate::routes_assets::router())
        .merge(crate::routes_telemetry::router())
}
