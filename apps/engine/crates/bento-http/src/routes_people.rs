//! People found in photos (`docs/api/people-contract.md`): the list, one person's photos, the corrections (name,
//! hide, merge, "not this person"), the faces of one photo, progress, the switch and "delete everything".

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use bento_application::people::{PeopleStatus, parse_face_keys};
use bento_domain::errors::DomainError;
use bento_ports::people::{AssetFace, GroupSummary};

use crate::main_module::AppState;
use crate::routes_common::{
    _apply_grid_details, _asset_response, _domain_error_response, _product_dependencies, _safe_limit, AssetResponse,
};
use crate::routes_system::support::{check_max_items, check_max_length, parse_body, parse_query, respond};

/// Most faces one correction names.
const MAX_FACES_PER_REQUEST: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceBoxResponse {
    pub asset_id: String,
    pub idx: u32,
    /// `[x, y, w, h]`, fractions of the photo as it is shown (its preview).
    #[serde(rename = "box")]
    pub bbox: [f32; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonResponse {
    /// A person id, or the `grp_…` id of a group nobody named yet.
    pub id: String,
    pub name: Option<String>,
    pub named: bool,
    pub hidden: bool,
    pub face_count: i64,
    pub photo_count: i64,
    pub cover: Option<FaceBoxResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeopleStatusResponse {
    pub enabled: bool,
    /// The face addon is installed here (only desktops analyze photos).
    pub analyzer_available: bool,
    pub photos: i64,
    pub analyzed: i64,
    pub faces: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeopleListResponse {
    pub items: Vec<PersonResponse>,
    pub status: PeopleStatusResponse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonPhotosResponse {
    pub items: Vec<AssetResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoFaceResponse {
    pub idx: u32,
    #[serde(rename = "box")]
    pub bbox: [f32; 4],
    /// Too small or unclear to group.
    pub small: bool,
    /// The person or group the face is in (`null` for small faces).
    pub person_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoFacesResponse {
    pub items: Vec<PhotoFaceResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeopleDeletedResponse {
    pub photos: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ListParams {
    hidden: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PhotosParams {
    cursor: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct PersonPatchRequest {
    name: Option<String>,
    hidden: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
struct MergeRequest {
    into: String,
}

#[derive(Debug, Clone, Deserialize)]
struct FacesRequest {
    /// `asset_id:idx` keys.
    faces: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PeopleSettingsRequest {
    enabled: bool,
}

fn error(headers: &HeaderMap) -> impl FnOnce(&DomainError) -> Response + '_ {
    move |error| _domain_error_response(headers, error)
}

fn person_response(group: GroupSummary) -> PersonResponse {
    PersonResponse {
        named: group.name.is_some(),
        id: group.id,
        name: group.name,
        hidden: group.hidden,
        face_count: group.face_count,
        photo_count: group.photo_count,
        cover: group.cover.map(|cover| FaceBoxResponse {
            asset_id: cover.asset_id,
            idx: cover.idx,
            bbox: cover.bbox,
        }),
    }
}

fn status_response(status: PeopleStatus) -> PeopleStatusResponse {
    PeopleStatusResponse {
        enabled: status.enabled,
        analyzer_available: status.analyzer_available,
        photos: status.counts.photos,
        analyzed: status.counts.analyzed,
        faces: status.counts.faces,
    }
}

fn face_response(face: AssetFace) -> PhotoFaceResponse {
    PhotoFaceResponse {
        idx: face.idx,
        bbox: face.bbox,
        small: face.small,
        person_id: face.person_id.or(face.group_id),
        name: face.name,
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/people", get(list_people).delete(delete_people))
        .route("/people/status", get(people_status).put(set_people_enabled))
        .route("/people/{id}", get(person_detail).patch(update_person))
        .route("/people/{id}/photos", get(person_photos))
        .route("/people/{id}/merge", post(merge_person))
        .route("/people/{id}/unmerge", post(unmerge_person))
        .route("/people/{id}/faces/remove", post(remove_faces))
        .route("/people/{id}/faces/restore", post(restore_faces))
        .route("/photos/{asset_id}/faces", get(photo_faces))
}

/// Named people (alphabetical), then unnamed groups of at least three faces (largest first). `hidden=true` adds
/// the hidden ones.
async fn list_people(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: ListParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let people = state.services.people.clone();
    let result = async {
        let items = people.list(params.hidden.unwrap_or(false)).await?;
        Ok::<_, DomainError>(PeopleListResponse {
            items: items.into_iter().map(person_response).collect(),
            status: status_response(people.status().await?),
        })
    }
    .await;
    respond(result, error(&headers))
}

async fn people_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = state.services.people.status().await.map(status_response);
    respond(result, error(&headers))
}

/// Turns People on or off on this device (off: no analysis; nothing is deleted).
async fn set_people_enabled(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: PeopleSettingsRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let people = state.services.people.clone();
    let result = async {
        people.set_enabled(body.enabled).await?;
        people.status().await.map(status_response)
    }
    .await;
    respond(result, error(&headers))
}

/// Deletes every person, face and correction on every device and turns People off here.
async fn delete_people(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = state
        .services
        .people
        .delete_all()
        .await
        .map(|photos| PeopleDeletedResponse { photos });
    respond(result, error(&headers))
}

async fn person_detail(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let result = state.services.people.get(&id).await.map(person_response);
    respond(result, error(&headers))
}

/// `name` names a group (it becomes a person) or renames a person; `hidden` hides or shows it. Answers the person,
/// whose id changes when a group is named.
async fn update_person(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: PersonPatchRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "name"], body.name.as_deref(), 500) {
        return response;
    }
    let people = state.services.people.clone();
    let result = async {
        let mut current = id;
        if let Some(name) = &body.name {
            current = people.rename(&current, name).await?;
        }
        if let Some(hidden) = body.hidden {
            current = people.set_hidden(&current, hidden).await?;
        }
        people.get(&current).await.map(person_response)
    }
    .await;
    respond(result, error(&headers))
}

/// Puts this person or group together with `into`; answers the result (the named side keeps its name).
async fn merge_person(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body: MergeRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let people = state.services.people.clone();
    let result = async {
        let merged = people.merge(&id, &body.into).await?;
        people.get(&merged).await.map(person_response)
    }
    .await;
    respond(result, error(&headers))
}

/// Undoes a merge: the person comes back with the faces that were labelled as them.
async fn unmerge_person(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let people = state.services.people.clone();
    let result = async {
        let restored = people.unmerge(&id).await?;
        people.get(&restored).await.map(person_response)
    }
    .await;
    respond(result, error(&headers))
}

fn face_keys(body: &Bytes) -> Result<Vec<(String, u32)>, Response> {
    let body: FacesRequest = parse_body(body)?;
    check_max_items(&["body", "faces"], &body.faces, MAX_FACES_PER_REQUEST)?;
    Ok(parse_face_keys(&body.faces))
}

/// "Not this person": the faces leave the person or group.
async fn remove_faces(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let faces = match face_keys(&body) {
        Ok(faces) => faces,
        Err(response) => return response,
    };
    let people = state.services.people.clone();
    let result = async {
        people.remove_faces(&id, &faces).await?;
        people.get(&id).await.map(person_response)
    }
    .await;
    respond(result, error(&headers))
}

/// Undoes "not this person".
async fn restore_faces(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let faces = match face_keys(&body) {
        Ok(faces) => faces,
        Err(response) => return response,
    };
    let people = state.services.people.clone();
    let result = async {
        people.restore_faces(&id, &faces).await?;
        people.get(&id).await.map(person_response)
    }
    .await;
    respond(result, error(&headers))
}

/// One person's photos, newest first.
async fn person_photos(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let params: PhotosParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let offset = params
        .cursor
        .as_deref()
        .and_then(|cursor| cursor.parse::<i64>().ok())
        .filter(|offset| *offset >= 0)
        .unwrap_or(0);
    let limit = _safe_limit(params.limit.unwrap_or(100));
    let result = async {
        let ids = state.services.people.photos(&id, offset, limit + 1).await?;
        let more = ids.len() as i64 > limit;
        let ids: Vec<String> = ids.into_iter().take(limit as usize).collect();
        let found = _product_dependencies(&state).assets.get_many(&ids)?;
        let items: Vec<AssetResponse> = ids
            .iter()
            .filter_map(|asset_id| found.get(asset_id))
            .map(|asset| _asset_response(asset, false))
            .collect();
        let items = _apply_grid_details(&state, items).await?;
        Ok::<_, DomainError>(PersonPhotosResponse {
            items,
            next_cursor: more.then(|| (offset + limit).to_string()),
        })
    }
    .await;
    respond(result, error(&headers))
}

/// The faces found in one photo, with the person or group each is in.
async fn photo_faces(State(state): State<AppState>, Path(asset_id): Path<String>, headers: HeaderMap) -> Response {
    let result = state
        .services
        .people
        .asset_faces(&asset_id)
        .await
        .map(|faces| PhotoFacesResponse {
            items: faces.into_iter().map(face_response).collect(),
        });
    respond(result, error(&headers))
}
