//! Drive listing, folders, and renaming or moving files.

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use bento_application::drive::{
    CreateFolderCommand, ListDriveItemsQuery, MoveAssetCommand, MoveFolderCommand, RenameFolderCommand,
    UpdateAssetCommand,
};
use bento_application::drive_quick_access::QUICK_ACCESS_DEFAULT_LIMIT;
use bento_domain::drive::{DriveItem, DriveSort, Folder, SortOrder};
use bento_domain::errors::DomainError;
use bento_ports::repositories::FolderRepositoryPort;

use crate::main_module::AppState;
use crate::routes_common::{
    _apply_added_by, _apply_grid_details, _asset_response, _attributed, _domain_error_response, _folder_response,
    _product_dependencies, _safe_limit, AssetResponse, FolderResponse, ProductRouteDependencies,
};
use crate::routes_system::support::{
    check_max_length, isoformat, parse_body, parse_enum, parse_optional_body, parse_query, present, respond,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveItemResponse {
    #[serde(rename = "type")]
    pub type_: String,
    pub id: String,
    pub name: String,
    pub updated_at: String,
    pub asset: Option<AssetResponse>,
    pub folder: Option<FolderResponse>,
    /// Folders only: live direct children (subfolders and files).
    pub item_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveBreadcrumbResponse {
    pub folder_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveItemsResponse {
    pub breadcrumbs: Vec<DriveBreadcrumbResponse>,
    pub items: Vec<DriveItemResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FolderCreateRequest {
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Defaults to the parent's space (or `personal`); a different one is `space_mismatch`.
    #[serde(default)]
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct FolderPatchRequest {
    #[serde(default, deserialize_with = "present")]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub parent_id: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct FolderPinRequest {
    /// Without it the folder goes after the last pinned one (an already pinned folder keeps its place).
    #[serde(default, deserialize_with = "finite_float")]
    pub position: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickAccessFolderResponse {
    pub folder: FolderResponse,
    pub item_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickAccessResponse {
    pub pinned: Vec<QuickAccessFolderResponse>,
    pub recent: Vec<AssetResponse>,
    pub starred: Vec<AssetResponse>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AssetPatchRequest {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AssetMoveRequest {
    #[serde(default)]
    pub folder_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct DriveItemsParams {
    folder_id: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
    sort: Option<String>,
    order: Option<String>,
    space: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct QuickAccessParams {
    recent_limit: Option<i64>,
    starred_limit: Option<i64>,
    space: Option<String>,
}

/// Pydantic's lax `float` with `allow_inf_nan=False`: numbers, numeric strings and booleans; `null` is absent.
fn finite_float<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = serde_json::Value::deserialize(deserializer)?;
    let number = match &value {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    match number {
        Some(number) if number.is_finite() => Ok(Some(number)),
        Some(_) => Err(D::Error::custom("Input should be a finite number")),
        None => Err(D::Error::custom("Input should be a valid number")),
    }
}

const DRIVE_SORTS: &[&str] = &["name", "modified", "size", "kind"];
const SORT_ORDERS: &[&str] = &["asc", "desc"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/drive/items", get(drive_items))
        .route("/drive/folders", post(create_folder))
        .route("/drive/folders/{folder_id}", patch(update_folder).delete(delete_folder))
        .route("/drive/folders/{folder_id}/pin", put(pin_folder).delete(unpin_folder))
        .route("/drive/quick-access", get(drive_quick_access))
        .route("/drive/items/{asset_id}", patch(rename_drive_asset))
        .route("/drive/items/{asset_id}/move", post(move_drive_asset))
}

/// `sort` (`name|modified|size|kind`) puts folders first; without it the listing is newest first, mixed.
/// `order` defaults to `asc` (`desc` for `modified`). Keep the same `sort`/`order` across a cursor's pages.
async fn drive_items(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: DriveItemsParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let sort = match parse_enum::<DriveSort>(&["query", "sort"], params.sort.as_deref(), DRIVE_SORTS) {
        Ok(sort) => sort,
        Err(response) => return response,
    };
    let order = match parse_enum::<SortOrder>(&["query", "order"], params.order.as_deref(), SORT_ORDERS) {
        Ok(order) => order,
        Err(response) => return response,
    };
    let result = async {
        let dependencies = _product_dependencies(&state);
        let result = dependencies
            .drive
            .list_items(ListDriveItemsQuery {
                folder_id: params.folder_id.clone(),
                space: params.space.clone(),
                cursor: params.cursor.clone(),
                limit: _safe_limit(params.limit.unwrap_or(50)),
                sort,
                order,
            })
            .await?;
        let mut items: Vec<DriveItemResponse> = result.items.iter().map(_drive_item_response).collect();
        let positions: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.asset.is_some())
            .map(|(index, _)| index)
            .collect();
        let assets: Vec<AssetResponse> = positions
            .iter()
            .filter_map(|&index| items[index].asset.take())
            .collect();
        // Remote state, thumbnail etag and local states for the page's files: batched queries, not per item.
        let assets = _apply_grid_details(&state, assets).await?;
        for (index, asset) in positions.into_iter().zip(assets) {
            items[index].asset = Some(asset);
        }
        _apply_added_by(
            &state,
            items.iter_mut().filter_map(|item| item.folder.as_mut()).collect(),
        )
        .await?;
        Ok::<_, DomainError>(DriveItemsResponse {
            breadcrumbs: _drive_breadcrumbs(&dependencies, params.folder_id.as_deref()).await?,
            items,
            next_cursor: result.next_cursor.clone(),
        })
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn create_folder(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: FolderCreateRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "space_id"], body.space_id.as_deref(), 64) {
        return response;
    }
    let result = async {
        let folder = _product_dependencies(&state)
            .drive
            .create_folder(CreateFolderCommand {
                name: body.name.clone(),
                parent_id: body.parent_id.clone(),
                space_id: body.space_id.clone(),
            })
            .await?;
        _attributed(&state, _folder_response(&folder)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn update_folder(
    State(state): State<AppState>,
    Path(folder_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: FolderPatchRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let drive = _product_dependencies(&state).drive.clone();
        let mut folder: Option<Folder> = None;
        if let Some(Some(name)) = body.name.clone() {
            folder = Some(
                drive
                    .rename_folder(RenameFolderCommand {
                        folder_id: folder_id.clone(),
                        name,
                    })
                    .await?,
            );
        }
        if let Some(parent_id) = body.parent_id.clone() {
            folder = Some(
                drive
                    .move_folder(MoveFolderCommand {
                        folder_id: folder_id.clone(),
                        parent_id,
                    })
                    .await?,
            );
        }
        let Some(folder) = folder else {
            return Err(DomainError::validation_failed(
                "Folder update requires name or parent_id",
                None,
            ));
        };
        _attributed(&state, _folder_response(&folder)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn delete_folder(State(state): State<AppState>, Path(folder_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let folder = _product_dependencies(&state).drive.delete_folder(&folder_id).await?;
        _attributed(&state, _folder_response(&folder)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

/// Pins a live folder at `position` (fractional: the client sends the midpoint between neighbours to reorder).
/// The pin belongs to the folder, so it acts in the folder's space.
async fn pin_folder(
    State(state): State<AppState>,
    Path(folder_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: Option<FolderPinRequest> = match parse_optional_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let position = body.and_then(|body| body.position);
    let result = async {
        let folder = _product_dependencies(&state)
            .quick_access
            .pin(&folder_id, position)
            .await?;
        _attributed(&state, _folder_response(&folder)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn unpin_folder(State(state): State<AppState>, Path(folder_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let folder = _product_dependencies(&state).quick_access.unpin(&folder_id).await?;
        _attributed(&state, _folder_response(&folder)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

/// Live pinned folders by `pin_position` with child counts; live `mode=drive` assets by `updated_at` desc
/// (`starred`: favorites only), with `remote_state` and local states like `/drive/items`. Limits: 1..50.
/// `space` scopes it like `/drive/items`.
async fn drive_quick_access(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: QuickAccessParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let result = _product_dependencies(&state)
            .quick_access
            .quick_access(
                params.recent_limit.unwrap_or(QUICK_ACCESS_DEFAULT_LIMIT),
                params.starred_limit.unwrap_or(QUICK_ACCESS_DEFAULT_LIMIT),
                &scope,
            )
            .await?;
        let recent = result
            .recent
            .iter()
            .map(|asset| _asset_response(asset, false))
            .collect();
        let starred = result
            .starred
            .iter()
            .map(|asset| _asset_response(asset, false))
            .collect();
        let mut pinned: Vec<QuickAccessFolderResponse> = result
            .pinned
            .iter()
            .map(|item| QuickAccessFolderResponse {
                folder: _folder_response(&item.folder),
                item_count: item.item_count,
            })
            .collect();
        _apply_added_by(&state, pinned.iter_mut().map(|item| &mut item.folder).collect()).await?;
        Ok::<_, DomainError>(QuickAccessResponse {
            pinned,
            recent: _apply_grid_details(&state, recent).await?,
            starred: _apply_grid_details(&state, starred).await?,
        })
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn rename_drive_asset(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: AssetPatchRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let asset = _product_dependencies(&state)
            .drive
            .rename_asset(UpdateAssetCommand {
                asset_id,
                filename: body.name,
            })
            .await?;
        _attributed(&state, _asset_response(&asset, false)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn move_drive_asset(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: AssetMoveRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let asset = _product_dependencies(&state)
            .drive
            .move_asset(MoveAssetCommand {
                asset_id,
                folder_id: body.folder_id,
            })
            .await?;
        _attributed(&state, _asset_response(&asset, false)).await
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

pub fn _drive_item_response(item: &DriveItem) -> DriveItemResponse {
    DriveItemResponse {
        type_: item.type_.as_str().to_owned(),
        id: item.id.clone(),
        name: item.name.clone(),
        updated_at: isoformat(&item.updated_at),
        asset: item.asset.as_ref().map(|asset| _asset_response(asset, false)),
        folder: item.folder.as_ref().map(_folder_response),
        item_count: item.item_count,
    }
}

/// Folders from the root down to `folder_id`; stops at a missing folder or a cycle.
pub async fn _drive_breadcrumbs(
    dependencies: &ProductRouteDependencies,
    folder_id: Option<&str>,
) -> Result<Vec<DriveBreadcrumbResponse>, DomainError> {
    let mut breadcrumbs = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current_id = folder_id.map(str::to_owned);
    while let Some(id) = current_id.take() {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(folder) = dependencies.folders.get(&id).await? else {
            break;
        };
        breadcrumbs.push(DriveBreadcrumbResponse {
            folder_id: Some(folder.id.clone()),
            name: folder.name.clone(),
        });
        current_id = folder.parent_id.clone();
    }
    breadcrumbs.reverse();
    Ok(breadcrumbs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_patch_tracks_fields_set() {
        let rename: FolderPatchRequest = serde_json::from_str(r#"{"name":"Docs"}"#).unwrap();
        assert_eq!(rename.name, Some(Some("Docs".to_owned())));
        assert_eq!(rename.parent_id, None);
        let to_root: FolderPatchRequest = serde_json::from_str(r#"{"parent_id":null}"#).unwrap();
        assert_eq!(to_root.parent_id, Some(None));
        assert_eq!(to_root.name, None);
    }

    #[test]
    fn drive_item_type_is_serialized_as_type() {
        let item = DriveItemResponse {
            type_: "folder".to_owned(),
            id: "f1".to_owned(),
            name: "Docs".to_owned(),
            updated_at: "2026-01-01T00:00:00+00:00".to_owned(),
            asset: None,
            folder: None,
            item_count: Some(2),
        };
        let value = serde_json::to_value(&item).unwrap();
        assert_eq!(value["type"], "folder");
        assert_eq!(value["item_count"], 2);
        assert!(value.get("asset").unwrap().is_null());
    }

    #[test]
    fn folder_pin_request_accepts_numbers_and_rejects_the_rest() {
        let parse = |text: &str| serde_json::from_str::<FolderPinRequest>(text);
        assert_eq!(parse("{}").unwrap().position, None);
        assert_eq!(parse(r#"{"position": null}"#).unwrap().position, None);
        assert_eq!(parse(r#"{"position": 0.5}"#).unwrap().position, Some(0.5));
        assert_eq!(parse(r#"{"position": 2}"#).unwrap().position, Some(2.0));
        assert_eq!(parse(r#"{"position": "1.5"}"#).unwrap().position, Some(1.5));
        assert!(parse(r#"{"position": "first"}"#).is_err());
        assert!(parse(r#"{"position": "inf"}"#).is_err());
        assert!(parse(r#"{"position": [1]}"#).is_err());
    }

    mod quick_access_api {
        use axum::http::StatusCode;
        use serde_json::{Value, json};

        use crate::routes_sync::test_app::{app, call};

        fn ids(items: &Value) -> Vec<String> {
            items
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["folder"]["id"].as_str().unwrap().to_owned())
                .collect()
        }

        #[tokio::test]
        async fn pin_appends_moves_unpins_and_shows_in_folder_responses() {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path(), "local");
            let (_, docs) = call(&app, "POST", "/api/drive/folders", Some(json!({"name": "Docs"}))).await;
            let (_, trips) = call(&app, "POST", "/api/drive/folders", Some(json!({"name": "Viajes"}))).await;
            let (docs_id, trips_id) = (docs["id"].as_str().unwrap(), trips["id"].as_str().unwrap());
            assert!(docs.get("pin_position").unwrap().is_null());

            let (status, first) = call(&app, "PUT", &format!("/api/drive/folders/{docs_id}/pin"), None).await;
            assert_eq!((status, first["pin_position"].clone()), (StatusCode::OK, json!(1.0)));
            let (_, second) = call(
                &app,
                "PUT",
                &format!("/api/drive/folders/{trips_id}/pin"),
                Some(json!({})),
            )
            .await;
            assert_eq!(second["pin_position"], json!(2.0));
            // Pinning again without a position keeps the place.
            let (_, again) = call(&app, "PUT", &format!("/api/drive/folders/{docs_id}/pin"), None).await;
            assert_eq!(again["pin_position"], json!(1.0));

            let (_, moved) = call(
                &app,
                "PUT",
                &format!("/api/drive/folders/{trips_id}/pin"),
                Some(json!({"position": 0.5})),
            )
            .await;
            assert_eq!(moved["pin_position"], json!(0.5));
            let (_, quick) = call(&app, "GET", "/api/drive/quick-access", None).await;
            assert_eq!(ids(&quick["pinned"]), [trips_id, docs_id]);

            let (_, listed) = call(&app, "GET", "/api/drive/items", None).await;
            let positions: std::collections::HashMap<String, Value> = listed["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    (
                        item["id"].as_str().unwrap().to_owned(),
                        item["folder"]["pin_position"].clone(),
                    )
                })
                .collect();
            assert_eq!(positions[trips_id], json!(0.5));
            assert_eq!(positions[docs_id], json!(1.0));

            let (status, unpinned) = call(&app, "DELETE", &format!("/api/drive/folders/{trips_id}/pin"), None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(unpinned["pin_position"].is_null());
            let (_, unpinned) = call(&app, "DELETE", &format!("/api/drive/folders/{trips_id}/pin"), None).await;
            assert!(unpinned["pin_position"].is_null());
            let (_, quick) = call(&app, "GET", "/api/drive/quick-access", None).await;
            assert_eq!(ids(&quick["pinned"]), [docs_id]);
            // After the last pinned one, whatever was unpinned meanwhile.
            let (_, repinned) = call(&app, "PUT", &format!("/api/drive/folders/{trips_id}/pin"), None).await;
            assert_eq!(repinned["pin_position"], json!(2.0));

            let (status, _) = call(
                &app,
                "PUT",
                &format!("/api/drive/folders/{docs_id}/pin"),
                Some(json!({"position": "first"})),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            let (status, missing) = call(&app, "PUT", "/api/drive/folders/folder_missing/pin", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(missing["error"]["code"], "folder_not_found");
        }

        #[tokio::test]
        async fn trashed_folders_cannot_be_pinned_and_leave_quick_access_keeping_their_position() {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path(), "local");
            let (_, docs) = call(&app, "POST", "/api/drive/folders", Some(json!({"name": "Docs"}))).await;
            let docs_id = docs["id"].as_str().unwrap();
            call(&app, "PUT", &format!("/api/drive/folders/{docs_id}/pin"), None).await;

            let (_, trashed) = call(&app, "DELETE", &format!("/api/drive/folders/{docs_id}"), None).await;
            assert!(!trashed["deleted_at"].is_null());
            assert_eq!(trashed["pin_position"], json!(1.0));
            let (_, quick) = call(&app, "GET", "/api/drive/quick-access", None).await;
            assert_eq!(quick["pinned"], json!([]));
            let (status, body) = call(&app, "PUT", &format!("/api/drive/folders/{docs_id}/pin"), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "folder_not_found");
        }

        #[tokio::test]
        async fn quick_access_counts_children_and_is_scoped_by_space() {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path(), "local");
            let (_, folder) = call(&app, "POST", "/api/drive/folders", Some(json!({"name": "Docs"}))).await;
            let folder_id = folder["id"].as_str().unwrap();
            call(
                &app,
                "POST",
                "/api/drive/folders",
                Some(json!({"name": "Sub", "parent_id": folder_id})),
            )
            .await;
            call(&app, "PUT", &format!("/api/drive/folders/{folder_id}/pin"), None).await;

            let (status, body) = call(
                &app,
                "GET",
                "/api/drive/quick-access?recent_limit=0&starred_limit=500",
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["pinned"][0]["item_count"], json!(1));
            assert_eq!(
                (body["recent"].clone(), body["starred"].clone()),
                (json!([]), json!([]))
            );
            let (status, _) = call(&app, "GET", "/api/drive/quick-access?space=personal", None).await;
            assert_eq!(status, StatusCode::OK);
            let (status, body) = call(&app, "GET", "/api/drive/quick-access?space=family", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "space_not_found");
            let (status, _) = call(&app, "GET", "/api/drive/quick-access?recent_limit=many", None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
}
