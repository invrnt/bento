//! Port of `bento/interfaces/http/request_guard.py`.
//!
//! Headless-mode protection of the local API against DNS rebinding and blind cross-site requests.
//!
//! - **Host**: only loopback names (`127.0.0.1`, `localhost`, `[::1]`, any port) plus the exact host names
//!   listed in `BENTO_ALLOWED_HOSTS` (comma-separated). A DNS-rebound page keeps its own host name.
//! - **CSRF**: every request other than GET/HEAD/OPTIONS must carry `X-Bento-Client: web`. Browsers only
//!   let a page add that header through a CORS preflight, which the API answers solely for its web origins,
//!   so forms, `sendBeacon`, and `no-cors` fetches from other sites are refused.
//! - **API token** (optional, `BENTO_API_TOKEN`): when set, every HTTP and WebSocket request must carry
//!   `Authorization: Bearer <token>`. A valid bearer token replaces the CSRF header, since browsers cannot attach
//!   one cross-site without a preflight.
//!
//! Desktop mode does not use this guard: the desktop security gate (`bento-cli`, `interfaces/desktop/security`)
//! already requires its exact origin and bearer token. Both implement [`RequestGate`], which `create_app` runs as
//! the single authentication middleware inside CORS.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use subtle::ConstantTimeEq;

use bento_adapters::process_secrets;

pub const ALLOWED_HOSTS_ENV: &str = "BENTO_ALLOWED_HOSTS";
pub const API_TOKEN_ENV: &str = "BENTO_API_TOKEN";
pub const MIN_TOKEN_LENGTH: usize = 32;
pub const CLIENT_HEADER: &str = "x-bento-client";
pub const CLIENT_HEADER_VALUE: &[u8] = b"web";
pub const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];
pub const SAFE_METHODS: [&str; 3] = ["GET", "HEAD", "OPTIONS"];

/// Configuration errors of the guard (Python raised `RuntimeError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RequestGuardConfigError(pub String);

/// What a gate sees of a request: method, headers, and whether it is a WebSocket handshake.
#[derive(Debug, Clone, Copy)]
pub struct GateRequest<'a> {
    pub method: &'a Method,
    pub headers: &'a HeaderMap,
    pub websocket: bool,
}

/// An authentication/authorization gate in front of every route (`LocalRequestGuard` headless,
/// `DesktopSecurityMiddleware` in desktop mode). `None` lets the request through; `Some(response)` rejects it.
pub trait RequestGate: Send + Sync + 'static {
    fn check(&self, request: &GateRequest<'_>) -> Option<Response>;
}

/// The lowercased host of `name`, `name:port`, `[v6]`, or `[v6]:port`; None when malformed.
pub fn host_name(value: &str) -> Option<String> {
    let text = value.trim().to_lowercase();
    let (host, rest): (String, String) = if text.starts_with('[') {
        let end = text.find(']')?;
        (text[..=end].to_string(), text[end + 1..].to_string())
    } else {
        match text.split_once(':') {
            Some((host, port)) => (host.to_string(), format!(":{port}")),
            None => (text.clone(), String::new()),
        }
    };
    if !rest.is_empty() {
        let digits = rest.strip_prefix(':')?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    if host.is_empty() { None } else { Some(host) }
}

pub fn loopback_hosts() -> BTreeSet<String> {
    LOOPBACK_HOSTS.iter().map(|host| (*host).to_string()).collect()
}

pub fn allowed_hosts_from_environ(environ: &HashMap<String, String>) -> BTreeSet<String> {
    let mut hosts = loopback_hosts();
    if let Some(value) = environ.get(ALLOWED_HOSTS_ENV) {
        hosts.extend(value.split(',').filter_map(host_name));
    }
    hosts
}

/// The headless API token: the process-private holder first (the sidecar launcher moves it out of the
/// environment), then `environ` (plain runs and tests). Too short a token fails closed.
pub fn api_token_from_environ(environ: &HashMap<String, String>) -> Result<Option<String>, RequestGuardConfigError> {
    let token = process_secrets::get(API_TOKEN_ENV)
        .filter(|value| !value.is_empty())
        .or_else(|| environ.get(API_TOKEN_ENV).cloned())
        .unwrap_or_default();
    if token.trim().is_empty() {
        return Ok(None);
    }
    if token.chars().count() < MIN_TOKEN_LENGTH {
        return Err(RequestGuardConfigError(format!(
            "{API_TOKEN_ENV} must contain at least {MIN_TOKEN_LENGTH} characters"
        )));
    }
    Ok(Some(token))
}

/// The credential of the single `Authorization: Bearer <credential>` header.
pub fn bearer_credential(headers: &HeaderMap) -> Option<Vec<u8>> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let bytes = value.as_bytes();
    let separator = bytes.iter().position(|byte| *byte == b' ')?;
    let (scheme, credential) = (&bytes[..separator], &bytes[separator + 1..]);
    if !scheme.eq_ignore_ascii_case(b"bearer") || credential.is_empty() {
        return None;
    }
    Some(credential.to_vec())
}

/// Constant-time comparison (Python `hmac.compare_digest`).
pub fn compare_digest(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

/// The single value of `name`, or None when absent or repeated.
pub fn unique_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a HeaderValue> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    if values.next().is_some() { None } else { Some(first) }
}

/// Whether the request is a WebSocket handshake (ASGI scope type `websocket`).
pub fn is_websocket_request(method: &Method, headers: &HeaderMap) -> bool {
    method == Method::GET
        && headers
            .get(header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

pub struct LocalRequestGuard {
    hosts: BTreeSet<String>,
    token: Option<Vec<u8>>,
}

impl LocalRequestGuard {
    pub fn new(allowed_hosts: impl IntoIterator<Item = String>, api_token: Option<String>) -> Self {
        Self {
            hosts: allowed_hosts.into_iter().collect(),
            token: api_token.filter(|token| !token.is_empty()).map(String::into_bytes),
        }
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }
}

impl std::fmt::Debug for LocalRequestGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token.
        formatter
            .debug_struct("LocalRequestGuard")
            .field("hosts", &self.hosts)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl RequestGate for LocalRequestGuard {
    fn check(&self, request: &GateRequest<'_>) -> Option<Response> {
        let headers = request.headers;
        let host = unique_header(headers, header::HOST.as_str())
            .map(|value| latin1(value.as_bytes()))
            .and_then(|value| host_name(&value));
        if !host.is_some_and(|host| self.hosts.contains(&host)) {
            return Some(reject(
                request,
                StatusCode::BAD_REQUEST,
                "host_not_allowed",
                "Host is not allowed",
                false,
            ));
        }
        if let Some(token) = &self.token {
            let accepted = bearer_credential(headers).is_some_and(|credential| compare_digest(&credential, token));
            if !accepted {
                return Some(reject(
                    request,
                    StatusCode::UNAUTHORIZED,
                    "api_token_required",
                    "A valid API token is required",
                    true,
                ));
            }
            // A bearer token cannot be attached cross-site without a preflight: it replaces the CSRF header.
            return None;
        }
        if !request.websocket && !SAFE_METHODS.contains(&request.method.as_str().to_ascii_uppercase().as_str()) {
            let values: Vec<&[u8]> = headers
                .get_all(CLIENT_HEADER)
                .iter()
                .map(HeaderValue::as_bytes)
                .collect();
            if values != [CLIENT_HEADER_VALUE] {
                return Some(reject(
                    request,
                    StatusCode::FORBIDDEN,
                    "csrf_header_missing",
                    "Missing X-Bento-Client header",
                    false,
                ));
            }
        }
        None
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn reject(request: &GateRequest<'_>, status: StatusCode, code: &str, message: &str, authenticate: bool) -> Response {
    if request.websocket {
        // Closing before accepting makes the server answer the handshake with 403.
        return websocket_denial();
    }
    let request_id = request
        .headers
        .get("x-request-id")
        .map(|value| latin1(value.as_bytes()))
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let body = serde_json::json!({
        "error": {"code": code, "message": message, "details": {}, "request_id": request_id}
    });
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if authenticate {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

/// The answer to a WebSocket handshake closed before accept (Starlette/uvicorn answer it with 403).
pub fn websocket_denial() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FORBIDDEN;
    response
}

/// axum middleware running a [`RequestGate`] (installed by `create_app` inside CORS, so the web client can still
/// read the rejections).
pub async fn gate_middleware(State(gate): State<Arc<dyn RequestGate>>, request: Request, next: Next) -> Response {
    let websocket = is_websocket_request(request.method(), request.headers());
    let verdict = gate.check(&GateRequest {
        method: request.method(),
        headers: request.headers(),
        websocket,
    });
    match verdict {
        Some(rejection) => rejection.into_response(),
        None => next.run(request).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::{get, post};
    use tower::ServiceExt;

    const API_TOKEN: &str = "headless-api-token-with-more-than-32-chars";

    fn app(gate: LocalRequestGuard) -> Router {
        let gate: Arc<dyn RequestGate> = Arc::new(gate);
        Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .route(
                "/api/pairing/host",
                post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "past the guard") }),
            )
            .route("/ws", get(|| async { "upgraded" }))
            .layer(axum::middleware::from_fn_with_state(gate, gate_middleware))
    }

    fn request(method: &str, uri: &str, headers: &[(&str, &str)]) -> Request {
        let mut builder = Request::builder().method(method).uri(uri);
        let mut has_host = false;
        for (name, value) in headers {
            has_host |= name.eq_ignore_ascii_case("host");
            builder = builder.header(*name, *value);
        }
        if !has_host {
            builder = builder.header("host", "127.0.0.1:8000");
        }
        builder.body(Body::empty()).unwrap()
    }

    async fn status(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)]) -> StatusCode {
        app.clone()
            .oneshot(request(method, uri, headers))
            .await
            .unwrap()
            .status()
    }

    async fn json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_name("LocalHost:8000").as_deref(), Some("localhost"));
        assert_eq!(host_name("[::1]:8000").as_deref(), Some("[::1]"));
        assert_eq!(host_name("[::1]").as_deref(), Some("[::1]"));
        for malformed in [
            "",
            ":8000",
            "localhost:",
            "localhost:80a",
            "localhost:８０",
            "[::1",
            "::1",
            "[::1]x",
            "a:1:2",
        ] {
            assert_eq!(host_name(malformed), None, "{malformed}");
        }
        assert_eq!(allowed_hosts_from_environ(&HashMap::new()), loopback_hosts());
        let environ = HashMap::from([(ALLOWED_HOSTS_ENV.to_string(), "[fe80::1]:80, ::bad".to_string())]);
        let mut expected = loopback_hosts();
        expected.insert("[fe80::1]".to_string());
        assert_eq!(allowed_hosts_from_environ(&environ), expected);
    }

    #[tokio::test]
    async fn unsafe_methods_need_the_web_client_header() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), None));
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let response = app
                .clone()
                .oneshot(request(method, "/api/pairing/host", &[]))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method}");
            let body = json(response).await;
            assert_eq!(body["error"]["code"], "csrf_header_missing");
            assert!(body["error"]["request_id"].as_str().is_some_and(|id| !id.is_empty()));
        }
        assert_eq!(
            status(&app, "POST", "/api/pairing/host", &[("X-Bento-Client", "other")]).await,
            403
        );
        assert_eq!(
            status(&app, "POST", "/api/pairing/host", &[("X-Bento-Client", "web")]).await,
            503
        );
        assert_eq!(status(&app, "GET", "/api/health", &[]).await, 200);
    }

    #[tokio::test]
    async fn loopback_hosts_are_allowed_and_others_rejected() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), None));
        for host in [
            "127.0.0.1:8000",
            "localhost:5173",
            "LOCALHOST",
            "[::1]:8000",
            "[::1]",
            "127.0.0.1",
        ] {
            assert_eq!(
                status(&app, "GET", "/api/health", &[("host", host)]).await,
                200,
                "{host}"
            );
            let headers = [("host", host), ("X-Bento-Client", "web")];
            assert_eq!(status(&app, "POST", "/api/pairing/host", &headers).await, 503, "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:8000",
            "127.0.0.1.evil.example",
            "localhost.",
            "0.0.0.0:8000",
        ] {
            let response = app
                .clone()
                .oneshot(request("GET", "/api/health", &[("host", host)]))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{host}");
            assert_eq!(json(response).await["error"]["code"], "host_not_allowed");
        }
    }

    #[tokio::test]
    async fn extra_hosts_come_from_the_environment() {
        let environ = HashMap::from([(
            ALLOWED_HOSTS_ENV.to_string(),
            " nas.local , Bento.Home:8000,,".to_string(),
        )]);
        let app = app(LocalRequestGuard::new(allowed_hosts_from_environ(&environ), None));
        for host in ["nas.local", "nas.local:8000", "bento.home:9000"] {
            assert_eq!(
                status(&app, "GET", "/api/health", &[("host", host)]).await,
                200,
                "{host}"
            );
        }
        assert_eq!(
            status(&app, "GET", "/api/health", &[("host", "other.local")]).await,
            400
        );
    }

    #[tokio::test]
    async fn api_token_is_required_on_every_request_when_set() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), Some(API_TOKEN.to_string())));
        let wrong_suffix = format!("Bearer {API_TOKEN}x");
        let basic = format!("Basic {API_TOKEN}");
        for (method, path) in [("GET", "/api/health"), ("POST", "/api/pairing/host")] {
            for authorization in [
                None,
                Some("Bearer wrong"),
                Some(basic.as_str()),
                Some(wrong_suffix.as_str()),
                Some("Bearer"),
            ] {
                let mut headers = vec![("X-Bento-Client", "web")];
                if let Some(value) = authorization {
                    headers.push(("Authorization", value));
                }
                let response = app.clone().oneshot(request(method, path, &headers)).await.unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::UNAUTHORIZED,
                    "{method} {authorization:?}"
                );
                assert_eq!(response.headers()["www-authenticate"], "Bearer");
                let body = json(response).await;
                assert_eq!(body["error"]["code"], "api_token_required");
            }
        }
        let bearer = format!("Bearer {API_TOKEN}");
        assert_eq!(
            status(&app, "GET", "/api/health", &[("Authorization", &bearer)]).await,
            200
        );
    }

    #[tokio::test]
    async fn valid_api_token_replaces_the_csrf_header_but_not_the_host_check() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), Some(API_TOKEN.to_string())));
        let bearer = format!("Bearer {API_TOKEN}");
        let lower = format!("bearer {API_TOKEN}");
        assert_eq!(
            status(&app, "POST", "/api/pairing/host", &[("Authorization", &bearer)]).await,
            503
        );
        assert_eq!(
            status(&app, "POST", "/api/pairing/host", &[("authorization", &lower)]).await,
            503
        );
        let response = app
            .clone()
            .oneshot(request(
                "GET",
                "/api/health",
                &[("Authorization", &bearer), ("host", "evil.example")],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json(response).await["error"]["code"], "host_not_allowed");
    }

    #[test]
    fn api_token_short_values_fail_closed_and_blank_means_unset() {
        let short = HashMap::from([(API_TOKEN_ENV.to_string(), "too-short".to_string())]);
        let error = api_token_from_environ(&short).unwrap_err();
        assert!(error.0.contains(API_TOKEN_ENV));
        let blank = HashMap::from([(API_TOKEN_ENV.to_string(), "   ".to_string())]);
        assert_eq!(api_token_from_environ(&blank).unwrap(), None);
        let valid = HashMap::from([(API_TOKEN_ENV.to_string(), API_TOKEN.to_string())]);
        assert_eq!(api_token_from_environ(&valid).unwrap().as_deref(), Some(API_TOKEN));
    }

    #[tokio::test]
    async fn api_token_on_websockets() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), Some(API_TOKEN.to_string())));
        let upgrade = [("Upgrade", "websocket"), ("Connection", "Upgrade")];
        assert_eq!(status(&app, "GET", "/ws", &upgrade).await, StatusCode::FORBIDDEN);
        let mut wrong = upgrade.to_vec();
        wrong.push(("Authorization", "Bearer wrong"));
        assert_eq!(status(&app, "GET", "/ws", &wrong).await, StatusCode::FORBIDDEN);
        let bearer = format!("Bearer {API_TOKEN}");
        let mut good = upgrade.to_vec();
        good.push(("Authorization", &bearer));
        assert_eq!(status(&app, "GET", "/ws", &good).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn websockets_unchanged_without_api_token() {
        let app = app(LocalRequestGuard::new(loopback_hosts(), None));
        let upgrade = [("Upgrade", "websocket"), ("Connection", "Upgrade")];
        assert_eq!(status(&app, "GET", "/ws", &upgrade).await, StatusCode::OK);
    }

    #[test]
    fn bearer_credential_needs_a_single_well_formed_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer_credential(&headers), None);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer abc"));
        assert_eq!(bearer_credential(&headers).as_deref(), Some(&b"abc"[..]));
        headers.append(header::AUTHORIZATION, HeaderValue::from_static("Bearer def"));
        assert_eq!(bearer_credential(&headers), None);
        let mut lone = HeaderMap::new();
        lone.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
        assert_eq!(bearer_credential(&lone), None);
    }
}
