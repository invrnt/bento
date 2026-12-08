//! Port of `bento/interfaces/http/routes_drive.py`: Drive listing, folders, and renaming or moving files.

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use bento_application::drive::{
    CreateFolderCommand, ListDriveItemsQuery, MoveAssetCommand, MoveFolderCommand, RenameFolderCommand,
    UpdateAssetCommand,
};
use bento_domain::drive::{DriveItem, DriveSort, Folder, SortOrder};
use bento_domain::errors::DomainError;
use bento_domain::spaces::resolve_space;
use bento_ports::repositories::FolderRepositoryPort;

use crate::main_module::AppState;
use crate::routes_common::{
    AssetResponse, FolderResponse, ProductRouteDependencies, _apply_local_states, _asset_response,
    _check_parent_space, _domain_error_response, _folder_response, _product_dependencies, _safe_limit,
};
use crate::routes_system::support::{
    check_max_length, isoformat, parse_body, parse_enum, parse_query, present, respond,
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

const DRIVE_SORTS: &[&str] = &["name", "modified", "size", "kind"];
const SORT_ORDERS: &[&str] = &["asc", "desc"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/drive/items", get(drive_items))
        .route("/drive/folders", post(create_folder))
        .route("/drive/folders/{folder_id}", patch(update_folder).delete(delete_folder))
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
        resolve_space(params.space.as_deref(), false)?;
        let dependencies = _product_dependencies(&state);
        let result = dependencies
            .drive
            .list_items(ListDriveItemsQuery {
                folder_id: params.folder_id.clone(),
                cursor: params.cursor.clone(),
                limit: _safe_limit(params.limit.unwrap_or(50)),
                sort,
                order,
            })
            .await?;
        let mut items: Vec<DriveItemResponse> = result.items.iter().map(_drive_item_response).collect();
        let positions: Vec<usize> =
            items.iter().enumerate().filter(|(_, item)| item.asset.is_some()).map(|(index, _)| index).collect();
        let assets: Vec<AssetResponse> =
            positions.iter().filter_map(|&index| items[index].asset.take()).collect();
        let assets = _apply_local_states(&state, assets)?;
        for (index, asset) in positions.into_iter().zip(assets) {
            items[index].asset = Some(asset);
        }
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
        let dependencies = _product_dependencies(&state);
        let space_id = resolve_space(body.space_id.as_deref(), false)?;
        if body.space_id.is_some() {
            _check_parent_space(&dependencies, &space_id, body.parent_id.as_deref(), None).await?;
        }
        let folder = dependencies
            .drive
            .create_folder(CreateFolderCommand { name: body.name.clone(), parent_id: body.parent_id.clone() })
            .await?;
        Ok::<_, DomainError>(_folder_response(&folder))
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
            folder = Some(drive.rename_folder(RenameFolderCommand { folder_id: folder_id.clone(), name }).await?);
        }
        if let Some(parent_id) = body.parent_id.clone() {
            folder = Some(drive.move_folder(MoveFolderCommand { folder_id: folder_id.clone(), parent_id }).await?);
        }
        let Some(folder) = folder else {
            return Err(DomainError::validation_failed("Folder update requires name or parent_id", None));
        };
        Ok(_folder_response(&folder))
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn delete_folder(State(state): State<AppState>, Path(folder_id): Path<String>, headers: HeaderMap) -> Response {
    let result = _product_dependencies(&state).drive.delete_folder(&folder_id).await.map(|folder| _folder_response(&folder));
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
    let result = _product_dependencies(&state)
        .drive
        .rename_asset(UpdateAssetCommand { asset_id, filename: body.name })
        .await
        .map(|asset| _asset_response(&asset, false));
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
    let result = _product_dependencies(&state)
        .drive
        .move_asset(MoveAssetCommand { asset_id, folder_id: body.folder_id })
        .await
        .map(|asset| _asset_response(&asset, false));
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
        breadcrumbs.push(DriveBreadcrumbResponse { folder_id: Some(folder.id.clone()), name: folder.name.clone() });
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
}
