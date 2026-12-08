//! Port of `bento/interfaces/http/main.py`: the axum application (`create_app`), its shared state (`AppState`), the
//! CORS layer (Starlette `CORSMiddleware` semantics) and the loopback server with the `BENTO_API_READY` line.

use std::any::Any;
use std::collections::HashMap;
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use bento_adapters::runtime::addon_manager::RuntimeAddonManager;
use bento_application::account::AccountService;
use bento_application::content_imports::ContentImportService;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::{Settings, settings_database_path};
use bento_infrastructure::storage_pipeline::StoragePipelineComponents;

use crate::request_guard::{
    LocalRequestGuard, RequestGate, RequestGuardConfigError, allowed_hosts_from_environ, api_token_from_environ,
    gate_middleware,
};
use crate::routes_common::{AssetRouteDependencies, ProductRouteDependencies};

/// Values the Python app kept on `app.state` once built (`asset_route_dependencies`, `account_service`, …), plus
/// test overrides (`storage_pipeline`). `extensions` is a typed cache for any other module (A23 routers):
/// `state.cache.get_or_init("routes_search.service", || Arc::new(...))`.
#[derive(Default)]
pub struct AppCache {
    /// Test/embedder override of `get_storage_pipeline(settings)` (Python `app.state.storage_pipeline`).
    pub storage_pipeline: OnceLock<Arc<StoragePipelineComponents>>,
    pub asset_route_dependencies: OnceLock<Arc<AssetRouteDependencies>>,
    pub product_route_dependencies: OnceLock<Arc<ProductRouteDependencies>>,
    pub account_service: OnceLock<Arc<AccountService>>,
    pub addon_manager: OnceLock<Arc<RuntimeAddonManager>>,
    pub content_imports: OnceLock<Arc<ContentImportService>>,
    extensions: Mutex<HashMap<&'static str, Arc<dyn Any + Send + Sync>>>,
}

impl AppCache {
    /// The value cached under `key`, built by `init` on first use.
    pub fn get_or_init<T: Any + Send + Sync>(&self, key: &'static str, init: impl FnOnce() -> Arc<T>) -> Arc<T> {
        if let Some(found) = self.get::<T>(key) {
            return found;
        }
        let value = init();
        let mut extensions = self.extensions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = extensions
            .entry(key)
            .or_insert_with(|| value.clone() as Arc<dyn Any + Send + Sync>);
        entry.clone().downcast::<T>().unwrap_or(value)
    }

    pub fn get<T: Any + Send + Sync>(&self, key: &'static str) -> Option<Arc<T>> {
        let extensions = self.extensions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        extensions
            .get(key)
            .cloned()
            .and_then(|value| value.downcast::<T>().ok())
    }

    /// Replaces the value under `key` (tests use it as Python tests assigned `app.state.<name>`).
    pub fn set<T: Any + Send + Sync>(&self, key: &'static str, value: Arc<T>) {
        let mut extensions = self.extensions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        extensions.insert(key, value as Arc<dyn Any + Send + Sync>);
    }
}

/// The axum state shared by every router: the composition root, the effective settings, the request gate and
/// the per-app caches. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    pub services: Arc<Services>,
    pub settings: Arc<Settings>,
    pub settings_database_path: PathBuf,
    /// The request gate (headless guard with its optional API token, or the desktop gate); kept out of `Debug`.
    pub tokens: Arc<dyn RequestGate>,
    pub cache: Arc<AppCache>,
}

impl AppState {
    pub fn new(services: Arc<Services>, settings: Arc<Settings>, tokens: Arc<dyn RequestGate>) -> Self {
        let settings_database_path = settings_database_path(&settings);
        Self {
            services,
            settings,
            settings_database_path,
            tokens,
            cache: Arc::new(AppCache::default()),
        }
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppState")
            .field("settings_database_path", &self.settings_database_path)
            .finish_non_exhaustive()
    }
}

/// The desktop host's pieces, which live in `bento-cli` (`interfaces/desktop/`) and therefore are handed in.
pub struct DesktopIntegration {
    /// `DesktopSecurityMiddleware` built from `DesktopSecurityConfig::from_environ`.
    pub gate: Arc<dyn RequestGate>,
    /// `DesktopSecurityConfig.origin`: the single CORS origin in desktop mode.
    pub origin: String,
}

/// Python `create_app` keyword arguments.
pub struct CreateAppOptions {
    /// The composition root; built with `Services::new(settings)` when absent.
    pub services: Option<Arc<Services>>,
    /// Replaces the process environment for the headless request guard (embedded hosts pass their own
    /// configuration). `None` reads `std::env`.
    pub guard_environ: Option<HashMap<String, String>>,
    /// Required when `settings.runtime_mode == "desktop"`.
    pub desktop: Option<DesktopIntegration>,
    /// `interfaces/desktop/routes.py` router, mounted at `/api/desktop` (not in the schema).
    pub desktop_router: Option<Router<AppState>>,
    /// `false` serves no schema (the schema is exported at build time).
    pub openapi: bool,
}

impl Default for CreateAppOptions {
    fn default() -> Self {
        Self {
            services: None,
            guard_environ: None,
            desktop: None,
            desktop_router: None,
            openapi: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CreateAppError {
    #[error(transparent)]
    Guard(#[from] RequestGuardConfigError),
    #[error("desktop mode needs the desktop security gate (DesktopIntegration)")]
    DesktopIntegrationMissing,
    #[error(transparent)]
    Settings(#[from] bento_infrastructure::settings::SettingsError),
    #[error("{0}")]
    Services(bento_domain::errors::DomainError),
}

/// Builds the application (`Router` with its state applied).
pub fn create_app(settings: Option<Arc<Settings>>, options: CreateAppOptions) -> Result<Router, CreateAppError> {
    let settings: Arc<Settings> = match settings {
        Some(settings) => settings,
        None => bento_infrastructure::settings::get_settings()?,
    };
    let services: Arc<Services> = match options.services {
        Some(services) => services,
        None => Arc::new(Services::new((*settings).clone()).map_err(CreateAppError::Services)?),
    };
    let (state, origins) = build_state(services, settings, options.guard_environ, options.desktop)?;
    Ok(create_app_with_state(
        state,
        origins,
        options.desktop_router,
        options.openapi,
    ))
}

/// The state and CORS origins `create_app` uses; tests build the state, set overrides on `state.cache`, then call
/// [`create_app_with_state`].
pub fn build_state(
    services: Arc<Services>,
    settings: Arc<Settings>,
    guard_environ: Option<HashMap<String, String>>,
    desktop: Option<DesktopIntegration>,
) -> Result<(AppState, Vec<String>), CreateAppError> {
    bento_adapters::sync::configure_change_capture(settings.storage_backend.as_str() != "local");
    let web_port = settings.web_port;
    let mut origins = vec![
        format!("http://127.0.0.1:{web_port}"),
        format!("http://localhost:{web_port}"),
    ];
    let gate: Arc<dyn RequestGate> = if settings.runtime_mode.as_str() == "desktop" {
        let desktop = desktop.ok_or(CreateAppError::DesktopIntegrationMissing)?;
        origins = vec![desktop.origin];
        desktop.gate
    } else {
        let environ = guard_environ.unwrap_or_else(|| std::env::vars().collect());
        Arc::new(LocalRequestGuard::new(
            allowed_hosts_from_environ(&environ),
            api_token_from_environ(&environ)?,
        ))
    };
    Ok((AppState::new(services, settings, gate), origins))
}

pub fn create_app_with_state(
    state: AppState,
    allowed_origins: Vec<String>,
    desktop_router: Option<Router<AppState>>,
    openapi: bool,
) -> Router {
    let mut api = crate::routes::router();
    if let Some(desktop_router) = desktop_router {
        api = api.nest("/desktop", desktop_router);
    }
    let mut app: Router<AppState> = Router::new().nest("/api", api);
    if openapi {
        app = app.route("/openapi.json", get(openapi_json));
    }
    let gate = state.tokens.clone();
    let cors = Arc::new(CorsConfig::new(allowed_origins));
    app.fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
        // Inside CORS, so the web client can still read these rejections.
        .layer(middleware::from_fn_with_state(gate, gate_middleware))
        .layer(middleware::from_fn_with_state(cors, cors_middleware))
        // Uploads stream to disk; sizes are enforced by the use cases (`upload_too_large`), as in Python.
        .layer(DefaultBodyLimit::disable())
}

async fn openapi_json(State(state): State<AppState>) -> Response {
    let mut schema = crate::export_openapi::contract_schema();
    if let Some(info) = schema.get_mut("info").and_then(serde_json::Value::as_object_mut) {
        info.insert("title".into(), state.settings.app_name.clone().into());
        info.insert("version".into(), state.settings.app_version.clone().into());
    }
    axum::Json(schema).into_response()
}

/// Starlette's 404 for unknown paths.
pub async fn not_found() -> Response {
    detail_response(StatusCode::NOT_FOUND, "Not Found")
}

/// Starlette's 405 for a known path with another method.
pub async fn method_not_allowed() -> Response {
    detail_response(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
}

fn detail_response(status: StatusCode, detail: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "detail": detail }))).into_response()
}

// CORS ------------------------------------------------------------------------------------------------------
// Starlette `CORSMiddleware(allow_origins=[...], allow_credentials=False, allow_methods=["*"], allow_headers=["*"])`.

const CORS_ALLOW_METHODS: &str = "DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT";
const CORS_MAX_AGE: &str = "600";

#[derive(Debug, Clone)]
pub struct CorsConfig {
    allowed_origins: Vec<String>,
}

impl CorsConfig {
    pub fn new(allowed_origins: Vec<String>) -> Self {
        Self { allowed_origins }
    }

    fn is_allowed_origin(&self, origin: &str) -> bool {
        self.allowed_origins.iter().any(|allowed| allowed == origin)
    }
}

pub async fn cors_middleware(State(config): State<Arc<CorsConfig>>, request: Request, next: Next) -> Response {
    let Some(origin) = request.headers().get(header::ORIGIN).cloned() else {
        return next.run(request).await;
    };
    let origin_text = origin.to_str().unwrap_or_default().to_string();
    if request.method() == Method::OPTIONS && request.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) {
        return preflight_response(&config, &origin, &origin_text, request.headers());
    }
    let mut response = next.run(request).await;
    if config.is_allowed_origin(&origin_text) {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        add_vary_origin(headers);
    }
    response
}

fn preflight_response(config: &CorsConfig, origin: &HeaderValue, origin_text: &str, request: &HeaderMap) -> Response {
    let allowed = config.is_allowed_origin(origin_text);
    let mut headers = HeaderMap::new();
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static(CORS_ALLOW_METHODS),
    );
    headers.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static(CORS_MAX_AGE));
    if allowed {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    // allow_headers=["*"]: echo what the browser asked for.
    match request.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
        Some(requested) => {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested.clone());
        }
        None => {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Accept, Accept-Language, Content-Language, Content-Type"),
            );
        }
    }
    let (status, body) = if allowed {
        (StatusCode::OK, "OK")
    } else {
        (StatusCode::BAD_REQUEST, "Disallowed CORS origin")
    };
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn add_vary_origin(headers: &mut HeaderMap) {
    let existing = headers
        .get(header::VARY)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let value = match existing {
        Some(vary) if !vary.is_empty() => format!("{vary}, Origin"),
        _ => "Origin".to_string(),
    };
    if let Ok(value) = HeaderValue::from_str(&value) {
        headers.insert(header::VARY, value);
    }
}

// Server ----------------------------------------------------------------------------------------------------

/// The desktop host reads the API port only from this single stdout line (`BENTO_API_READY {"port":N}`).
pub const READY_PREFIX: &str = "BENTO_API_READY ";
pub const LOOPBACK_BIND_HOSTS: [&str; 2] = ["127.0.0.1", "::1"];

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("Only loopback listeners are allowed")]
    NotLoopback,
    #[error("invalid listen address {0}")]
    InvalidAddress(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub fn announce_ready(port: u16) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{READY_PREFIX}{{\"port\":{port}}}");
    let _ = stdout.flush();
}

/// Binds a loopback socket on a port chosen by the OS (desktop sidecar, headless `--ephemeral`), announces it once
/// the socket listens, and serves until `shutdown` resolves.
pub async fn serve_ephemeral(
    app: Router,
    host: &str,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    if !LOOPBACK_BIND_HOSTS.contains(&host) {
        return Err(ServeError::NotLoopback);
    }
    let listener = bind(host, 0).await?;
    let port = listener.local_addr()?.port();
    announce_ready(port);
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    Ok(())
}

/// Serves on a fixed `host:port` (plain headless runs, Docker).
pub async fn serve(
    app: Router,
    host: &str,
    port: u16,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    let listener = bind(host, port).await?;
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    Ok(())
}

async fn bind(host: &str, port: u16) -> Result<tokio::net::TcpListener, ServeError> {
    let ip: IpAddr = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse()
        .map_err(|_| ServeError::InvalidAddress(host.into()))?;
    Ok(tokio::net::TcpListener::bind(SocketAddr::new(ip, port)).await?)
}

/// `python -m bento.interfaces.http.main`: the desktop launcher's `api` command lives in `bento-cli`
/// (`bento-sidecar api`); this entry serves the headless API on an ephemeral loopback port.
pub async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let settings: Arc<Settings> = bento_infrastructure::settings::get_settings()?;
    let host = settings.host.clone();
    let app = create_app(Some(settings), CreateAppOptions::default())?;
    serve_ephemeral(app, &host, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use tower::ServiceExt;

    fn cors_app(origins: Vec<String>) -> Router {
        let cors = Arc::new(CorsConfig::new(origins));
        Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .route(
                "/api/pairing/host",
                post(|| async { (StatusCode::FORBIDDEN, "rejected") }),
            )
            .layer(middleware::from_fn_with_state(cors, cors_middleware))
    }

    fn options(uri: &str, origin: &str, extra: &[(&str, &str)]) -> Request {
        let mut builder = Request::builder().method("OPTIONS").uri(uri).header("origin", origin);
        for (name, value) in extra {
            builder = builder.header(*name, *value);
        }
        builder.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn cors_allows_the_configured_web_port() {
        let app = cors_app(vec!["http://127.0.0.1:5174".into(), "http://localhost:5174".into()]);
        let allowed = app
            .clone()
            .oneshot(options(
                "/api/health",
                "http://127.0.0.1:5174",
                &[("access-control-request-method", "GET")],
            ))
            .await
            .unwrap();
        assert_eq!(
            allowed.headers()["access-control-allow-origin"],
            "http://127.0.0.1:5174"
        );
        let blocked = app
            .oneshot(options(
                "/api/health",
                "http://127.0.0.1:5173",
                &[("access-control-request-method", "GET")],
            ))
            .await
            .unwrap();
        assert!(!blocked.headers().contains_key("access-control-allow-origin"));
    }

    #[tokio::test]
    async fn rejections_keep_cors_headers_for_the_web_origin() {
        let origin = "http://127.0.0.1:5173";
        let app = cors_app(vec![origin.into()]);
        let preflight = app
            .clone()
            .oneshot(options(
                "/api/pairing/host",
                origin,
                &[
                    ("access-control-request-method", "POST"),
                    ("access-control-request-headers", "content-type,x-bento-client"),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::OK);
        let allowed_headers = preflight.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .to_lowercase();
        assert!(allowed_headers.contains("x-bento-client"));
        let rejected = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/pairing/host")
                    .header("origin", origin)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert_eq!(rejected.headers()["access-control-allow-origin"], origin);
        let foreign = app
            .oneshot(options(
                "/api/pairing/host",
                "https://evil.example",
                &[
                    ("access-control-request-method", "POST"),
                    ("access-control-request-headers", "x-bento-client"),
                ],
            ))
            .await
            .unwrap();
        assert!(!foreign.headers().contains_key("access-control-allow-origin"));
    }

    #[test]
    fn ready_line_has_no_spaces_in_the_json() {
        assert_eq!(
            format!("{READY_PREFIX}{{\"port\":{}}}", 4321),
            "BENTO_API_READY {\"port\":4321}"
        );
    }

    #[test]
    fn app_cache_keeps_the_first_value() {
        let cache = AppCache::default();
        let first = cache.get_or_init("k", || Arc::new(1_u32));
        let second = cache.get_or_init("k", || Arc::new(2_u32));
        assert_eq!((*first, *second), (1, 1));
        cache.set("k", Arc::new(3_u32));
        assert_eq!(cache.get::<u32>("k").map(|value| *value), Some(3));
    }

    #[tokio::test]
    async fn serve_ephemeral_refuses_non_loopback_hosts() {
        let result = serve_ephemeral(Router::new(), "0.0.0.0", async {}).await;
        assert!(matches!(result, Err(ServeError::NotLoopback)));
    }
}
