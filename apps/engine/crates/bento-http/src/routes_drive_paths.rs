//! Path-addressed Drive routes for the CLI
//! (`api/cli-endpoints.md`). Rules live in `application/drive_paths`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use bento_application::drive_paths::{
    DEFAULT_TREE_DEPTH, DEFAULT_TREE_NODES, DrivePathUseCases, DriveTreeNode, ResolvedDriveItem,
};
use bento_domain::dev_content::plan_upload;
use bento_domain::drive::Folder;
use bento_domain::drive_paths::{DriveNodeKind, ROOT_PATH, parse_drive_ref};
use bento_domain::errors::DomainError;

use crate::main_module::AppState;
use crate::routes_common::{
    _apply_local_state, _apply_local_states, _asset_response, _attributed, _domain_error_response, _folder_response,
    _product_dependencies, AssetResponse,
};
use crate::routes_system::support::{app_cached, isoformat, parse_body, parse_query, respond};

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct EnsureFolderRequest {
    pub path: String,
    /// Default: `personal`.
    #[serde(default)]
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct DrivePathsRequest {
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AssetLookupRequest {
    #[serde(default)]
    pub sha256: Vec<String>,
    /// Whose copies count. Default: `personal`.
    #[serde(default)]
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct UploadPlanRequest {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub gitignores: BTreeMap<String, String>,
}

/// More picked files than this is not a folder upload anyone means.
pub const MAX_UPLOAD_PLAN_PATHS: usize = 1_000_000;

#[derive(Debug, Clone, Default, Deserialize)]
struct ResolveParams {
    path: Option<String>,
    space: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TreeParams {
    path: Option<String>,
    depth: Option<i64>,
    include_assets: Option<bool>,
    max_nodes: Option<i64>,
    space: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/drive/resolve", get(resolve_drive_path))
        .route("/drive/folders/ensure", post(ensure_drive_folder))
        .route("/drive/tree", get(drive_tree))
        .route("/drive/paths", post(drive_paths))
        .route("/drive/upload-plan", post(drive_upload_plan))
        .route("/assets/lookup", post(lookup_assets))
}

async fn resolve_drive_path(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: ResolveParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let path = params.path.unwrap_or_else(|| ROOT_PATH.to_owned());
    let result = async {
        let use_cases = drive_path_use_cases(&state);
        let item = use_cases
            .resolve(parse_drive_ref(&path)?, params.space.as_deref())
            .await?;
        _resolved(&state, &item).await
    }
    .await;
    _handle(&headers, result)
}

async fn ensure_drive_folder(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: EnsureFolderRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let result = drive_path_use_cases(&state)
            .ensure_folder(parse_drive_ref(&body.path)?, body.space_id.as_deref())
            .await?;
        let folder = _folder_value(&state, result.folder.as_ref()).await?;
        Ok::<_, DomainError>(json!({
            "folder": folder,
            "path": result.path,
            "created": result.created.iter().cloned().collect::<Vec<String>>(),
        }))
    }
    .await;
    _handle(&headers, result)
}

async fn drive_tree(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: TreeParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let path = params.path.clone().unwrap_or_else(|| ROOT_PATH.to_owned());
        let result = drive_path_use_cases(&state)
            .tree(
                parse_drive_ref(&path)?,
                params.depth.unwrap_or(DEFAULT_TREE_DEPTH as i64),
                params.include_assets.unwrap_or(true),
                params.max_nodes.unwrap_or(DEFAULT_TREE_NODES as i64),
                params.space.as_deref(),
            )
            .await?;
        Ok::<_, DomainError>(json!({
            "root": _tree_node(&result.root),
            "truncated": result.truncated,
            "nodes": result.nodes,
        }))
    }
    .await;
    _handle(&headers, result)
}

async fn drive_paths(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: DrivePathsRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let result = drive_path_use_cases(&state).paths_for_ids(&body.ids).await?;
        let paths: Map<String, Value> = result
            .paths
            .iter()
            .map(|(id, path)| (id.clone(), Value::String(path.clone())))
            .collect();
        Ok::<_, DomainError>(json!({
            "paths": paths,
            "missing": result.missing.iter().cloned().collect::<Vec<String>>(),
        }))
    }
    .await;
    _handle(&headers, result)
}

async fn lookup_assets(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: AssetLookupRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(body.space_id.as_deref(), false)
            .await?;
        let matches = drive_path_use_cases(&state).lookup_sha256(&body.sha256, &scope).await?;
        let ordered: Vec<(String, String, AssetResponse)> = matches
            .iter()
            .map(|(sha256, found)| (sha256.clone(), found.path.clone(), _asset_response(&found.asset, false)))
            .collect();
        let responses: Vec<AssetResponse> = ordered.iter().map(|(_, _, response)| response.clone()).collect();
        let responses = _apply_local_states(&state, responses).await?;
        let mut items = Map::new();
        for ((sha256, path, _), response) in ordered.into_iter().zip(responses) {
            items.insert(sha256, json!({"asset": to_value(&response), "path": path}));
        }
        Ok::<_, DomainError>(json!({ "items": items }))
    }
    .await;
    _handle(&headers, result)
}

/// The path use cases over the product repositories, built once per app.
pub fn drive_path_use_cases(state: &AppState) -> Arc<DrivePathUseCases> {
    app_cached(state, || {
        let product = _product_dependencies(state);
        DrivePathUseCases::new(product.folders.clone(), product.assets.clone(), product.drive.clone())
    })
}

/// Which picked files a folder upload sends and which developer folders / `.gitignore`d paths it leaves out
/// (`bento_domain::dev_content`).
async fn drive_upload_plan(headers: HeaderMap, body: Bytes) -> Response {
    let body: UploadPlanRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = if body.paths.len() > MAX_UPLOAD_PLAN_PATHS {
        Err(DomainError {
            code: "validation_failed".to_owned(),
            message: "Too many paths".to_owned(),
            details: Map::new(),
        })
    } else {
        Ok(to_value(&plan_upload(&body.paths, &body.gitignores)))
    };
    _handle(&headers, result)
}

fn _handle(headers: &HeaderMap, result: Result<Value, DomainError>) -> Response {
    respond(result, |error| _domain_error_response(headers, error))
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

async fn _folder_value(state: &AppState, folder: Option<&Folder>) -> Result<Option<Value>, DomainError> {
    let Some(folder) = folder else {
        return Ok(None);
    };
    let response = _attributed(state, _folder_response(folder)).await?;
    Ok(Some(to_value(&response)))
}

async fn _resolved(state: &AppState, item: &ResolvedDriveItem) -> Result<Value, DomainError> {
    let asset = match &item.asset {
        Some(asset) => Some(_apply_local_state(state, _asset_response(asset, false)).await?),
        None => None,
    };
    let folder = _folder_value(state, item.folder.as_ref()).await?;
    Ok(json!({
        "kind": item.kind.as_str(),
        "path": item.path,
        "folder": folder,
        "asset": asset.as_ref().map(to_value),
        "breadcrumbs": item
            .breadcrumbs
            .iter()
            .map(|folder| json!({"id": folder.id, "name": folder.name}))
            .collect::<Vec<Value>>(),
    }))
}

fn _tree_node(node: &DriveTreeNode) -> Value {
    let mut body = Map::new();
    body.insert("kind".to_owned(), Value::String(node.kind.as_str().to_owned()));
    body.insert(
        "id".to_owned(),
        node.id().map(|id| Value::String(id.to_owned())).unwrap_or(Value::Null),
    );
    body.insert("name".to_owned(), Value::String(node.name.clone()));
    body.insert("path".to_owned(), Value::String(node.path.clone()));
    if let Some(asset) = &node.asset {
        body.insert("size_bytes".to_owned(), json!(asset.metadata.size_bytes));
        body.insert("mime_type".to_owned(), json!(asset.metadata.mime_type));
        body.insert("created_at".to_owned(), json!(isoformat(&asset.created_at)));
    } else if let Some(folder) = &node.folder {
        body.insert("created_at".to_owned(), json!(isoformat(&folder.created_at)));
    }
    if node.kind != DriveNodeKind::Asset {
        if let Some(children) = &node.children {
            body.insert(
                "children".to_owned(),
                Value::Array(children.iter().map(_tree_node).collect()),
            );
        }
    }
    if node.has_more {
        body.insert("has_more".to_owned(), Value::Bool(true));
    }
    Value::Object(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_bodies_default_to_empty_lists() {
        let paths: DrivePathsRequest = serde_json::from_str("{}").unwrap();
        assert!(paths.ids.is_empty());
        let lookup: AssetLookupRequest = serde_json::from_str(r#"{"sha256":["ab"]}"#).unwrap();
        assert_eq!(lookup.sha256, vec!["ab".to_owned()]);
    }
}
