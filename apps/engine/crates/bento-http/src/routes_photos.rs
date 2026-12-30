//! Timeline, selections and bulk actions, memories, albums and
//! per-photo edits.

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use bento_application::cleanup::{CleanupQuery, DEFAULT_REVIEW_ASSETS, MAX_REVIEW_ASSETS};
use bento_application::photos::{
    AddAlbumAssetCommand, BulkAction, CreateAlbumCommand, EditPhotoDateCommand, PhotoBulkCommand, SelectPhotosCommand,
    TimelineQuery, UpdateAlbumCommand,
};
use bento_domain::assets::Asset;
use bento_domain::cleanup::CleanupKind;
use bento_domain::errors::DomainError;
use bento_domain::photos::{Album, MemoryDay, TimelineFilterSpec, TimelineGroup};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpacePerson};
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::spaces::SpaceItemKind;

use crate::main_module::AppState;
use crate::routes_common::{
    _apply_added_by, _apply_grid_details, _apply_local_state, _asset_dependencies, _asset_response, _attributed,
    _domain_error_response, _photo_details, _product_dependencies, _safe_limit, AssetResponse, AssetSourceResponse,
    Attributed, attributed,
};
use crate::routes_system::support::{
    check_max_items, check_max_length, invalid, iso_opt, isoformat, parse_body, parse_date, parse_query, present,
    respond,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoTimelineGroupResponse {
    pub date: String,
    pub assets: Vec<AssetResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoTimelineResponse {
    pub groups: Vec<PhotoTimelineGroupResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoTimelineMonthResponse {
    pub month: String,
    pub count: i64,
    pub first_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoTimelineIndexResponse {
    pub months: Vec<PhotoTimelineMonthResponse>,
}

fn default_filter() -> String {
    "all".to_owned()
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PhotoSelectionRequest {
    #[serde(default = "default_filter")]
    pub filter: String,
    /// Newest bound, inclusive: a `taken_local` value or a `YYYY-MM`/`YYYY-MM-DD` prefix (the whole prefix).
    #[serde(default)]
    pub from_local: Option<String>,
    /// Oldest bound, exclusive: a `taken_local` value or a prefix (the whole prefix and everything older).
    #[serde(default)]
    pub to_local: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    /// The space `filter` selects in. Default: `personal`.
    #[serde(default)]
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoSelectionResponse {
    pub selection_id: String,
    pub count: i64,
}

const BULK_ACTIONS: &[&str] = &[
    "favorite",
    "unfavorite",
    "trash",
    "add_to_album",
    "move",
    "shift_date",
    "set_date",
];

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PhotoBulkRequest {
    #[serde(default)]
    pub selection_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    pub action: String,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub delta_minutes: Option<i64>,
    #[serde(default)]
    pub taken_local: Option<String>,
    #[serde(default)]
    pub offset_min: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoBulkResponse {
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PhotoDateRequest {
    pub taken_local: String,
    #[serde(default)]
    pub offset_min: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PhotoRotateRequest {
    pub degrees: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoMemoryResponse {
    pub years_ago: i64,
    pub day: String,
    pub count: i64,
    pub cover_asset_id: String,
    pub cursor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoMemoriesResponse {
    pub items: Vec<PhotoMemoryResponse>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FavoriteRequest {
    pub favorite: bool,
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlbumResponse {
    pub id: String,
    #[serde(default = "personal_space")]
    pub space_id: String,
    pub title: String,
    pub asset_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    /// Chosen on this device (not synced to other devices); `null` lets the client pick one.
    pub cover_asset_id: Option<String>,
    /// Who added it; absent outside shared spaces and until this device knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<SpacePerson>,
}

attributed!(AlbumResponse, Album);

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AlbumCreateRequest {
    pub title: String,
    #[serde(default)]
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AlbumPatchRequest {
    #[serde(default, deserialize_with = "present")]
    pub title: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub cover_asset_id: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AlbumItemRequest {
    pub asset_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlbumsResponse {
    pub items: Vec<AlbumResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TimelineParams {
    cursor: Option<String>,
    limit: Option<i64>,
    filter: Option<String>,
    space: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoCleanupGroupResponse {
    /// The local month (`YYYY-MM`, or `unknown`) of a screenshots group; the kept photo of a similar one.
    pub key: String,
    pub assets: Vec<AssetResponse>,
    /// The photo the review suggests keeping (`similar` only).
    pub keep_asset_id: Option<String>,
    /// Suggested for the trash: never a favorite, never `keep_asset_id`.
    pub selected_asset_ids: Vec<String>,
    pub total_bytes: i64,
    pub selected_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoCleanupResponse {
    pub kind: String,
    pub groups: Vec<PhotoCleanupGroupResponse>,
    pub selected_bytes: i64,
    pub truncated: bool,
    /// Photos not analysed yet (`similar` only); asking again analyses the next batch.
    pub pending: i64,
}

const CLEANUP_KINDS: &[&str] = &["similar", "screenshots", "large_videos"];

#[derive(Debug, Clone, Default, Deserialize)]
struct CleanupParams {
    kind: Option<String>,
    limit: Option<i64>,
    space: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct IndexParams {
    filter: Option<String>,
    space: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct MemoriesParams {
    today: Option<String>,
    space: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AlbumsParams {
    cursor: Option<String>,
    limit: Option<i64>,
    space: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/photos/timeline", get(photos_timeline))
        .route("/photos/timeline/index", get(photos_timeline_index))
        .route("/photos/selection", post(create_photo_selection))
        .route("/photos/bulk", post(bulk_photo_action))
        .route("/photos/memories", get(photo_memories))
        .route("/photos/cleanup", get(photo_cleanup))
        .route("/photos/albums", get(list_albums).post(create_album))
        .route(
            "/photos/albums/{album_id}",
            get(album_detail).patch(update_album).delete(delete_album),
        )
        .route("/photos/albums/{album_id}/items/{asset_id}", delete(remove_album_item))
        .route("/photos/albums/{album_id}/items", post(add_album_item))
        .route("/photos/{asset_id}", get(photo_detail))
        .route("/photos/{asset_id}/date", patch(edit_photo_date))
        .route("/photos/{asset_id}/rotate", post(rotate_photo))
        .route("/photos/{asset_id}/favorite", post(set_photo_favorite))
}

fn error(headers: &HeaderMap) -> impl FnOnce(&DomainError) -> Response + '_ {
    move |error| _domain_error_response(headers, error)
}

/// Newest first by local capture time, grouped by local day. `filter`: `all` (default), `favorites`, `videos`,
/// `screenshots`, `motion`, `album:<id>`, `device:<id>`, `person:<id>`. Keep the same `filter` across a cursor's pages; adjacent
/// groups of consecutive pages may share a day.
async fn photos_timeline(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: TimelineParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let dependencies = _product_dependencies(&state);
        let result = dependencies
            .photos
            .timeline(&TimelineQuery {
                cursor: params.cursor.clone(),
                limit: _safe_limit(params.limit.unwrap_or(50)),
                filter: TimelineFilterSpec::parse(params.filter.as_deref())?.in_scope(scope),
            })
            .await?;
        let ids: Vec<String> = result
            .groups
            .iter()
            .flat_map(|group| group.asset_ids.iter().cloned())
            .collect();
        let found = dependencies.assets.get_many(&ids)?;
        let groups: Vec<PhotoTimelineGroupResponse> = result
            .groups
            .iter()
            .map(|group| _timeline_group_response(&found, group))
            .collect();
        // Overlays for the whole page in one batch, then put back into their groups.
        let sizes: Vec<usize> = groups.iter().map(|group| group.assets.len()).collect();
        let flat: Vec<AssetResponse> = groups.iter().flat_map(|group| group.assets.iter().cloned()).collect();
        let flat = _apply_grid_details(&state, flat).await?;
        let mut flat = flat.into_iter();
        let groups = groups
            .into_iter()
            .zip(sizes)
            .map(|(group, size)| PhotoTimelineGroupResponse {
                date: group.date,
                assets: flat.by_ref().take(size).collect(),
            })
            .collect();
        Ok::<_, DomainError>(PhotoTimelineResponse {
            groups,
            next_cursor: result.next_cursor.clone(),
        })
    }
    .await;
    respond(result, error(&headers))
}

/// Local months with counts and a cursor to jump to each (fast scroller), for the same `filter` values as the
/// timeline: one grouped query.
async fn photos_timeline_index(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: IndexParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let months = _product_dependencies(&state)
            .photos
            .month_index(&TimelineFilterSpec::parse(params.filter.as_deref())?.in_scope(scope))
            .await?;
        Ok::<_, DomainError>(PhotoTimelineIndexResponse {
            months: months
                .iter()
                .map(|month| PhotoTimelineMonthResponse {
                    month: month.month.clone(),
                    count: month.count,
                    first_cursor: month.first_cursor.clone(),
                })
                .collect(),
        })
    }
    .await;
    respond(result, error(&headers))
}

/// A server-side selection over items the client never loaded (select a day, a month, everything), usable by
/// `POST /photos/bulk` for 10 minutes. Without bounds and `asset_ids` it selects the whole `filter`.
async fn create_photo_selection(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: PhotoSelectionRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let checks = check_max_length(&["body", "from_local"], body.from_local.as_deref(), 26)
        .and_then(|_| check_max_length(&["body", "to_local"], body.to_local.as_deref(), 26))
        .and_then(|_| check_max_length(&["body", "space_id"], body.space_id.as_deref(), 64))
        .and_then(|_| check_max_items(&["body", "asset_ids"], &body.asset_ids, 100_000));
    if let Err(response) = checks {
        return response;
    }
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(body.space_id.as_deref(), false)
            .await?;
        let selection = _product_dependencies(&state)
            .photos
            .create_selection(&SelectPhotosCommand {
                filter: TimelineFilterSpec::parse(Some(&body.filter))?.in_scope(scope),
                from_local: body.from_local.clone(),
                to_local: body.to_local.clone(),
                asset_ids: body.asset_ids.clone(),
            })
            .await?;
        Ok::<_, DomainError>(PhotoSelectionResponse {
            selection_id: selection.id.clone(),
            count: selection.count(),
        })
    }
    .await;
    respond(result, error(&headers))
}

/// Applies `action` to the selection and/or `asset_ids`; `count` is how many assets it changed.
async fn bulk_photo_action(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: PhotoBulkRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let checks = check_max_items(&["body", "asset_ids"], &body.asset_ids, 100_000)
        .and_then(|_| check_max_length(&["body", "taken_local"], body.taken_local.as_deref(), 26));
    if let Err(response) = checks {
        return response;
    }
    let action = match body.action.parse::<BulkAction>() {
        Ok(action) if BULK_ACTIONS.contains(&body.action.as_str()) => action,
        _ => return literal_error(&["body", "action"], BULK_ACTIONS, json!(body.action)),
    };
    let result = _product_dependencies(&state)
        .photos
        .bulk(&PhotoBulkCommand {
            action,
            selection_id: body.selection_id,
            asset_ids: body.asset_ids,
            album_id: body.album_id,
            folder_id: body.folder_id,
            delta_minutes: body.delta_minutes,
            taken_local: body.taken_local,
            offset_min: body.offset_min,
        })
        .await
        .map(|count| PhotoBulkResponse { count });
    respond(result, error(&headers))
}

/// Guided cleanup: one review (`kind`: `similar`, `screenshots`, `large_videos`) of the space, in groups with a
/// suggested selection the client moves to the trash with `POST /photos/bulk`. `limit` caps the assets (whole
/// groups; default 500, at most 2000). `similar` analyses a bounded batch of new thumbnails per call: `pending` says
/// how many are left.
async fn photo_cleanup(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: CleanupParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let raw_kind = params.kind.clone().unwrap_or_default();
    let kind = match raw_kind.parse::<CleanupKind>() {
        Ok(kind) => kind,
        Err(_) => return literal_error(&["query", "kind"], CLEANUP_KINDS, json!(raw_kind)),
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let review = state
            .services
            .cleanup
            .review(&CleanupQuery {
                kind,
                scope,
                limit: params
                    .limit
                    .unwrap_or(DEFAULT_REVIEW_ASSETS)
                    .clamp(1, MAX_REVIEW_ASSETS),
            })
            .await?;
        let ids: Vec<String> = review
            .groups
            .iter()
            .flat_map(|group| group.asset_ids.iter().cloned())
            .collect();
        let found = _product_dependencies(&state).assets.get_many(&ids)?;
        let mut sizes = Vec::with_capacity(review.groups.len());
        let mut flat = Vec::with_capacity(ids.len());
        for group in &review.groups {
            let assets: Vec<AssetResponse> = group
                .asset_ids
                .iter()
                .filter_map(|asset_id| found.get(asset_id))
                .map(|asset| _asset_response(asset, false))
                .collect();
            sizes.push(assets.len());
            flat.extend(assets);
        }
        let mut flat = _apply_grid_details(&state, flat).await?.into_iter();
        let groups = review
            .groups
            .iter()
            .zip(sizes)
            .map(|(group, size)| PhotoCleanupGroupResponse {
                key: group.key.clone(),
                assets: flat.by_ref().take(size).collect(),
                keep_asset_id: group.keep_asset_id.clone(),
                selected_asset_ids: group.selected_asset_ids.clone(),
                total_bytes: group.total_bytes,
                selected_bytes: group.selected_bytes,
            })
            .collect();
        Ok::<_, DomainError>(PhotoCleanupResponse {
            kind: review.kind.as_str().to_string(),
            groups,
            selected_bytes: review.selected_bytes,
            truncated: review.truncated,
            pending: review.pending,
        })
    }
    .await;
    respond(result, error(&headers))
}

/// "Hace N años": days of earlier years with the same local day as `today` (the viewer's date), one per year,
/// at least 3 items, newest year first, at most 10.
async fn photo_memories(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: MemoriesParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let Some(raw_today) = params.today.as_deref() else {
        return invalid("missing", &["query", "today"], "Field required", Value::Null);
    };
    let today = match parse_date(&["query", "today"], Some(raw_today)) {
        Ok(Some(today)) => today,
        Ok(None) => return invalid("missing", &["query", "today"], "Field required", Value::Null),
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let days = _product_dependencies(&state).photos.memories(today, &scope).await?;
        Ok::<_, DomainError>(PhotoMemoriesResponse {
            items: days.iter().map(_memory_response).collect(),
        })
    }
    .await;
    respond(result, error(&headers))
}

async fn list_albums(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: AlbumsParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let scope = state
            .services
            .space_access
            .scope(params.space.as_deref(), false)
            .await?;
        let (albums, next_cursor) = _product_dependencies(&state)
            .photos
            .list_albums(
                params.cursor.as_deref(),
                _safe_limit(params.limit.unwrap_or(50)),
                &scope,
            )
            .await?;
        let mut items: Vec<AlbumResponse> = albums.iter().map(_album_response).collect();
        _apply_added_by(&state, items.iter_mut().collect()).await?;
        Ok::<_, DomainError>(AlbumsResponse { items, next_cursor })
    }
    .await;
    respond(result, error(&headers))
}

async fn create_album(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: AlbumCreateRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "space_id"], body.space_id.as_deref(), 64) {
        return response;
    }
    let result = async {
        let album = _product_dependencies(&state)
            .photos
            .create_album(&CreateAlbumCommand {
                title: body.title.clone(),
                space_id: body.space_id.clone(),
            })
            .await?;
        Ok::<_, DomainError>(album)
    }
    .await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

async fn album_detail(State(state): State<AppState>, Path(album_id): Path<String>, headers: HeaderMap) -> Response {
    let result = _product_dependencies(&state).photos.get_album(&album_id).await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

/// `title` renames (synced); `cover_asset_id` picks the cover among the album's photos, `null` clears it.
async fn update_album(
    State(state): State<AppState>,
    Path(album_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: AlbumPatchRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let title = body.title.clone().flatten();
    let cover = body.cover_asset_id.clone().flatten();
    let checks = check_max_length(&["body", "title"], title.as_deref(), 255)
        .and_then(|_| check_max_length(&["body", "cover_asset_id"], cover.as_deref(), 64));
    if let Err(response) = checks {
        return response;
    }
    let result = _product_dependencies(&state)
        .photos
        .update_album(&UpdateAlbumCommand {
            album_id,
            title,
            cover_asset_id: cover,
            set_cover: body.cover_asset_id.is_some(),
        })
        .await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

/// Deletes the album on every device; its photos stay in the library.
async fn delete_album(State(state): State<AppState>, Path(album_id): Path<String>, headers: HeaderMap) -> Response {
    let result = _product_dependencies(&state).photos.delete_album(&album_id).await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

async fn remove_album_item(
    State(state): State<AppState>,
    Path((album_id, asset_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = _product_dependencies(&state)
        .photos
        .remove_asset_from_album(&AddAlbumAssetCommand { album_id, asset_id })
        .await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

async fn add_album_item(
    State(state): State<AppState>,
    Path(album_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: AlbumItemRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = _product_dependencies(&state)
        .photos
        .add_asset_to_album(&AddAlbumAssetCommand {
            album_id,
            asset_id: body.asset_id,
        })
        .await;
    let result = _album_reply(&state, result).await;
    respond(result, error(&headers))
}

/// The asset with its `sources` ("Añadido desde") and `previous_version_id` (D4).
async fn photo_detail(State(state): State<AppState>, Path(asset_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let asset = _asset_dependencies(&state)?.files.get_asset(&asset_id).await?;
        let mut responses = _apply_grid_details(&state, vec![_asset_response(&asset, false)]).await?;
        let mut response = responses
            .pop()
            .ok_or_else(|| DomainError::new("internal_error", "Empty response page", Default::default()))?;
        let details = _photo_details(&state)?;
        response.sources = details
            .sources(&asset_id)?
            .iter()
            .map(|source| AssetSourceResponse {
                device_id: source.device_id.clone(),
                device_name: source.device_name.clone(),
                kind: source.kind.to_string(),
                label: source.label.clone(),
                added_at: isoformat(&source.added_at),
            })
            .collect();
        response.previous_version_id = details.previous_version_id(&asset_id)?;
        Ok::<_, DomainError>(response)
    }
    .await;
    respond(result, error(&headers))
}

/// "Editar fecha y hora": sets the capture time (`taken_local` wall time + `offset_min`); the original file is
/// never rewritten. An automatically placed photo moves to its new month folder.
async fn edit_photo_date(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: PhotoDateRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "taken_local"], Some(&body.taken_local), 26) {
        return response;
    }
    let result = async {
        let asset = _product_dependencies(&state)
            .photos
            .edit_date(&EditPhotoDateCommand {
                asset_id,
                taken_local: body.taken_local,
                offset_min: body.offset_min,
            })
            .await?;
        _with_local_state(&state, &asset).await
    }
    .await;
    respond(result, error(&headers))
}

/// Display-only rotation override (synced, no re-encode); accumulates modulo 360.
async fn rotate_photo(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: PhotoRotateRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(degrees) = _degrees(&body.degrees) else {
        return invalid(
            "literal_error",
            &["body", "degrees"],
            "Input should be 90, -90 or 180",
            body.degrees.clone(),
        );
    };
    let result = async {
        let asset = _product_dependencies(&state).photos.rotate(&asset_id, degrees).await?;
        _with_local_state(&state, &asset).await
    }
    .await;
    respond(result, error(&headers))
}

async fn set_photo_favorite(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: FavoriteRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        let dependencies = _product_dependencies(&state);
        let Some(mut asset) = dependencies.assets.get(&asset_id).await? else {
            return Err(DomainError::asset_not_found(&asset_id));
        };
        if asset.favorite != body.favorite {
            asset = dependencies.photos.toggle_favorite(&asset_id).await?;
        }
        _with_local_state(&state, &asset).await
    }
    .await;
    respond(result, error(&headers))
}

/// `Literal[90, -90, 180]`: an integer (or an integral number) among those.
fn _degrees(value: &Value) -> Option<i64> {
    let degrees = value
        .as_i64()
        .or_else(|| value.as_f64().filter(|number| number.fract() == 0.0).map(|n| n as i64))?;
    matches!(degrees, 90 | -90 | 180).then_some(degrees)
}

fn literal_error(loc: &[&str], allowed: &[&str], input: Value) -> Response {
    let quoted: Vec<String> = allowed.iter().map(|item| format!("'{item}'")).collect();
    let expected = match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    };
    invalid("literal_error", loc, &format!("Input should be {expected}"), input)
}

async fn _with_local_state(state: &AppState, asset: &Asset) -> Result<AssetResponse, DomainError> {
    _apply_local_state(state, _asset_response(asset, false)).await
}

fn _timeline_group_response(found: &HashMap<String, Asset>, group: &TimelineGroup) -> PhotoTimelineGroupResponse {
    PhotoTimelineGroupResponse {
        date: group.day.format("%Y-%m-%d").to_string(),
        assets: group
            .asset_ids
            .iter()
            .filter_map(|asset_id| found.get(asset_id))
            .map(|asset| _asset_response(asset, false))
            .collect(),
    }
}

fn _memory_response(day: &MemoryDay) -> PhotoMemoryResponse {
    PhotoMemoryResponse {
        years_ago: day.years_ago,
        day: day.day.clone(),
        count: day.count,
        cover_asset_id: day.cover_asset_id.clone(),
        cursor: day.cursor.clone(),
    }
}

/// The album a request read or changed, with who added it.
async fn _album_reply(state: &AppState, album: Result<Album, DomainError>) -> Result<AlbumResponse, DomainError> {
    _attributed(state, _album_response(&album?)).await
}

pub fn _album_response(album: &Album) -> AlbumResponse {
    let mut asset_ids: Vec<String> = album.asset_ids.iter().cloned().collect();
    asset_ids.sort();
    AlbumResponse {
        id: album.id.clone(),
        space_id: album.space_id.clone(),
        title: album.title.clone(),
        asset_ids,
        created_at: isoformat(&album.created_at),
        updated_at: isoformat(&album.updated_at),
        deleted_at: iso_opt(album.deleted_at.as_ref()),
        cover_asset_id: album.cover_asset_id.clone(),
        added_by: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn rotation_accepts_only_quarter_turns() {
        assert_eq!(_degrees(&json!(90)), Some(90));
        assert_eq!(_degrees(&json!(-90)), Some(-90));
        assert_eq!(_degrees(&json!(180)), Some(180));
        assert_eq!(_degrees(&json!(270)), None);
        assert_eq!(_degrees(&json!("90")), None);
    }

    #[test]
    fn album_patch_tracks_cover_clearing() {
        let clear: AlbumPatchRequest = serde_json::from_str(r#"{"cover_asset_id":null}"#).unwrap();
        assert_eq!(clear.cover_asset_id, Some(None));
        assert_eq!(clear.title, None);
        let rename: AlbumPatchRequest = serde_json::from_str(r#"{"title":"Trip"}"#).unwrap();
        assert_eq!(rename.cover_asset_id, None);
    }

    #[test]
    fn selection_defaults_to_all() {
        let body: PhotoSelectionRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(body.filter, "all");
        assert!(body.asset_ids.is_empty());
    }

    #[test]
    fn album_response_sorts_members() {
        let now = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap();
        let album = Album {
            id: "a1".to_owned(),
            title: "Trip".to_owned(),
            asset_ids: ["b", "a"].iter().map(|id| id.to_string()).collect(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
            cover_asset_id: None,
            space_id: PERSONAL_SPACE_ID.to_owned(),
        };
        let response = _album_response(&album);
        assert_eq!(response.asset_ids, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(response.space_id, "personal");
        assert_eq!(response.created_at, "2026-03-04T05:06:07+00:00");
    }
}
