//! List, restore, purge and empty the trash.

use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use bento_application::trash::{PurgeResult, TrashEntry};
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpacePerson;

use crate::main_module::AppState;
use crate::routes_common::{
    QueryParams, ValidJson, Validate, ValidationIssue, check_list_len, isoformat, ok_json, request_validation_response,
};
use crate::routes_content::{error_response, pipeline};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrashIdsRequest {
    #[serde(default)]
    pub ids: Vec<String>,
}

impl Validate for TrashIdsRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(issues, "ids", self.ids.len(), None, Some(500), || {
            serde_json::json!(self.ids)
        });
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrashItemResponse {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub name: String,
    pub size_bytes: i64,
    pub deleted_at: String,
    pub purge_at: String,
    pub thumbnail_url: Option<String>,
    pub space_id: String,
    /// Who added it and who trashed it; only in shared spaces, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_by: Option<SpacePerson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_by: Option<SpacePerson>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrashListResponse {
    pub items: Vec<TrashItemResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrashRestoreResponse {
    pub restored: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrashPurgeResponse {
    pub purged: i64,
    pub deferred: Vec<String>,
    /// Items of shared spaces only their owner or whoever added them may delete for good.
    pub kept: i64,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/trash", get(list_trash))
        .route("/trash/restore", post(restore_trash))
        .route("/trash/purge", post(purge_trash))
        .route("/trash/empty", post(empty_trash))
}

pub async fn list_trash(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let limit = match query.integer("limit") {
        Ok(limit) => limit.unwrap_or(50),
        Err(issue) => return request_validation_response(&[issue]),
    };
    let cursor = query.string("cursor");
    let space = query.string("space");
    let result = async {
        let scope = state.services.space_access.scope(space.as_deref(), false).await?;
        pipeline(&state)?
            .trash
            .list(cursor.as_deref(), limit.clamp(1, 200), &scope)
            .await
    }
    .await;
    match result {
        Ok((entries, next_cursor)) => ok_json(&TrashListResponse {
            items: entries.iter().map(_entry).collect(),
            next_cursor,
        }),
        Err(error) => error_response(&headers, &error),
    }
}

pub async fn restore_trash(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<TrashIdsRequest>,
) -> Response {
    match async { pipeline(&state)?.trash.restore(&body.ids).await }.await {
        Ok(restored) => ok_json(&TrashRestoreResponse { restored }),
        Err(error) => error_response(&headers, &error),
    }
}

pub async fn purge_trash(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<TrashIdsRequest>,
) -> Response {
    _purge_reply(
        &headers,
        async { pipeline(&state)?.trash.purge_requested(&body.ids).await }.await,
    )
}

/// Empties the trash of `space` (default: the personal one).
pub async fn empty_trash(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let space = query.string("space");
    let result = async {
        let scope = state.services.space_access.scope(space.as_deref(), false).await?;
        pipeline(&state)?.trash.empty(&scope).await
    }
    .await;
    _purge_reply(&headers, result)
}

fn _purge_reply(headers: &HeaderMap, result: Result<PurgeResult, DomainError>) -> Response {
    match result {
        Ok(result) => ok_json(&TrashPurgeResponse {
            purged: result.purged,
            deferred: result.deferred,
            kept: result.kept,
        }),
        Err(error) => error_response(headers, &error),
    }
}

pub fn _entry(entry: &TrashEntry) -> TrashItemResponse {
    let item = &entry.item;
    TrashItemResponse {
        id: item.id.clone(),
        type_: item.type_.as_str().to_string(),
        name: item.name.clone(),
        size_bytes: item.size_bytes,
        deleted_at: isoformat(&item.deleted_at),
        purge_at: isoformat(&item.purge_at),
        thumbnail_url: entry
            .has_thumbnail
            .then(|| format!("/api/assets/{}/thumbnail", item.id)),
        space_id: item.space_id.clone(),
        added_by: item.added_by.clone(),
        deleted_by: item.deleted_by.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::trash::{TrashItem, TrashItemType};
    use chrono::{TimeZone, Utc};
    use serde_json::json;

    fn item(id: &str, type_: TrashItemType) -> TrashItem {
        TrashItem {
            id: id.into(),
            type_,
            name: "Viejos".into(),
            size_bytes: 0,
            deleted_at: Utc.with_ymd_and_hms(2026, 4, 1, 10, 0, 0).unwrap(),
            purge_at: Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap(),
            space_id: "personal".into(),
            added_by: None,
            deleted_by: None,
        }
    }

    #[test]
    fn folder_entries_have_no_thumbnail() {
        let entry = TrashEntry {
            item: item("folder_1", TrashItemType::Folder),
            has_thumbnail: false,
        };
        assert_eq!(
            serde_json::to_value(_entry(&entry)).unwrap(),
            json!({
                "id": "folder_1",
                "type": "folder",
                "name": "Viejos",
                "size_bytes": 0,
                "deleted_at": "2026-04-01T10:00:00+00:00",
                "purge_at": "2026-05-01T10:00:00+00:00",
                "thumbnail_url": null,
                "space_id": "personal",
            })
        );
    }

    #[test]
    fn asset_entries_with_a_thumbnail_link_to_it() {
        let entry = TrashEntry {
            item: item("asset_1", TrashItemType::Asset),
            has_thumbnail: true,
        };
        assert_eq!(
            _entry(&entry).thumbnail_url.as_deref(),
            Some("/api/assets/asset_1/thumbnail")
        );
    }

    #[test]
    fn ids_are_capped_at_500() {
        let mut issues = Vec::new();
        TrashIdsRequest {
            ids: vec!["a".into(); 501],
        }
        .validate(&mut issues);
        assert_eq!(issues[0].type_, "too_long");
        issues.clear();
        TrashIdsRequest {
            ids: vec!["a".into(); 500],
        }
        .validate(&mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn empty_listing_shape() {
        let listing = TrashListResponse {
            items: Vec::new(),
            next_cursor: None,
        };
        assert_eq!(
            serde_json::to_value(listing).unwrap(),
            json!({"items": [], "next_cursor": null})
        );
    }

    #[tokio::test]
    async fn trash_of_a_new_data_dir_is_empty() {
        use crate::routes_sync::test_app::{app, call};
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), "local");
        let (status, body) = call(&app, "GET", "/api/trash", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body, json!({"items": [], "next_cursor": null}));
        let (status, body) = call(&app, "GET", "/api/trash?space=family", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "space_not_found");
        let (status, _) = call(&app, "GET", "/api/trash?limit=many", None).await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = call(&app, "POST", "/api/trash/restore", Some(json!({"ids": vec!["a"; 501]}))).await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        let (status, body) = call(&app, "POST", "/api/trash/empty", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body, json!({"purged": 0, "deferred": [], "kept": 0}));
    }
}
