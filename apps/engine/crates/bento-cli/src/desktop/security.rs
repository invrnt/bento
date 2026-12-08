//! Desktop-mode request gate: the renderer origin with the per-launch desktop token, or (when configured) the CLI
//! token with no `Origin`. Plugged into `bento_http::main_module::create_app` as a `RequestGate`.

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;

use bento_adapters::process_secrets;
use bento_http::request_guard::{
    GateRequest, MIN_TOKEN_LENGTH, RequestGate, bearer_credential, compare_digest, unique_header, websocket_denial,
};

pub const TOKEN_ENV: &str = "BENTO_DESKTOP_API_TOKEN";
pub const CLI_TOKEN_ENV: &str = "BENTO_DESKTOP_CLI_TOKEN";
pub const ORIGIN_ENV: &str = "BENTO_DESKTOP_ORIGIN";

#[derive(Clone, PartialEq, Eq)]
pub struct DesktopSecurityConfig {
    pub token: String,
    pub origin: String,
    pub cli_token: Option<String>,
}

impl std::fmt::Debug for DesktopSecurityConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the tokens.
        f.debug_struct("DesktopSecurityConfig")
            .field("origin", &self.origin)
            .field("cli_token", &self.cli_token.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

impl DesktopSecurityConfig {
    /// The per-launch token comes from the process-private holder (the sidecar launcher moves it out of the
    /// environment), falling back to `environ` for embedders and tests.
    pub fn from_environ(environ: &HashMap<String, String>) -> Result<Self, String> {
        let token = process_secrets::get(TOKEN_ENV)
            .or_else(|| environ.get(TOKEN_ENV).cloned())
            .unwrap_or_default();
        let cli_token = process_secrets::get(CLI_TOKEN_ENV)
            .or_else(|| environ.get(CLI_TOKEN_ENV).cloned())
            .unwrap_or_default();
        let origin = environ.get(ORIGIN_ENV).cloned().unwrap_or_default();
        if token.chars().count() < MIN_TOKEN_LENGTH {
            return Err(format!(
                "{TOKEN_ENV} must contain at least {MIN_TOKEN_LENGTH} characters in desktop mode"
            ));
        }
        if !cli_token.trim().is_empty() && cli_token.chars().count() < MIN_TOKEN_LENGTH {
            return Err(format!(
                "{CLI_TOKEN_ENV} must contain at least {MIN_TOKEN_LENGTH} characters"
            ));
        }
        if !valid_origin(&origin) {
            return Err(format!("{ORIGIN_ENV} must contain one exact origin in desktop mode"));
        }
        let cli_token = if cli_token.trim().is_empty() {
            None
        } else {
            Some(cli_token)
        };
        Ok(Self {
            token,
            origin,
            cli_token,
        })
    }
}

/// What the gate decided for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Reject {
        status: u16,
        code: &'static str,
        authenticate: bool,
    },
}

/// Authenticate every desktop API request and WebSocket handshake without retaining secrets in app state.
///
/// Accepted: the exact renderer `Origin` with the desktop token, or (when configured) **no** `Origin` header
/// with the CLI token. Browsers always send `Origin` on cross-origin and non-GET requests, so a page cannot
/// use the CLI path; an `Origin` together with the CLI token is rejected outright.
pub struct DesktopSecurityMiddleware {
    token: Vec<u8>,
    cli_token: Option<Vec<u8>>,
    origin: Vec<u8>,
}

impl std::fmt::Debug for DesktopSecurityMiddleware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopSecurityMiddleware").finish_non_exhaustive()
    }
}

impl DesktopSecurityMiddleware {
    pub fn new(config: &DesktopSecurityConfig) -> Self {
        Self {
            token: config.token.as_bytes().to_vec(),
            cli_token: config.cli_token.as_ref().map(|token| token.as_bytes().to_vec()),
            origin: config.origin.as_bytes().to_vec(),
        }
    }

    pub fn decide(&self, method: &Method, headers: &HeaderMap, websocket: bool) -> Decision {
        let credential = bearer_credential(headers);
        let has_origin = headers.contains_key(header::ORIGIN);
        if let Some(cli_token) = &self.cli_token {
            let is_cli_token = credential
                .as_ref()
                .is_some_and(|credential| compare_digest(credential, cli_token));
            if is_cli_token && !has_origin {
                return Decision::Allow;
            }
            if is_cli_token {
                return Decision::Reject {
                    status: 403,
                    code: "desktop_origin_rejected",
                    authenticate: false,
                };
            }
            if !has_origin {
                return Decision::Reject {
                    status: 401,
                    code: "desktop_auth_required",
                    authenticate: true,
                };
            }
        }
        let origin_ok = unique_header(headers, header::ORIGIN.as_str())
            .is_some_and(|origin| compare_digest(origin.as_bytes(), &self.origin));
        if !origin_ok {
            return Decision::Reject {
                status: 403,
                code: "desktop_origin_rejected",
                authenticate: false,
            };
        }
        // Browser CORS preflight requests cannot carry the requested bearer token.
        // Exact-origin validation still prevents an untrusted renderer from probing it.
        if !websocket && method == Method::OPTIONS {
            return Decision::Allow;
        }
        match credential {
            Some(credential) if compare_digest(&credential, &self.token) => Decision::Allow,
            _ => Decision::Reject {
                status: 401,
                code: "desktop_auth_required",
                authenticate: true,
            },
        }
    }
}

impl RequestGate for DesktopSecurityMiddleware {
    fn check(&self, request: &GateRequest<'_>) -> Option<Response> {
        match self.decide(request.method, request.headers, request.websocket) {
            Decision::Allow => None,
            Decision::Reject {
                status,
                code,
                authenticate,
            } => {
                if request.websocket {
                    // Closing before accepting makes the server answer the handshake with 403.
                    return Some(websocket_denial());
                }
                Some(reject_response(status, code, authenticate))
            }
        }
    }
}

pub fn reject_response(status: u16, code: &str, authenticate: bool) -> Response {
    let body = format!("{{\"detail\":{{\"code\":\"{code}\",\"message\":\"Request rejected\"}}}}");
    let length = body.len();
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    if authenticate {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

fn valid_origin(value: &str) -> bool {
    if value.is_empty() || !value.is_ascii() || value != value.trim_end_matches('/') {
        return false;
    }
    let Ok(parsed) = url::Url::parse(value) else {
        return false;
    };
    // `urlsplit`: scheme and netloc present, no credentials, empty path, no query or fragment.
    let netloc_present = parsed.host_str().is_some_and(|host| !host.is_empty());
    let raw_path = value
        .splitn(2, "://")
        .nth(1)
        .map(|rest| rest.find('/').map(|i| &rest[i..]).unwrap_or(""))
        .unwrap_or("");
    netloc_present
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && (raw_path.is_empty() || raw_path == "/")
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && value.contains("://")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "t0123456789abcdef0123456789abcdef";
    const CLI: &str = "c0123456789abcdef0123456789abcdef";
    const ORIGIN: &str = "app://bento";

    fn gate(cli: bool) -> DesktopSecurityMiddleware {
        DesktopSecurityMiddleware::new(&DesktopSecurityConfig {
            token: TOKEN.into(),
            origin: ORIGIN.into(),
            cli_token: cli.then(|| CLI.to_string()),
        })
    }

    fn headers(origin: Option<&str>, bearer: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(origin) = origin {
            map.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        }
        if let Some(bearer) = bearer {
            map.insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {bearer}")).unwrap(),
            );
        }
        map
    }

    #[test]
    fn renderer_and_cli_paths() {
        let gate = gate(true);
        assert_eq!(
            gate.decide(&Method::GET, &headers(Some(ORIGIN), Some(TOKEN)), false),
            Decision::Allow
        );
        assert_eq!(
            gate.decide(&Method::GET, &headers(None, Some(CLI)), false),
            Decision::Allow
        );
        assert!(matches!(
            gate.decide(&Method::GET, &headers(Some(ORIGIN), Some(CLI)), false),
            Decision::Reject {
                status: 403,
                code: "desktop_origin_rejected",
                ..
            }
        ));
        assert!(matches!(
            gate.decide(&Method::GET, &headers(None, Some(TOKEN)), false),
            Decision::Reject {
                status: 401,
                code: "desktop_auth_required",
                authenticate: true
            }
        ));
        assert!(matches!(
            gate.decide(&Method::GET, &headers(Some("https://evil.example"), Some(TOKEN)), false),
            Decision::Reject { status: 403, .. }
        ));
        assert_eq!(
            gate.decide(&Method::OPTIONS, &headers(Some(ORIGIN), None), false),
            Decision::Allow
        );
        assert!(matches!(
            gate.decide(&Method::GET, &headers(Some(ORIGIN), None), false),
            Decision::Reject { status: 401, .. }
        ));
    }

    #[test]
    fn without_cli_token_an_origin_is_required() {
        let gate = gate(false);
        assert!(matches!(
            gate.decide(&Method::GET, &headers(None, Some(CLI)), false),
            Decision::Reject {
                status: 403,
                code: "desktop_origin_rejected",
                ..
            }
        ));
    }

    #[test]
    fn config_validation() {
        let mut env = HashMap::new();
        env.insert(TOKEN_ENV.to_string(), TOKEN.to_string());
        env.insert(ORIGIN_ENV.to_string(), ORIGIN.to_string());
        let config = DesktopSecurityConfig::from_environ(&env).unwrap();
        assert_eq!(config.cli_token, None);
        assert!(!format!("{config:?}").contains(TOKEN));
        env.insert(CLI_TOKEN_ENV.into(), "short".into());
        assert!(DesktopSecurityConfig::from_environ(&env).is_err());
        env.remove(CLI_TOKEN_ENV);
        env.insert(ORIGIN_ENV.into(), "app://bento/".into());
        assert!(DesktopSecurityConfig::from_environ(&env).is_err());
        env.insert(ORIGIN_ENV.into(), "http://127.0.0.1:5173/path".into());
        assert!(DesktopSecurityConfig::from_environ(&env).is_err());
        env.insert(ORIGIN_ENV.into(), "http://127.0.0.1:5173".into());
        assert!(DesktopSecurityConfig::from_environ(&env).is_ok());
    }

    #[test]
    fn rejections_use_the_detail_shape() {
        let response = reject_response(401, "desktop_auth_required", true);
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
}
