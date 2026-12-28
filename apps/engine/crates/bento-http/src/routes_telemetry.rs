//! Usage statistics: the Settings controls (`/api/telemetry`) and the layer that counts feature use.
//!
//! The layer only looks at which route answered successfully; it never reads bodies, names or paths with values.

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use bento_application::telemetry::{TelemetryView, source_name};
use bento_domain::telemetry::{Feature, SpaceLimit, TelemetryBatch, TelemetryLevel};

use crate::main_module::AppState;
use crate::routes_common::{
    _domain_error_response, ValidJson, Validate, ValidationIssue, body_loc, isoformat, ok_json,
};

/// Put on an error response by a route whose action a shared-space limit stopped.
#[derive(Debug, Clone, Copy)]
pub struct SpaceLimitSignal(pub SpaceLimit);

#[derive(Debug, Clone, Deserialize)]
pub struct TelemetryLevelRequest {
    pub level: String,
}

impl Validate for TelemetryLevelRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if !matches!(self.level.as_str(), "off" | "minimal") {
            issues.push(
                ValidationIssue::new(
                    "literal_error",
                    body_loc("level"),
                    "Input should be 'off' or 'minimal'",
                    serde_json::json!(self.level),
                )
                .with_ctx(serde_json::json!({"expected": "'off' or 'minimal'"})),
            );
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SentBatchResponse {
    pub sent_at: String,
    pub batch: TelemetryBatch,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryResponse {
    /// `off` or `minimal`.
    pub level: String,
    /// `default`, `saved`, `do_not_track`, `environment` or `automation`.
    pub source: String,
    /// The level comes from the environment and Settings cannot change it.
    pub locked: bool,
    /// The current pseudonym's hash (what deletion requests by email quote).
    pub install: Option<String>,
    pub sent: Vec<SentBatchResponse>,
    pub pending: Vec<TelemetryBatch>,
}

fn response(view: TelemetryView) -> TelemetryResponse {
    TelemetryResponse {
        level: view.status.level.as_str().to_string(),
        source: source_name(view.status.source).to_string(),
        locked: view.status.source.locked(),
        install: view.install,
        sent: view
            .sent
            .into_iter()
            .map(|sent| SentBatchResponse {
                sent_at: isoformat(&sent.sent_at),
                batch: sent.batch,
            })
            .collect(),
        pending: view.pending,
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/telemetry", get(get_telemetry).put(set_telemetry))
        .route("/telemetry/reset", post(reset_telemetry))
        .route("/telemetry/forget", post(forget_telemetry))
}

pub async fn get_telemetry(State(state): State<AppState>) -> Response {
    ok_json(&response(state.services.telemetry.view()))
}

pub async fn set_telemetry(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<TelemetryLevelRequest>,
) -> Response {
    let level = TelemetryLevel::parse(&body.level).unwrap_or(TelemetryLevel::Off);
    match state.services.telemetry.set_level(level) {
        Ok(_) => ok_json(&response(state.services.telemetry.view())),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn reset_telemetry(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match state.services.telemetry.reset() {
        Ok(()) => ok_json(&response(state.services.telemetry.view())),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn forget_telemetry(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match state.services.telemetry.forget().await {
        Ok(()) => ok_json(&response(state.services.telemetry.view())),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

/// The feature a successful request on this route counts as, if any.
pub fn feature_for(method: &Method, route: &str) -> Option<Feature> {
    let feature = match (method.as_str(), route) {
        ("POST", "/api/assets/upload" | "/api/assets/upload-local") => Feature::FilesUploaded,
        ("GET", "/api/assets/{asset_id}/download") => Feature::FilesDownloaded,
        ("GET", "/api/assets/{asset_id}" | "/api/photos/{asset_id}") => Feature::FilesOpened,
        ("POST", "/api/drive/folders") => Feature::FoldersCreated,
        ("GET", "/api/search") => Feature::SearchQueries,
        ("POST", "/api/photos/albums") => Feature::AlbumsCreated,
        ("POST", "/api/photos/{asset_id}/favorite") => Feature::FavoritesChanged,
        ("POST", "/api/photos/{asset_id}/rotate" | "/api/photos/{asset_id}/edited-copy")
        | ("PATCH", "/api/photos/{asset_id}/date") => Feature::PhotoEdits,
        ("DELETE", "/api/assets/{asset_id}") => Feature::ItemsTrashed,
        ("POST", "/api/trash/restore") => Feature::ItemsRestored,
        ("POST", "/api/assets/{asset_id}/share/telegram") => Feature::TelegramShares,
        ("POST", "/api/telegram/import") => Feature::InboxImports,
        ("POST", "/api/imports/takeout") => Feature::TakeoutImports,
        ("POST", "/api/backup/import-once") => Feature::FolderImports,
        ("POST", "/api/backup/sources") => Feature::BackupSourcesAdded,
        ("POST", "/api/pairing/host" | "/api/pairing/join" | "/api/pairing/add-device" | "/api/pairing/request") => {
            Feature::DevicePairings
        }
        ("POST", "/api/spaces") => Feature::SpacesCreated,
        ("POST", "/api/spaces/{space_id}/invites") => Feature::SpaceInvitesCreated,
        ("POST", "/api/spaces/joins") => Feature::SpaceJoins,
        ("POST", "/api/spaces/transfer") => Feature::SpaceItemsMoved,
        _ => return None,
    };
    Some(feature)
}

/// Counts feature use and marks the day as used by a person. Background polling (`GET` of status routes) does not
/// mark the day; any counted feature or any write does.
pub async fn telemetry_layer(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_string());
    let response = next.run(request).await;
    let telemetry = &state.services.telemetry;
    if let Some(SpaceLimitSignal(limit)) = response.extensions().get::<SpaceLimitSignal>() {
        telemetry.record_limit(*limit);
    }
    if response.status().is_success() {
        let feature = route.as_deref().and_then(|route| feature_for(&method, route));
        if let Some(feature) = feature {
            telemetry.record(feature);
        }
        if feature.is_some() || method != Method::GET {
            telemetry.mark_foreground();
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_routes_count() {
        assert_eq!(feature_for(&Method::GET, "/api/search"), Some(Feature::SearchQueries));
        assert_eq!(
            feature_for(&Method::POST, "/api/spaces/{space_id}/invites"),
            Some(Feature::SpaceInvitesCreated)
        );
        assert_eq!(feature_for(&Method::GET, "/api/spaces/{space_id}/invites"), None);
        assert_eq!(feature_for(&Method::GET, "/api/telemetry"), None);
    }

    #[test]
    fn every_feature_has_a_route() {
        let routes = [
            ("POST", "/api/assets/upload"),
            ("GET", "/api/assets/{asset_id}/download"),
            ("GET", "/api/assets/{asset_id}"),
            ("POST", "/api/drive/folders"),
            ("GET", "/api/search"),
            ("POST", "/api/photos/albums"),
            ("POST", "/api/photos/{asset_id}/favorite"),
            ("POST", "/api/photos/{asset_id}/rotate"),
            ("DELETE", "/api/assets/{asset_id}"),
            ("POST", "/api/trash/restore"),
            ("POST", "/api/assets/{asset_id}/share/telegram"),
            ("POST", "/api/telegram/import"),
            ("POST", "/api/imports/takeout"),
            ("POST", "/api/backup/import-once"),
            ("POST", "/api/backup/sources"),
            ("POST", "/api/pairing/host"),
            ("POST", "/api/spaces"),
            ("POST", "/api/spaces/{space_id}/invites"),
            ("POST", "/api/spaces/joins"),
            ("POST", "/api/spaces/transfer"),
        ];
        let mut covered: Vec<Feature> = routes
            .iter()
            .filter_map(|(method, route)| feature_for(&Method::from_bytes(method.as_bytes()).unwrap(), route))
            .collect();
        covered.sort();
        covered.dedup();
        assert_eq!(covered.len(), Feature::ALL.len());
    }
}
