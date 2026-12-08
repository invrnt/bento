//! Port of `bento/interfaces/http/routes_events.py`: `GET /events`, Server-Sent Events announcing which parts of
//! the library changed (`application/events`).
//!
//! Guarded like every other route (loopback host check and, when configured, the bearer token). A client that
//! goes away drops the body stream, which stops the service's polling (Python's `request.is_disconnected`).

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::ReceiverStream;

use bento_adapters::repositories::change_signatures::SQLiteChangeSignatures;
use bento_application::events::{
    ChangeEvent, LibraryEventsOptions, LibraryEventsService, MAX_STREAM_SECONDS, StreamOptions,
};
use bento_domain::errors::DomainError;
use bento_domain::events::ChangeTopic;

use crate::main_module::AppState;
use crate::routes_content::{error_response, pipeline};
use crate::routes_system::support::{check_max_length, check_range, parse_query, try_app_cached};

pub const RETRY_MILLISECONDS: u64 = 3000;

/// Every topic, in the order Python's `ChangeTopic` enum lists them (the `allowed` detail).
const TOPICS: &[&str] = &["library", "jobs", "imports", "sync"];

#[derive(Debug, Clone, Default, Deserialize)]
struct EventsParams {
    topics: Option<String>,
    max_seconds: Option<i64>,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/events", get(library_events))
}

/// `topics`: comma-separated subset of `library,jobs,imports,sync` (default: all). Events:
/// `ready` (`data: {"topics": [...]}`) once, then `change` (`data: {"topics": ["library", ...]}`) whenever a
/// watched topic changed; `: ping` comments while idle. The server ends the stream after `max_seconds`;
/// reconnect (the `retry` hint is 3 s) and refetch what you show, since changes are not replayed.
async fn library_events(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: EventsParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["query", "topics"], params.topics.as_deref(), 200) {
        return response;
    }
    let max_seconds = params.max_seconds.unwrap_or(MAX_STREAM_SECONDS as i64);
    if let Err(response) = check_range(
        &["query", "max_seconds"],
        max_seconds,
        Some(1),
        Some(MAX_STREAM_SECONDS as i64),
    ) {
        return response;
    }
    let watched = match _topics(params.topics.as_deref()) {
        Ok(watched) => watched,
        Err(error) => return error_response(&headers, &error),
    };
    let service = match _service(&state) {
        Ok(service) => service,
        Err(error) => return error_response(&headers, &error),
    };
    let topics = watched.map(|topics| topics.into_iter().collect::<Vec<ChangeTopic>>());
    let options = StreamOptions {
        max_seconds: max_seconds as f64,
        disconnected: None,
    };
    let events = ReceiverStream::new(service.subscribe(topics, options));
    let body = Body::from_stream(_encode(events));
    let mut response = (StatusCode::OK, body).into_response();
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// The SSE wire format: a `retry` hint, then one frame per event; a service error ends the stream.
pub fn _encode<S>(events: S) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static
where
    S: Stream<Item = Result<ChangeEvent, DomainError>> + Send + 'static,
{
    let head = stream::once(async { Ok(Bytes::from(format!("retry: {RETRY_MILLISECONDS}\n\n"))) });
    let frames = events
        .take_while(|event| {
            let keep = match event {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(target: "bento.http", "Library event stream stopped: {}", error.code);
                    false
                }
            };
            futures::future::ready(keep)
        })
        .filter_map(|event| futures::future::ready(event.ok()))
        .map(|event| Ok(Bytes::from(_frame(&event))));
    head.chain(frames)
}

fn _frame(event: &ChangeEvent) -> String {
    if event.kind == "heartbeat" {
        return ": ping\n\n".to_owned();
    }
    let topics: Vec<&str> = event.topics.iter().map(|topic| topic.as_str()).collect();
    // `json.dumps` default separators: `{"topics": ["library"]}`.
    let data = format!(
        "{{\"topics\": [{}]}}",
        topics
            .iter()
            .map(|topic| json!(topic).to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    format!("event: {}\ndata: {data}\n\n", event.kind)
}

/// `None` watches every topic.
pub fn _topics(raw: Option<&str>) -> Result<Option<BTreeSet<ChangeTopic>>, DomainError> {
    let Some(raw) = raw.filter(|value| !value.trim().is_empty()) else {
        return Ok(None);
    };
    let mut topics = BTreeSet::new();
    for item in raw.split(',').map(str::trim).filter(|item| !item.is_empty()) {
        match item.parse::<ChangeTopic>() {
            Ok(topic) => {
                topics.insert(topic);
            }
            Err(_) => {
                let mut details = serde_json::Map::new();
                details.insert("allowed".to_owned(), json!(TOPICS));
                return Err(DomainError::validation_failed("Unknown event topic", Some(details)));
            }
        }
    }
    Ok(Some(topics))
}

fn _service(state: &AppState) -> Result<Arc<LibraryEventsService>, DomainError> {
    try_app_cached(state, || {
        let signatures = Arc::new(SQLiteChangeSignatures::new(pipeline(state)?.session_factory.clone()));
        Ok(LibraryEventsService::new(signatures, LibraryEventsOptions::default()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_parse_subsets_and_reject_unknown() {
        assert_eq!(_topics(None).unwrap(), None);
        assert_eq!(_topics(Some("  ")).unwrap(), None);
        let parsed = _topics(Some("library, sync,")).unwrap().unwrap();
        assert_eq!(parsed.len(), 2);
        let error = _topics(Some("library,nope")).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.details["allowed"], json!(["library", "jobs", "imports", "sync"]));
    }

    #[test]
    fn frames_follow_the_sse_format() {
        let heartbeat = ChangeEvent {
            kind: "heartbeat".to_owned(),
            topics: Vec::new(),
        };
        assert_eq!(_frame(&heartbeat), ": ping\n\n");
        let change = ChangeEvent {
            kind: "change".to_owned(),
            topics: vec![ChangeTopic::Library, ChangeTopic::Jobs],
        };
        assert_eq!(
            _frame(&change),
            "event: change\ndata: {\"topics\": [\"library\", \"jobs\"]}\n\n"
        );
    }

    #[tokio::test]
    async fn encode_starts_with_retry_and_stops_on_error() {
        let events = stream::iter(vec![
            Ok(ChangeEvent {
                kind: "ready".to_owned(),
                topics: vec![ChangeTopic::Sync],
            }),
            Err(DomainError::validation_failed("boom", None)),
            Ok(ChangeEvent {
                kind: "change".to_owned(),
                topics: vec![ChangeTopic::Sync],
            }),
        ]);
        let chunks: Vec<Bytes> = _encode(events).map(|chunk| chunk.unwrap()).collect().await;
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], Bytes::from("retry: 3000\n\n"));
        assert_eq!(
            chunks[1],
            Bytes::from("event: ready\ndata: {\"topics\": [\"sync\"]}\n\n")
        );
    }
}
