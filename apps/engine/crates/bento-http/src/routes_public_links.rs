//! Public links (`/public-links`, `/assets/{id}/public-links`): a photo, a video or an album anyone can open,
//! encrypted on this device.
//! Contract: `docs/api/public-links-contract.md`.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_application::public_links::{CreateAlbumLink, CreateLink};
use bento_domain::errors::DomainError;
use bento_domain::public_links::{LinkQuality, MAX_ALBUM_ITEMS, PublicLink, parse_ttl_days};
use bento_infrastructure::public_links::{available, public_links_service};

use crate::main_module::AppState;
use crate::routes_common::{
    QueryParams, ValidJson, Validate, ValidationIssue, body_loc, error_body, isoformat, json_response, ok_json,
    request_id,
};
use crate::routes_content::pipeline as storage_pipeline;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PublicLinkResponse {
    pub id: String,
    /// The photo or video; for an album, its first item.
    pub asset_id: String,
    /// `photo`, `video` or `album`.
    pub kind: String,
    /// An album's items, in order; empty otherwise.
    pub asset_ids: Vec<String>,
    pub album_id: Option<String>,
    pub filename: String,
    pub quality: String,
    /// The full link, key included.
    pub url: String,
    pub size_bytes: i64,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PublicLinksResponse {
    /// `false` when this engine cannot create links (no Telegram backend): the clients hide the action.
    pub available: bool,
    pub items: Vec<PublicLinkResponse>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreatePublicLinkRequest {
    /// `standard` (default, at most 1600 px) or `original`.
    #[serde(default)]
    pub quality: Option<String>,
    /// 1 or 7 (default).
    #[serde(default)]
    pub ttl_days: Option<i64>,
    /// `en` points the link at the English page; anything else at the Spanish one.
    #[serde(default)]
    pub lang: Option<String>,
}

impl Validate for CreatePublicLinkRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if let Some(quality) = &self.quality
            && LinkQuality::parse(quality).is_none()
        {
            issues.push(
                ValidationIssue::new(
                    "enum",
                    body_loc("quality"),
                    "Input should be 'standard' or 'original'",
                    Value::from(quality.clone()),
                )
                .with_ctx(serde_json::json!({ "expected": "'standard' or 'original'" })),
            );
        }
        if let Some(days) = self.ttl_days
            && parse_ttl_days(Some(days)).is_err()
        {
            issues.push(
                ValidationIssue::new(
                    "enum",
                    body_loc("ttl_days"),
                    "Input should be 1 or 7",
                    Value::from(days),
                )
                .with_ctx(serde_json::json!({ "expected": "1 or 7" })),
            );
        }
    }
}

/// `POST /public-links`: an album or a selection as one link.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateAlbumLinkRequest {
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub ttl_days: Option<i64>,
    #[serde(default)]
    pub lang: Option<String>,
}

impl Validate for CreateAlbumLinkRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if self.asset_ids.is_empty() || self.asset_ids.len() > MAX_ALBUM_ITEMS * 4 {
            issues.push(ValidationIssue::new(
                "too_short",
                body_loc("asset_ids"),
                "List should have at least 1 item",
                Value::from(self.asset_ids.len() as i64),
            ));
        }
        if self.title.as_ref().is_some_and(|title| title.chars().count() > 200) {
            issues.push(ValidationIssue::new(
                "string_too_long",
                body_loc("title"),
                "String should have at most 200 characters",
                Value::Null,
            ));
        }
        if let Some(days) = self.ttl_days
            && parse_ttl_days(Some(days)).is_err()
        {
            issues.push(
                ValidationIssue::new(
                    "enum",
                    body_loc("ttl_days"),
                    "Input should be 1 or 7",
                    Value::from(days),
                )
                .with_ctx(serde_json::json!({ "expected": "1 or 7" })),
            );
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/public-links", get(list_links).post(create_album_link))
        .route("/public-links/{link_id}", delete(delete_link))
        .route("/assets/{asset_id}/public-links", post(create_link))
}

fn link_response(link: &PublicLink) -> PublicLinkResponse {
    PublicLinkResponse {
        id: link.id.clone(),
        asset_id: link.asset_id.clone(),
        kind: link.kind.as_str().to_string(),
        asset_ids: link.asset_ids.clone(),
        album_id: link.album_id.clone(),
        filename: link.filename.clone(),
        quality: link.quality.as_str().to_string(),
        url: link.url.clone(),
        size_bytes: link.size_bytes,
        created_at: isoformat(&link.created_at),
        expires_at: isoformat(&link.expires_at),
    }
}

fn status_of(code: &str) -> StatusCode {
    match code {
        "public_link_unavailable" | "storage_unavailable" | "telegram_network" => StatusCode::SERVICE_UNAVAILABLE,
        "public_link_daily_limit" => StatusCode::TOO_MANY_REQUESTS,
        "public_link_storage_full" => StatusCode::INSUFFICIENT_STORAGE,
        "public_link_too_large" | "public_link_video_too_long" => StatusCode::PAYLOAD_TOO_LARGE,
        "public_link_not_found" | "asset_not_found" => StatusCode::NOT_FOUND,
        "validation_failed" => StatusCode::UNPROCESSABLE_ENTITY,
        "internal_error" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    let body = error_body(&error.code, &error.message, &error.details, &request_id(headers));
    let mut response = json_response(status_of(&error.code), &body);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Links carry their key: never cache them.
fn private_json<T: Serialize>(value: &T) -> Response {
    let mut response = ok_json(value);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub async fn list_links(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let asset_id = query.string("asset_id");
    let album_id = query.string("album_id");
    let result = async {
        let components = storage_pipeline(&state)?;
        if !available(&components) {
            return Ok(PublicLinksResponse {
                available: false,
                items: Vec::new(),
            });
        }
        let links = public_links_service(&components)?
            .list_for(asset_id.as_deref(), album_id.as_deref())
            .await?;
        Ok::<_, DomainError>(PublicLinksResponse {
            available: true,
            items: links.iter().map(link_response).collect(),
        })
    }
    .await;
    match result {
        Ok(response) => private_json(&response),
        Err(error) => error_response(&headers, &error),
    }
}

pub async fn create_link(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<CreatePublicLinkRequest>,
) -> Response {
    let service = match storage_pipeline(&state).and_then(|components| public_links_service(&components)) {
        Ok(service) => service,
        Err(error) => return error_response(&headers, &error),
    };
    let request = CreateLink {
        quality: body.quality.as_deref().and_then(LinkQuality::parse).unwrap_or_default(),
        ttl_days: match parse_ttl_days(body.ttl_days) {
            Ok(days) => days,
            Err(error) => return error_response(&headers, &error),
        },
        english: body.lang.as_deref() == Some("en"),
    };
    // An original may need a download from Telegram first; its own task finishes even if the client stops waiting.
    let task = tokio::spawn(async move { service.create(&asset_id, request).await });
    match task.await {
        Ok(Ok(link)) => {
            let mut response = private_json(&link_response(&link));
            *response.status_mut() = StatusCode::CREATED;
            response
        }
        Ok(Err(error)) => error_response(&headers, &error),
        Err(_) => error_response(&headers, &DomainError::simple("internal_error", "Link task failed")),
    }
}

pub async fn create_album_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<CreateAlbumLinkRequest>,
) -> Response {
    let service = match storage_pipeline(&state).and_then(|components| public_links_service(&components)) {
        Ok(service) => service,
        Err(error) => return error_response(&headers, &error),
    };
    let request = CreateAlbumLink {
        asset_ids: body.asset_ids,
        title: body.title,
        album_id: body.album_id,
        ttl_days: match parse_ttl_days(body.ttl_days) {
            Ok(days) => days,
            Err(error) => return error_response(&headers, &error),
        },
        english: body.lang.as_deref() == Some("en"),
    };
    // Videos are re-encoded and everything uploaded in parts: minutes, in a task of its own.
    let task = tokio::spawn(async move { service.create_album(request).await });
    match task.await {
        Ok(Ok(link)) => {
            let mut response = private_json(&link_response(&link));
            *response.status_mut() = StatusCode::CREATED;
            response
        }
        Ok(Err(error)) => error_response(&headers, &error),
        Err(_) => error_response(&headers, &DomainError::simple("internal_error", "Link task failed")),
    }
}

pub async fn delete_link(Path(link_id): Path<String>, State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let components = storage_pipeline(&state)?;
        public_links_service(&components)?.delete(&link_id).await
    }
    .await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(&headers, &error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_errors_have_their_own_statuses() {
        assert_eq!(status_of("public_link_daily_limit"), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(status_of("public_link_storage_full"), StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(status_of("public_link_unavailable"), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(status_of("public_link_photos_only"), StatusCode::BAD_REQUEST);
        assert_eq!(status_of("public_link_not_found"), StatusCode::NOT_FOUND);
    }

    #[test]
    fn the_request_accepts_only_known_qualities_and_lifetimes() {
        let mut issues = Vec::new();
        CreatePublicLinkRequest {
            quality: Some("huge".into()),
            ttl_days: Some(30),
            lang: None,
        }
        .validate(&mut issues);
        assert_eq!(issues.len(), 2);
        issues.clear();
        CreatePublicLinkRequest {
            quality: Some("original".into()),
            ttl_days: Some(1),
            lang: Some("en".into()),
        }
        .validate(&mut issues);
        assert!(issues.is_empty());
    }
}
