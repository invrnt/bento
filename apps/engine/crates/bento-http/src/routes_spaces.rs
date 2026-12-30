//! `/spaces`: shared spaces, their members, invitations and joins, what others did in them, and copies and moves between
//! spaces (`docs/api/shared-spaces-contract.md` §§ 4-8).
//!
//! An invitation link is a secret: only the invitation routes return it (never cached), and no error, log or
//! validation message repeats the one a request carries.

use std::future::Future;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use bento_adapters::spaces::SQLiteSpaceRepository;
use bento_application::spaces::directory::{SpaceChanges, SpaceDirectory};
use bento_application::spaces::lifecycle::SharedSpaces;
use bento_application::spaces::lifecycle::invites::{InviteView, RequestApproval, RequestKeys};
use bento_application::spaces::lifecycle::members::MemberView;
use bento_application::spaces::social::SocialView;
use bento_application::spaces::transfer::{SpaceTransferService, StartTransferCommand, TransferView};
use bento_application::sync::shared::SPACE_KEYS_MISSING_CODE;
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::space_invites::{
    JoinPreview, JoinRow, RepairForecast, SPACE_GRANT_INVALID, SPACES_DISABLED, SpaceOverview, grant_invalid,
    invite_error,
};
use bento_domain::space_news::{DEFAULT_SPACE_NEWS, MAX_SPACE_NEWS, SeenNews, SpaceNews, SpaceNewsMark};
use bento_domain::space_transfer::TransferMode;
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_infrastructure::spaces::SpacesRuntime;

use crate::main_module::AppState;
use crate::qr::{QrMatrix, qr_matrix};
use crate::routes_account;
use crate::routes_common::{
    self, OptionalValidJson, QueryParams, ValidJson, Validate, ValidationIssue, body_loc, check_list_len, isoformat,
    isoformat_opt, ok_json, request_validation_response, respond_with_status,
};
use crate::routes_content::pipeline;
use crate::routes_sync::{_bootstrap, _error, SyncBootstrapResponse, SyncErrorResponse};

/// Ten emojis are shown; a longer list is not one.
const SAFETY_EMOJIS_MAX: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceOwnerResponse {
    pub user_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceUsageResponse {
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceResponse {
    pub id: String,
    pub kind: String,
    pub name: Option<String>,
    pub color: Option<String>,
    pub role: String,
    pub state: String,
    pub owner: Option<SpaceOwnerResponse>,
    pub members_count: i64,
    pub created_at: String,
    pub joined_at: Option<String>,
    pub ended_at: Option<String>,
    pub usage: SpaceUsageResponse,
    pub bootstrap: Option<SyncBootstrapResponse>,
    pub notify: bool,
    pub pending_requests: i64,
    /// Asked for and still under way.
    pub leaving: bool,
    pub deleting: bool,
    pub repairing: bool,
    /// People being removed: not removed yet.
    pub pending_removals: Vec<i64>,
    pub error: Option<SyncErrorResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpacesResponse {
    pub items: Vec<SpaceResponse>,
    pub limit: i64,
    pub can_create: bool,
    /// Whether shared spaces are on; while they are off every other route here answers `spaces_disabled`.
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceMemberResponse {
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    pub role: String,
    pub me: bool,
    pub added_at: String,
    pub removed_at: Option<String>,
    pub left_at: Option<String>,
    pub verified: bool,
    pub safety_emojis: Option<Vec<String>>,
    pub key_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceSocialLikesResponse {
    pub count: usize,
    pub liked_by_me: bool,
    pub user_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceCommentResponse {
    pub id: String,
    pub author_user_id: i64,
    /// When its author wrote it, by their clock.
    pub created_at: Option<String>,
    /// `null` once deleted.
    pub text: Option<String>,
    pub edited: bool,
    pub deleted: bool,
    pub deleted_by_user_id: Option<i64>,
    /// Still only on this device.
    pub pending: bool,
    pub can_edit: bool,
    pub can_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceSocialResponse {
    pub space_id: String,
    pub asset_id: String,
    /// This person.
    pub me_user_id: i64,
    pub likes: SpaceSocialLikesResponse,
    pub comments: Vec<SpaceCommentResponse>,
    /// Active members whose Bento may not show likes and comments yet.
    pub not_reading_user_ids: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceLikeRequest {
    pub liked: bool,
}

impl Validate for SpaceLikeRequest {}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceCommentRequest {
    pub text: String,
}

impl Validate for SpaceCommentRequest {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceMembersResponse {
    pub items: Vec<SpaceMemberResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceMemberRemovalResponse {
    pub member: SpaceMemberResponse,
    pub telegram_removed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceInviteRequestResponse {
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    /// `None` when Telegram was not asked (someone who is in the channels already).
    pub is_contact: Option<bool>,
    pub requested_at: String,
    pub state: String,
}

/// The exact key a request comes with and what to compare it by.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceRequestKeysResponse {
    pub user_id: i64,
    pub sign_pub: String,
    pub safety_emojis: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceInviteApprovedResponse {
    pub user_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceInviteOutcomeResponse {
    pub result: String,
    pub user_id: Option<i64>,
    pub readmission: bool,
    pub finished_at: Option<String>,
}

/// Carries the link: not `Debug`.
#[derive(Clone, PartialEq, Serialize)]
pub struct SpaceInviteResponse {
    pub id: String,
    pub space_id: String,
    pub state: String,
    pub created_at: String,
    pub expires_at: String,
    pub link: Option<String>,
    pub web_link: Option<String>,
    pub qr: Option<QrMatrix>,
    pub requests: Vec<SpaceInviteRequestResponse>,
    pub readmissions: Vec<SpaceRequestKeysResponse>,
    pub introduced: Vec<SpaceRequestKeysResponse>,
    pub approved: Option<SpaceInviteApprovedResponse>,
    /// How it ended; `None` while it is open or approved.
    pub outcome: Option<SpaceInviteOutcomeResponse>,
}

#[derive(Clone, PartialEq, Serialize)]
pub struct SpaceInvitesResponse {
    pub items: Vec<SpaceInviteResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JoinSpaceResponse {
    pub name: String,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JoinOwnerResponse {
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceJoinPreviewResponse {
    pub space_id: String,
    pub space: JoinSpaceResponse,
    pub owner: JoinOwnerResponse,
    pub expires_at: String,
    pub already_member: bool,
    pub can_join: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceJoinResponse {
    pub id: String,
    pub state: String,
    pub space_id: String,
    pub space: JoinSpaceResponse,
    pub owner: JoinOwnerResponse,
    pub created_at: String,
    pub expires_at: String,
    /// What to compare with the organizer's screen; empty once the join needs its keys no more.
    pub safety_emojis: Vec<String>,
    /// This account was already in the space when it asked: while `joining`, the keys wait for the organizer to
    /// compare the emojis.
    pub readmission: bool,
    pub error: Option<SyncErrorResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceJoinsResponse {
    pub items: Vec<SpaceJoinResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceDeletedResponse {
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceLeftResponse {
    pub left: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceDismissedResponse {
    pub dismissed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceCreateRequest {
    pub name: String,
    pub color: String,
    /// The client's own id of this creation: asking again with it answers with the same space.
    #[serde(default)]
    pub creation_id: Option<String>,
}

impl Validate for SpaceCreateRequest {}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SpaceUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub notify: Option<bool>,
}

impl Validate for SpaceUpdateRequest {}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceDeleteRequest {
    pub confirm_name: String,
}

impl Validate for SpaceDeleteRequest {}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SpaceLeaveRequest {
    #[serde(default)]
    pub discard_pending: bool,
}

impl Validate for SpaceLeaveRequest {}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceVerifyRequest {
    pub verified: bool,
    /// The emojis that were on the screen.
    #[serde(default)]
    pub safety_emojis: Option<Vec<String>>,
}

impl Validate for SpaceVerifyRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if let Some(emojis) = &self.safety_emojis {
            check_list_len(
                issues,
                "safety_emojis",
                emojis.len(),
                None,
                Some(SAFETY_EMOJIS_MAX),
                || serde_json::Value::Null,
            );
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceApproveRequest {
    pub user_id: i64,
    #[serde(default)]
    pub sign_pub: Option<String>,
    #[serde(default)]
    pub emojis_match: bool,
}

impl Validate for SpaceApproveRequest {}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceRejectRequest {
    pub user_id: i64,
}

impl Validate for SpaceRejectRequest {}

/// Carries the link: not `Debug`.
#[derive(Clone, Deserialize)]
pub struct SpaceLinkRequest {
    pub link: String,
}

impl Validate for SpaceLinkRequest {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceEventUserResponse {
    pub user_id: i64,
    /// `None` until the member's name arrives.
    pub name: Option<String>,
}

/// What a client needs to show and open an item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceEventItemResponse {
    pub asset_id: String,
    pub kind: String,
    pub name: String,
    pub folder_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceEventResponse {
    pub id: String,
    pub user: SpaceEventUserResponse,
    pub kind: String,
    pub count: i64,
    /// Of `count`, the photos and videos.
    pub media_count: i64,
    /// `YYYY-MM-DD`, in this device's time zone.
    pub day: String,
    pub last_at: String,
    pub sample_asset_ids: Vec<String>,
    /// The same items as `sample_asset_ids`, in the same order.
    pub samples: Vec<SpaceEventItemResponse>,
    pub seen: bool,
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceEventsResponse {
    pub items: Vec<SpaceEventResponse>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceEventAckItem {
    pub id: String,
    pub count: i64,
    pub last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceEventsAckRequest {
    pub mark: SpaceNewsMark,
    pub items: Vec<SpaceEventAckItem>,
}

impl Validate for SpaceEventsAckRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(issues, "items", self.items.len(), None, Some(MAX_SPACE_NEWS), || {
            serde_json::Value::Null
        });
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpaceTransferRequest {
    /// Of `POST /photos/selection`, instead of `asset_ids`.
    #[serde(default)]
    pub selection_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub folder_ids: Vec<String>,
    pub target_space_id: String,
    #[serde(default)]
    pub target_folder_id: Option<String>,
    #[serde(default)]
    pub target_album_id: Option<String>,
    pub mode: TransferMode,
}

impl Validate for SpaceTransferRequest {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceTransferStartResponse {
    pub transfer_id: String,
    pub accepted: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceTransferFailureResponse {
    pub asset_id: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceTransferResponse {
    pub id: String,
    pub mode: String,
    pub state: String,
    pub total: i64,
    /// Finished items; for a move, those whose original is in the trash.
    pub done: i64,
    pub failed: i64,
    /// Items whose copy is in the target space, `done` ones included.
    pub copied: i64,
    pub cancelled: i64,
    pub source_space_id: String,
    pub target_space_id: String,
    pub target_album_id: Option<String>,
    pub failures: Vec<SpaceTransferFailureResponse>,
    pub undoable: bool,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub undone_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpaceTransfersResponse {
    pub items: Vec<SpaceTransferResponse>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/spaces", get(list_spaces).post(create_space))
        .route("/spaces/joins/preview", post(preview_join))
        .route("/spaces/joins", get(list_joins).post(start_join))
        .route("/spaces/joins/{join_id}", get(join_detail).delete(cancel_join))
        .route(
            "/spaces/{space_id}",
            get(space_detail).patch(update_space).delete(delete_space),
        )
        .route("/spaces/transfer", post(start_transfer))
        .route("/spaces/transfers", get(list_transfers))
        .route(
            "/spaces/transfers/{transfer_id}",
            get(transfer_detail).delete(cancel_transfer),
        )
        .route("/spaces/transfers/{transfer_id}/undo", post(undo_transfer))
        .route("/spaces/{space_id}/events", get(list_events))
        .route("/spaces/{space_id}/events/ack", post(ack_events))
        .route("/spaces/{space_id}/leave", post(leave_space))
        .route("/spaces/{space_id}/dismiss", post(dismiss_space))
        .route("/spaces/{space_id}/repair", post(repair_space))
        .route("/spaces/{space_id}/assets/{asset_id}/social", get(asset_social))
        .route("/spaces/{space_id}/assets/{asset_id}/like", put(set_like))
        .route("/spaces/{space_id}/assets/{asset_id}/comments", post(add_comment))
        .route(
            "/spaces/{space_id}/comments/{comment_id}",
            patch(edit_comment).delete(delete_comment),
        )
        .route("/spaces/{space_id}/members", get(list_members))
        .route("/spaces/{space_id}/members/{user_id}", delete(remove_member))
        .route("/spaces/{space_id}/members/{user_id}/avatar", get(member_avatar))
        .route("/spaces/{space_id}/members/{user_id}/verify", post(verify_member))
        .route("/spaces/{space_id}/invites", get(list_invites).post(create_invite))
        .route(
            "/spaces/{space_id}/invites/{invite_id}",
            get(invite_detail).delete(revoke_invite),
        )
        .route("/spaces/{space_id}/invites/{invite_id}/approve", post(approve_request))
        .route("/spaces/{space_id}/invites/{invite_id}/reject", post(reject_request))
}

// Spaces ------------------------------------------------------------------------------------------------------

pub async fn list_spaces(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let shared = state.services.shared_spaces()?;
        let listing = _directory(&state, shared.as_deref()).list().await?;
        Ok(SpacesResponse {
            items: listing.items.iter().map(_space_response).collect(),
            limit: listing.limit,
            can_create: listing.can_create,
            enabled: listing.enabled,
        })
    }
    .await;
    _respond(&headers, result)
}

pub async fn create_space(
    Spaces(runtime): Spaces,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceCreateRequest>,
) -> Response {
    let result = async {
        let info = _carry_out(&runtime, move |spaces| async move {
            spaces
                .create(&body.name, &body.color, body.creation_id.as_deref())
                .await
        })
        .await?;
        _space(&state, &runtime, &info.space_id).await
    }
    .await;
    _respond(&headers, result)
}

pub async fn space_detail(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { _space(&state, &runtime, &space_id).await }.await;
    _respond(&headers, result)
}

pub async fn update_space(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceUpdateRequest>,
) -> Response {
    let result = async {
        let changes = SpaceChanges {
            name: body.name,
            color: body.color,
            notify: body.notify,
        };
        let id = space_id.clone();
        _carry_out(
            &runtime,
            move |spaces| async move { spaces.change(&id, &changes).await },
        )
        .await?;
        _space(&state, &runtime, &space_id).await
    }
    .await;
    _respond(&headers, result)
}

pub async fn delete_space(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceDeleteRequest>,
) -> Response {
    let result = async {
        _carry_out(&runtime, move |spaces| async move {
            spaces.delete(&space_id, &body.confirm_name).await
        })
        .await?;
        Ok(SpaceDeletedResponse { deleted: true })
    }
    .await;
    _respond(&headers, result)
}

pub async fn leave_space(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    headers: HeaderMap,
    OptionalValidJson(body): OptionalValidJson<SpaceLeaveRequest>,
) -> Response {
    let discard_pending = body.unwrap_or_default().discard_pending;
    let result = async {
        _carry_out(&runtime, move |spaces| async move {
            spaces.leave(&space_id, discard_pending).await
        })
        .await?;
        Ok(SpaceLeftResponse { left: true })
    }
    .await;
    _respond(&headers, result)
}

pub async fn dismiss_space(Spaces(runtime): Spaces, Path(space_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        _carry_out(&runtime, move |spaces| async move { spaces.dismiss(&space_id).await }).await?;
        Ok(SpaceDismissedResponse { dismissed: true })
    }
    .await;
    _respond(&headers, result)
}

pub async fn repair_space(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let id = space_id.clone();
        _carry_out(&runtime, move |spaces| async move { spaces.repair_access(&id).await }).await?;
        _space(&state, &runtime, &space_id).await
    }
    .await;
    _respond(&headers, result)
}

// Likes and comments --------------------------------------------------------------------------------------------

fn _hlc_time(hlc: &str) -> Option<String> {
    let hlc = bento_domain::sync::Hlc::parse(hlc).ok()?;
    chrono::DateTime::from_timestamp_millis(hlc.physical_ms).map(|at| bento_domain::vault::isoformat(&at))
}

fn _social_response(view: &SocialView) -> SpaceSocialResponse {
    SpaceSocialResponse {
        space_id: view.space_id.clone(),
        asset_id: view.asset_id.clone(),
        me_user_id: view.me,
        likes: SpaceSocialLikesResponse {
            count: view.likes.len(),
            liked_by_me: view.likes.contains(&view.me),
            user_ids: view.likes.clone(),
        },
        comments: view
            .comments
            .iter()
            .map(|comment| SpaceCommentResponse {
                id: comment.id.clone(),
                author_user_id: comment.author_user_id,
                created_at: _hlc_time(&comment.created_hlc),
                text: comment.text.clone(),
                edited: comment.edited,
                deleted: comment.is_deleted(),
                deleted_by_user_id: comment.deleted_by_user_id,
                pending: comment.message_id.is_none(),
                can_edit: view.may_edit(comment),
                can_delete: view.may_delete(comment),
            })
            .collect(),
        not_reading_user_ids: view.not_reading.clone(),
    }
}

pub async fn asset_social(
    Spaces(runtime): Spaces,
    Path((space_id, asset_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = runtime.social_actions.view(&space_id, &asset_id).await;
    _respond(&headers, result.map(|view| _social_response(&view)))
}

pub async fn set_like(
    Spaces(runtime): Spaces,
    Path((space_id, asset_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceLikeRequest>,
) -> Response {
    let result = runtime.social_actions.set_like(&space_id, &asset_id, body.liked).await;
    _respond(&headers, result.map(|view| _social_response(&view)))
}

pub async fn add_comment(
    Spaces(runtime): Spaces,
    Path((space_id, asset_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceCommentRequest>,
) -> Response {
    let result = runtime
        .social_actions
        .add_comment(&space_id, &asset_id, &body.text)
        .await;
    _respond(&headers, result.map(|view| _social_response(&view)))
}

pub async fn edit_comment(
    Spaces(runtime): Spaces,
    Path((space_id, comment_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceCommentRequest>,
) -> Response {
    let result = runtime
        .social_actions
        .edit_comment(&space_id, &comment_id, &body.text)
        .await;
    _respond(&headers, result.map(|view| _social_response(&view)))
}

pub async fn delete_comment(
    Spaces(runtime): Spaces,
    Path((space_id, comment_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = runtime.social_actions.delete_comment(&space_id, &comment_id).await;
    _respond(&headers, result.map(|view| _social_response(&view)))
}

// Members -----------------------------------------------------------------------------------------------------

pub async fn list_members(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    query: QueryParams,
    headers: HeaderMap,
) -> Response {
    let include_former = match query.boolean("include_former", false) {
        Ok(include_former) => include_former,
        Err(issue) => return request_validation_response(&[issue]),
    };
    let result = async {
        let people = runtime.spaces.people(&space_id, include_former).await?;
        Ok(SpaceMembersResponse {
            items: people.iter().map(_member_response).collect(),
        })
    }
    .await;
    _respond(&headers, result)
}

pub async fn remove_member(
    Spaces(runtime): Spaces,
    Path((space_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let user_id = _user_id(&user_id)?;
        let (telegram_removed, member) = _carry_out(&runtime, move |spaces| async move {
            let telegram_removed = spaces.remove_member(&space_id, user_id).await?;
            Ok((telegram_removed, spaces.person(&space_id, user_id).await?))
        })
        .await?;
        Ok(SpaceMemberRemovalResponse {
            member: _member_response(&member),
            telegram_removed,
        })
    }
    .await;
    _respond(&headers, result)
}

pub async fn member_avatar(
    Spaces(runtime): Spaces,
    Path((space_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let photo = async {
        let user_id = _user_id(&user_id)?;
        let photo = runtime.spaces.member_photo(&space_id, user_id).await?;
        photo
            .filter(|jpeg| !jpeg.is_empty())
            .ok_or_else(|| DomainError::simple("avatar_not_found", "This person has no profile photo"))
    }
    .await;
    match photo {
        Ok(jpeg) => {
            let mut response = Response::new(Body::from(jpeg));
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
            response
        }
        Err(error) => _error_response(&headers, &error),
    }
}

pub async fn verify_member(
    Spaces(runtime): Spaces,
    Path((space_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceVerifyRequest>,
) -> Response {
    let result = async {
        let user_id = _user_id(&user_id)?;
        let member = runtime
            .spaces
            .verify_member(&space_id, user_id, body.verified, body.safety_emojis.as_deref())
            .await?;
        Ok(_member_response(&member))
    }
    .await;
    _respond(&headers, result)
}

// Invitations -------------------------------------------------------------------------------------------------

pub async fn create_invite(Spaces(runtime): Spaces, Path(space_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let invite = _carry_out(
            &runtime,
            move |spaces| async move { spaces.create_invite(&space_id).await },
        )
        .await?;
        Ok(_invite_response(&invite))
    }
    .await;
    _respond(&headers, result)
}

pub async fn list_invites(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    query: QueryParams,
    headers: HeaderMap,
) -> Response {
    let include_finished = match query.boolean("include_finished", false) {
        Ok(include_finished) => include_finished,
        Err(issue) => return request_validation_response(&[issue]),
    };
    let result = async {
        let invites = if include_finished {
            runtime.spaces.recent_invites(&space_id).await?
        } else {
            runtime.spaces.invites(&space_id).await?
        };
        Ok(SpaceInvitesResponse {
            items: invites.iter().map(_invite_response).collect(),
        })
    }
    .await;
    _respond(&headers, result)
}

pub async fn invite_detail(
    Spaces(runtime): Spaces,
    Path((space_id, invite_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let invite = runtime.spaces.invite(&space_id, &invite_id).await?;
        Ok(_invite_response(&invite))
    }
    .await;
    _respond(&headers, result)
}

pub async fn revoke_invite(
    Spaces(runtime): Spaces,
    Path((space_id, invite_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let invite = _carry_out(&runtime, move |spaces| async move {
            spaces.revoke_invite(&space_id, &invite_id).await
        })
        .await?;
        Ok(_invite_response(&invite))
    }
    .await;
    _respond(&headers, result)
}

pub async fn approve_request(
    Spaces(runtime): Spaces,
    Path((space_id, invite_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceApproveRequest>,
) -> Response {
    let result = async {
        let sign_pub = body
            .sign_pub
            .as_deref()
            .map(|value| {
                b64url_decode(value).map_err(|_| {
                    let mut details = Map::new();
                    details.insert("field".into(), "sign_pub".into());
                    DomainError::validation_failed("sign_pub is not base64url", details)
                })
            })
            .transpose()?;
        let approval = RequestApproval {
            user_id: body.user_id,
            sign_pub,
            emojis_match: body.emojis_match,
        };
        let invite = _carry_out(&runtime, move |spaces| async move {
            spaces.approve_request(&space_id, &invite_id, &approval).await
        })
        .await?;
        Ok(_invite_response(&invite))
    }
    .await;
    _respond(&headers, result)
}

pub async fn reject_request(
    Spaces(runtime): Spaces,
    Path((space_id, invite_id)): Path<(String, String)>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceRejectRequest>,
) -> Response {
    let result = async {
        let invite = _carry_out(&runtime, move |spaces| async move {
            spaces.reject_request(&space_id, &invite_id, body.user_id).await
        })
        .await?;
        Ok(_invite_response(&invite))
    }
    .await;
    _respond(&headers, result)
}

// Joins -------------------------------------------------------------------------------------------------------

pub async fn preview_join(
    Spaces(runtime): Spaces,
    headers: HeaderMap,
    body: Result<ValidJson<SpaceLinkRequest>, Response>,
) -> Response {
    let result = async {
        let Ok(ValidJson(body)) = body else {
            return Ok(None);
        };
        runtime.spaces.preview_join(&body.link).await.map(Some)
    }
    .await;
    match result {
        Ok(Some(preview)) => _respond(&headers, Ok(_preview_response(&preview))),
        Ok(None) => _missing_link(),
        Err(error) => _error_response(&headers, &error),
    }
}

pub async fn start_join(
    Spaces(runtime): Spaces,
    headers: HeaderMap,
    body: Result<ValidJson<SpaceLinkRequest>, Response>,
) -> Response {
    let result = async {
        let Ok(ValidJson(body)) = body else {
            return Ok(None);
        };
        let join = _carry_out(&runtime, move |spaces| async move { spaces.join(&body.link).await }).await?;
        _join_response(&runtime.spaces, &join).await.map(Some)
    }
    .await;
    match result {
        Ok(Some(join)) => _respond(&headers, Ok(join)),
        Ok(None) => _missing_link(),
        Err(error) => _error_response(&headers, &error),
    }
}

pub async fn list_joins(Spaces(runtime): Spaces, headers: HeaderMap) -> Response {
    let result = async {
        let mut items = Vec::new();
        for join in runtime.spaces.joins().await? {
            items.push(_join_response(&runtime.spaces, &join).await?);
        }
        Ok(SpaceJoinsResponse { items })
    }
    .await;
    _respond(&headers, result)
}

pub async fn join_detail(Spaces(runtime): Spaces, Path(join_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let join = runtime.spaces.join_status(&join_id).await?;
        _join_response(&runtime.spaces, &join).await
    }
    .await;
    _respond(&headers, result)
}

pub async fn cancel_join(Spaces(runtime): Spaces, Path(join_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let join = _carry_out(
            &runtime,
            move |spaces| async move { spaces.cancel_join(&join_id).await },
        )
        .await?;
        _join_response(&runtime.spaces, &join).await
    }
    .await;
    _respond(&headers, result)
}

// What others did ---------------------------------------------------------------------------------------------

pub async fn list_events(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    query: QueryParams,
    headers: HeaderMap,
) -> Response {
    let limit = match query.bounded_integer("limit", DEFAULT_SPACE_NEWS as i64, Some(1), Some(MAX_SPACE_NEWS as i64)) {
        Ok(limit) => limit as usize,
        Err(issue) => return request_validation_response(&[issue]),
    };
    let result = async { _events(&runtime, &space_id, limit).await }.await;
    _respond(&headers, result)
}

pub async fn ack_events(
    Spaces(runtime): Spaces,
    Path(space_id): Path<String>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceEventsAckRequest>,
) -> Response {
    let result = async {
        let entries: Vec<SeenNews> = body
            .items
            .into_iter()
            .map(|item| SeenNews {
                id: item.id,
                count: item.count,
                last_at: item.last_at,
            })
            .collect();
        runtime.spaces.mark_events(&space_id, body.mark, &entries).await?;
        _events(&runtime, &space_id, DEFAULT_SPACE_NEWS).await
    }
    .await;
    _respond(&headers, result)
}

async fn _events(runtime: &SpacesRuntime, space_id: &str, limit: usize) -> Result<SpaceEventsResponse, DomainError> {
    let news = runtime.spaces.events(space_id, limit).await?;
    Ok(SpaceEventsResponse {
        items: news.into_iter().map(_event_response).collect(),
    })
}

// Copies and moves --------------------------------------------------------------------------------------------

pub async fn start_transfer(
    Spaces(_): Spaces,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<SpaceTransferRequest>,
) -> Response {
    let command = StartTransferCommand {
        selection_id: body.selection_id,
        asset_ids: body.asset_ids,
        folder_ids: body.folder_ids,
        target_space_id: body.target_space_id,
        target_folder_id: body.target_folder_id,
        target_album_id: body.target_album_id,
        mode: body.mode,
    };
    let result = _transfer(&state, move |transfers| async move { transfers.start(command).await })
        .await
        .map(|started| SpaceTransferStartResponse {
            transfer_id: started.transfer_id,
            accepted: started.accepted,
        });
    respond_with_status(StatusCode::ACCEPTED, &headers, result, _error_response)
}

pub async fn list_transfers(Spaces(_): Spaces, State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = _transfer(&state, |transfers| async move { transfers.list().await }).await;
    _respond(
        &headers,
        result.map(|views| SpaceTransfersResponse {
            items: views.into_iter().map(_transfer_response).collect(),
        }),
    )
}

pub async fn transfer_detail(
    Spaces(_): Spaces,
    Path(transfer_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = _transfer(
        &state,
        move |transfers| async move { transfers.get(&transfer_id).await },
    )
    .await;
    _respond(&headers, result.map(_transfer_response))
}

pub async fn cancel_transfer(
    Spaces(_): Spaces,
    Path(transfer_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = _transfer(
        &state,
        move |transfers| async move { transfers.cancel(&transfer_id).await },
    )
    .await;
    _respond(&headers, result.map(_transfer_response))
}

pub async fn undo_transfer(
    Spaces(_): Spaces,
    Path(transfer_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = _transfer(
        &state,
        move |transfers| async move { transfers.undo(&transfer_id).await },
    )
    .await;
    _respond(&headers, result.map(_transfer_response))
}

/// On its own task, as `_carry_out`: a client that stops waiting does not cut it in half.
async fn _transfer<T, F, Fut>(state: &AppState, work: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce(Arc<SpaceTransferService>) -> Fut,
    Fut: Future<Output = Result<T, DomainError>> + Send + 'static,
{
    let work = work(pipeline(state)?.transfers.clone());
    tokio::spawn(work)
        .await
        .map_err(|_| DomainError::storage_unavailable("space_transfer"))?
}

// Helpers -----------------------------------------------------------------------------------------------------

/// The shared spaces of this process; answers `spaces_disabled` without them. First argument of every handler but the
/// listing, so nothing else of the request is looked at before.
pub struct Spaces(Arc<SpacesRuntime>);

impl FromRequestParts<AppState> for Spaces {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let shared = state.services.shared_spaces();
        shared
            .and_then(|runtime| runtime.ok_or_else(|| invite_error(SPACES_DISABLED)))
            .map(Self)
            .map_err(|error| _error_response(&parts.headers, &error))
    }
}

fn _directory(state: &AppState, shared: Option<&SpacesRuntime>) -> SpaceDirectory {
    SpaceDirectory::new(
        Arc::new(SQLiteSpaceRepository::new(state.services.database.clone())),
        Some(state.services.sync_status_provider.clone()),
        shared.map(|runtime| runtime.spaces.clone()),
    )
}

async fn _space(state: &AppState, runtime: &SpacesRuntime, space_id: &str) -> Result<SpaceResponse, DomainError> {
    let overview = _directory(state, Some(runtime)).space(space_id).await?;
    Ok(_space_response(&overview))
}

/// Runs a change on its own task, so a client that stops waiting does not cut it in half, and wakes the worker's
/// supervisor for the rest of it.
async fn _carry_out<T, F, Fut>(runtime: &Arc<SpacesRuntime>, change: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce(Arc<SharedSpaces>) -> Fut,
    Fut: Future<Output = Result<T, DomainError>> + Send + 'static,
{
    let work = change(runtime.spaces.clone());
    let wake = runtime.wake.clone();
    let task = tokio::spawn(async move {
        let result = work.await;
        // Also after a failure: what was written down before it is finished by the reconciler.
        wake.notify_one();
        result
    });
    task.await.map_err(|_| DomainError::storage_unavailable("spaces"))?
}

fn _user_id(value: &str) -> Result<i64, DomainError> {
    value
        .parse()
        .map_err(|_| DomainError::simple("space_member_not_found", "Member not found"))
}

fn _missing_link() -> Response {
    request_validation_response(&[ValidationIssue::missing(body_loc("link"))])
}

fn _respond<T: Serialize>(headers: &HeaderMap, result: Result<T, DomainError>) -> Response {
    match result {
        Ok(value) => {
            let mut response = ok_json(&value);
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(error) => _error_response(headers, &error),
    }
}

/// Space codes by the shared mapping; what Telegram and the personal vault answer, as in the account routes.
pub fn _error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    let mut response = if routes_common::_status_code(error) == StatusCode::BAD_REQUEST {
        routes_account::domain_error_response(headers, error)
    } else {
        routes_common::_domain_error_response(headers, error)
    };
    if let Some(limit) = bento_domain::telemetry::SpaceLimit::from_error_code(&error.code) {
        response
            .extensions_mut()
            .insert(crate::routes_telemetry::SpaceLimitSignal(limit));
    }
    response
}

pub fn _space_response(space: &SpaceOverview) -> SpaceResponse {
    SpaceResponse {
        id: space.info.space_id.clone(),
        kind: space.info.kind.as_str().to_string(),
        name: space.info.name.clone(),
        color: space.info.color.clone(),
        role: space.info.role.as_str().to_string(),
        state: space.info.state.as_str().to_string(),
        owner: space.owner_user_id.map(|user_id| SpaceOwnerResponse {
            user_id,
            name: space.owner_name.clone().unwrap_or_default(),
        }),
        members_count: space.members,
        created_at: isoformat(&space.created_at),
        joined_at: isoformat_opt(space.joined_at.as_ref()),
        ended_at: isoformat_opt(space.ended_at.as_ref()),
        usage: SpaceUsageResponse {
            files: space.usage.files,
            bytes: space.usage.bytes,
        },
        bootstrap: _bootstrap(space.bootstrap.as_ref()),
        notify: space.notify,
        pending_requests: space.pending_requests,
        leaving: space.leaving,
        deleting: space.deleting,
        repairing: space.repairing,
        pending_removals: space.pending_removals.clone(),
        error: space.sync_error.as_ref().map(|code| {
            let repair = space.repair.as_ref().filter(|_| code == SPACE_KEYS_MISSING_CODE);
            _error(code, repair.map(_repair_details).unwrap_or_default())
        }),
    }
}

/// What `POST /spaces/{space_id}/repair` would do, for whoever has to confirm it.
fn _repair_details(repair: &RepairForecast) -> Map<String, Value> {
    let removes = repair
        .removes
        .as_ref()
        .map(|person| json!({"user_id": person.user_id, "name": person.name}));
    details! {
        "epoch" => repair.epoch,
        "repair" => json!({"removes": removes, "may_lose_content": true}),
    }
}

pub fn _member_response(member: &MemberView) -> SpaceMemberResponse {
    let record = &member.record;
    SpaceMemberResponse {
        user_id: record.user_id,
        name: record.name.clone(),
        username: record.username.clone(),
        role: record.role.as_str().to_string(),
        me: member.me,
        added_at: isoformat(&record.added_at),
        removed_at: isoformat_opt(record.removed_at.as_ref()),
        left_at: isoformat_opt(record.left_at.as_ref()),
        verified: member.verified,
        safety_emojis: member.safety_emojis.clone(),
        key_changed: member.key_changed,
    }
}

fn _event_response(news: SpaceNews) -> SpaceEventResponse {
    let sample_asset_ids = news.samples.iter().map(|item| item.asset_id.clone()).collect();
    let samples = news
        .samples
        .into_iter()
        .map(|item| SpaceEventItemResponse {
            asset_id: item.asset_id,
            kind: item.kind.as_str().to_string(),
            name: item.name,
            folder_id: item.folder_id,
        })
        .collect();
    SpaceEventResponse {
        id: news.id,
        user: SpaceEventUserResponse {
            user_id: news.user.user_id,
            name: news.user.name,
        },
        kind: news.kind.as_str().to_string(),
        count: news.count,
        media_count: news.media_count,
        day: news.day.to_string(),
        last_at: isoformat(&news.last_at),
        sample_asset_ids,
        samples,
        seen: news.seen,
        notify: news.notify,
    }
}

fn _transfer_response(view: TransferView) -> SpaceTransferResponse {
    let transfer = view.transfer;
    SpaceTransferResponse {
        id: transfer.id,
        mode: transfer.mode.as_str().to_string(),
        state: view.state.as_str().to_string(),
        total: view.counts.total(),
        done: view.counts.done,
        failed: view.counts.failed,
        copied: view.counts.copied(),
        cancelled: view.counts.cancelled,
        source_space_id: transfer.source_space_id,
        target_space_id: transfer.target_space_id,
        target_album_id: transfer.target_album_id,
        failures: view
            .failures
            .into_iter()
            .map(|item| SpaceTransferFailureResponse {
                asset_id: item.source_asset_id,
                code: item.error.unwrap_or_else(|| "internal_error".to_string()),
            })
            .collect(),
        undoable: view.undoable,
        created_at: isoformat(&transfer.created_at),
        finished_at: isoformat_opt(transfer.finished_at.as_ref()),
        undone_at: isoformat_opt(transfer.undone_at.as_ref()),
    }
}

fn _keys_response(keys: &RequestKeys) -> SpaceRequestKeysResponse {
    SpaceRequestKeysResponse {
        user_id: keys.user_id,
        sign_pub: b64url_encode(&keys.sign_pub),
        safety_emojis: keys.safety_emojis.clone(),
    }
}

pub fn _invite_response(view: &InviteView) -> SpaceInviteResponse {
    let invite = &view.invite;
    // As in pairing, a scanned code opens the verified https link when there is a public site.
    let scanned = view.web_link.as_deref().or(view.deep_link.as_deref());
    SpaceInviteResponse {
        id: invite.id.clone(),
        space_id: invite.space_id.clone(),
        state: invite.state.as_str().to_string(),
        created_at: isoformat(&invite.created_at),
        expires_at: isoformat(&invite.expires_at),
        link: view.deep_link.clone(),
        web_link: view.web_link.clone(),
        // Plain: the room a logo takes is paid with a third more modules a side, and this link is long.
        qr: scanned.map(|link| qr_matrix(link, false)),
        requests: view
            .requests
            .iter()
            .map(|request| SpaceInviteRequestResponse {
                user_id: request.user_id,
                name: request.name.clone(),
                username: request.username.clone(),
                is_contact: request.is_contact,
                requested_at: isoformat(&request.requested_at),
                state: request.state.as_str().to_string(),
            })
            .collect(),
        readmissions: view.readmissions.iter().map(_keys_response).collect(),
        introduced: view.introduced.iter().map(_keys_response).collect(),
        approved: invite.approved_user_id.map(|user_id| SpaceInviteApprovedResponse {
            user_id,
            name: view
                .requests
                .iter()
                .find(|request| request.user_id == user_id)
                .map(|request| request.name.clone())
                .unwrap_or_default(),
        }),
        outcome: view.outcome.as_ref().map(|outcome| SpaceInviteOutcomeResponse {
            result: outcome.result.as_str().to_string(),
            user_id: outcome.user_id,
            readmission: outcome.readmission,
            finished_at: isoformat_opt(outcome.finished_at.as_ref()),
        }),
    }
}

fn _preview_response(preview: &JoinPreview) -> SpaceJoinPreviewResponse {
    SpaceJoinPreviewResponse {
        space_id: preview.space_id.clone(),
        space: JoinSpaceResponse {
            name: preview.name.clone(),
            color: preview.color.clone(),
        },
        owner: JoinOwnerResponse {
            name: Some(preview.owner_name.clone()),
        },
        expires_at: isoformat(&preview.expires_at),
        already_member: preview.already_member,
        can_join: preview.can_join,
        reason: preview.reason.map(|reason| reason.as_str().to_string()),
    }
}

async fn _join_response(spaces: &SharedSpaces, join: &JoinRow) -> Result<SpaceJoinResponse, DomainError> {
    Ok(SpaceJoinResponse {
        id: join.id.clone(),
        state: join.state.as_str().to_string(),
        space_id: join.space_id.clone(),
        space: JoinSpaceResponse {
            name: join.name.clone(),
            color: join.color.clone(),
        },
        owner: JoinOwnerResponse {
            name: join.owner_name.clone(),
        },
        created_at: isoformat(&join.created_at),
        expires_at: isoformat(&join.expires_at),
        safety_emojis: spaces.join_safety_emojis(&join.id).await?,
        readmission: spaces.join_readmission(&join.id).await?,
        error: join.error_code.as_deref().map(_join_error),
    })
}

fn _join_error(code: &str) -> SyncErrorResponse {
    let known = if code == SPACE_GRANT_INVALID {
        grant_invalid("")
    } else {
        invite_error(code)
    };
    if known.code != code {
        return _error(code, Map::new());
    }
    SyncErrorResponse {
        code: known.code,
        message: known.message,
        details: Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::space_invites::{InviteRow, InviteState};
    use bento_domain::spaces::SpacePerson;
    use chrono::{Duration, TimeZone, Utc};

    #[test]
    fn a_join_error_says_what_happened() {
        let stale = _join_error("space_invite_stale");
        assert_eq!(
            stale.message,
            "The organizer changed keys after sending this invitation"
        );
        let grant = _join_error("space_grant_invalid");
        assert_eq!(grant.code, "space_grant_invalid");
        assert!(grant.details.is_empty());
        assert_eq!(_join_error("telegram_network").message, "Telegram is unreachable");
    }

    #[test]
    fn a_repair_says_whom_it_removes() {
        let mut repair = RepairForecast {
            epoch: 3,
            removes: Some(SpacePerson {
                user_id: 7,
                name: Some("Beto".into()),
            }),
        };
        let details = Value::Object(_repair_details(&repair));
        let removes = json!({"user_id": 7, "name": "Beto"});
        assert_eq!(
            details,
            json!({"epoch": 3, "repair": {"removes": removes, "may_lose_content": true}})
        );
        repair.removes = None;
        assert_eq!(_repair_details(&repair)["repair"]["removes"], Value::Null);
    }

    #[test]
    fn an_invitation_without_a_link_has_no_code_to_scan() {
        let created_at = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
        let mut view = InviteView {
            invite: InviteRow {
                id: "inv_1".into(),
                space_id: "spc_1".into(),
                created_at,
                expires_at: created_at + Duration::days(7),
                state: InviteState::Open,
                approved_user_id: None,
                completed_at: None,
            },
            requests: Vec::new(),
            readmissions: Vec::new(),
            introduced: vec![RequestKeys {
                user_id: 7,
                sign_pub: vec![1, 2, 3],
                safety_emojis: vec!["🐙".into()],
            }],
            deep_link: Some("bento://invite?v=1&d=abc".into()),
            web_link: None,
            outcome: None,
        };

        let open = _invite_response(&view);
        assert_eq!(open.qr, Some(qr_matrix("bento://invite?v=1&d=abc", false)));
        assert_eq!(open.introduced[0].sign_pub, "AQID");

        view.web_link = Some("https://bento.example/invite#v=1&d=abc".into());
        let site = _invite_response(&view);
        assert_eq!(
            site.qr,
            Some(qr_matrix("https://bento.example/invite#v=1&d=abc", false))
        );

        (view.deep_link, view.web_link) = (None, None);
        view.invite.state = InviteState::Revoked;
        assert!(_invite_response(&view).qr.is_none());
    }

    #[tokio::test]
    async fn errors_of_telegram_and_the_vault_keep_their_status() {
        for (code, status) in [
            ("spaces_disabled", 404),
            ("space_owner_required", 403),
            ("space_invite_expired", 410),
            ("telegram_network", 503),
            ("telegram_flood_wait", 429),
            ("vault_locked", 409),
            ("avatar_not_found", 404),
            ("validation_failed", 400),
        ] {
            let response = _error_response(&HeaderMap::new(), &DomainError::simple(code, "message"));
            assert_eq!(response.status().as_u16(), status, "{code}");
        }
    }
}
