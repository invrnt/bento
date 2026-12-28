//! HTTP client for the local Bento API: auth headers, error mapping, and retries for idempotent GETs.

use std::path::Path;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Method, Response};
use serde_json::{Map, Value, json};

use crate::errors::{CliError, EXIT_UNREACHABLE};

pub const CLIENT_HEADER: &str = "X-Bento-Client";
pub const CLIENT_HEADER_VALUE: &str = "web";
const RETRY_STATUSES: &[u16] = &[502, 503, 504];
const ROUTE_MISSING: &str = "endpoint_not_available";
const AUTH_CODES: &[&str] = &["api_token_required", "desktop_auth_required", "desktop_origin_rejected"];
const STREAM_CHUNK: usize = 1024 * 1024;

/// One file of a multipart upload.
#[derive(Debug, Clone)]
pub struct UploadFile {
    pub field: String,
    pub name: String,
    pub path: std::path::PathBuf,
    pub mime: String,
}

#[derive(Clone)]
pub struct BentoClient {
    pub base_url: String,
    http: reqwest::Client,
    timeout: f64,
    get_retries: u32,
}

impl std::fmt::Debug for BentoClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never prints the token.
        f.debug_struct("BentoClient").field("base_url", &self.base_url).finish()
    }
}

pub fn default_headers(token: Option<&str>, version: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-bento-client"),
        HeaderValue::from_static(CLIENT_HEADER_VALUE),
    );
    if let Ok(agent) = HeaderValue::from_str(&format!("bento-cli/{version}")) {
        headers.insert(USER_AGENT, agent);
    }
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        if let Ok(mut value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
    }
    headers
}

impl BentoClient {
    pub fn new(base_url: &str, token: Option<&str>, version: &str, timeout: f64) -> Result<Self, CliError> {
        Self::with_retries(base_url, token, version, timeout, 2)
    }

    pub fn with_retries(
        base_url: &str,
        token: Option<&str>,
        version: &str,
        timeout: f64,
        get_retries: u32,
    ) -> Result<Self, CliError> {
        let base_url = base_url.trim_end_matches('/').to_string();
        let http = reqwest::Client::builder()
            .default_headers(default_headers(token, version))
            .connect_timeout(Duration::from_secs_f64(timeout.clamp(0.1, 10.0)))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| unreachable(&base_url, Some("ClientBuildError")))?;
        Ok(Self {
            base_url,
            http,
            timeout,
            get_retries,
        })
    }

    pub fn close(&self) {}

    // JSON calls ------------------------------------------------------------------------------

    pub async fn get(&self, path: &str, params: Option<Value>) -> Result<Value, CliError> {
        self.request("GET", path, params, None, None).await
    }

    pub async fn post(&self, path: &str, json: Option<Value>) -> Result<Value, CliError> {
        self.request("POST", path, None, json, None).await
    }

    pub async fn patch(&self, path: &str, json: Option<Value>) -> Result<Value, CliError> {
        self.request("PATCH", path, None, json, None).await
    }

    pub async fn put(&self, path: &str, json: Option<Value>) -> Result<Value, CliError> {
        self.request("PUT", path, None, json, None).await
    }

    pub async fn delete(&self, path: &str, json: Option<Value>) -> Result<Value, CliError> {
        self.request("DELETE", path, None, json, None).await
    }

    pub async fn request(
        &self,
        method: &str,
        path: &str,
        params: Option<Value>,
        json: Option<Value>,
        timeout: Option<f64>,
    ) -> Result<Value, CliError> {
        let response = self.send(method, path, params, json, timeout, true).await?;
        read_json(response, &self.base_url).await
    }

    fn url(&self, path: &str, params: Option<&Value>) -> Result<url::Url, CliError> {
        let mut url = url::Url::parse(&format!("{}{}", self.base_url, api_path(path)))
            .map_err(|_| unreachable(&self.base_url, Some("InvalidURL")))?;
        let clean = clean_params(params);
        if !clean.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in clean {
                pairs.append_pair(&key, &value);
            }
        }
        Ok(url)
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        params: Option<Value>,
        json: Option<Value>,
        timeout: Option<f64>,
        raise_for_status: bool,
    ) -> Result<Response, CliError> {
        let method_upper = method.to_ascii_uppercase();
        let http_method = Method::from_bytes(method_upper.as_bytes())
            .map_err(|_| crate::errors::usage("Unknown HTTP method", Map::new()))?;
        let is_get = method_upper == "GET";
        let attempts = 1 + if is_get { self.get_retries } else { 0 };
        let url = self.url(path, params.as_ref())?;
        let limit = Duration::from_secs_f64(timeout.unwrap_or(self.timeout).max(0.1));
        for attempt in 0..attempts {
            let mut builder = self.http.request(http_method.clone(), url.clone()).timeout(limit);
            if let Some(body) = json.as_ref().filter(|_| !is_get) {
                builder = builder.json(body);
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(error) => {
                    if attempt + 1 < attempts {
                        tokio::time::sleep(Duration::from_secs_f64(0.3 * f64::from(attempt + 1))).await;
                        continue;
                    }
                    return Err(unreachable(&self.base_url, Some(transport_reason(&error))));
                }
            };
            let status = response.status().as_u16();
            if RETRY_STATUSES.contains(&status) && attempt + 1 < attempts {
                tokio::time::sleep(Duration::from_secs_f64(0.3 * f64::from(attempt + 1))).await;
                continue;
            }
            if raise_for_status && status >= 400 {
                return Err(api_error(response).await);
            }
            return Ok(response);
        }
        Err(unreachable(&self.base_url, None))
    }

    /// A streaming GET/POST whose body the caller reads with `Response::chunk()`; errors are mapped first.
    pub async fn stream(&self, method: &str, path: &str, params: Option<Value>) -> Result<Response, CliError> {
        self.stream_with_headers(method, path, params, HeaderMap::new()).await
    }

    /// [`Self::stream`] with extra request headers (e.g. `Range`).
    pub async fn stream_with_headers(
        &self,
        method: &str,
        path: &str,
        params: Option<Value>,
        headers: HeaderMap,
    ) -> Result<Response, CliError> {
        let method_upper = method.to_ascii_uppercase();
        let http_method = Method::from_bytes(method_upper.as_bytes())
            .map_err(|_| crate::errors::usage("Unknown HTTP method", Map::new()))?;
        let url = self.url(path, params.as_ref())?;
        // Downloads can take long; only the connect phase is bounded.
        let response = self
            .http
            .request(http_method, url)
            .headers(headers)
            .send()
            .await
            .map_err(|error| unreachable(&self.base_url, Some(transport_reason(&error))))?;
        if response.status().as_u16() >= 400 {
            return Err(api_error(response).await);
        }
        Ok(response)
    }

    /// Streaming multipart upload of one local file plus text fields.
    pub async fn upload_file(
        &self,
        path: &str,
        file: &UploadFile,
        fields: &[(String, String)],
        timeout: Option<f64>,
    ) -> Result<Value, CliError> {
        let handle = tokio::fs::File::open(&file.path).await.map_err(local_read_error)?;
        let length = handle.metadata().await.map_err(local_read_error)?.len();
        let stream = futures::stream::unfold(handle, |mut handle| async move {
            use tokio::io::AsyncReadExt;
            let mut buffer = vec![0u8; STREAM_CHUNK];
            match handle.read(&mut buffer).await {
                Ok(0) => None,
                Ok(read) => {
                    buffer.truncate(read);
                    Some((Ok::<Vec<u8>, std::io::Error>(buffer), handle))
                }
                Err(error) => Some((Err(error), handle)),
            }
        });
        let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), length)
            .file_name(file.name.clone())
            .mime_str(&file.mime)
            .map_err(|_| crate::errors::usage("Invalid MIME type", Map::new()))?;
        let mut form = reqwest::multipart::Form::new();
        for (key, value) in fields {
            form = form.text(key.clone(), value.clone());
        }
        form = form.part(file.field.clone(), part);
        let url = self.url(path, None)?;
        let limit = Duration::from_secs_f64(timeout.unwrap_or(self.timeout).max(0.1));
        let response = self
            .http
            .post(url)
            .timeout(limit)
            .multipart(form)
            .send()
            .await
            .map_err(|error| unreachable(&self.base_url, Some(transport_reason(&error))))?;
        if response.status().as_u16() >= 400 {
            return Err(api_error(response).await);
        }
        read_json(response, &self.base_url).await
    }
}

fn local_read_error(error: std::io::Error) -> CliError {
    CliError::new("local_read_failed", &error.to_string(), Map::new(), Some(1))
}

fn transport_reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "TimeoutException"
    } else if error.is_connect() {
        "ConnectError"
    } else if error.is_request() {
        "RequestError"
    } else {
        "TransportError"
    }
}

pub fn api_path(path: &str) -> String {
    if path.starts_with("/api/") || path == "/api" {
        return path.to_string();
    }
    if path.starts_with('/') {
        format!("/api{path}")
    } else {
        format!("/api/{path}")
    }
}

/// Query parameters without `None`, booleans as `true`/`false`.
pub fn clean_params(params: Option<&Value>) -> Vec<(String, String)> {
    let Some(Value::Object(map)) = params else {
        return Vec::new();
    };
    let mut clean = Vec::new();
    for (key, value) in map {
        match value {
            Value::Null => {}
            Value::Bool(flag) => clean.push((key.clone(), if *flag { "true" } else { "false" }.to_string())),
            Value::String(text) => clean.push((key.clone(), text.clone())),
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::Null => {}
                        Value::String(text) => clean.push((key.clone(), text.clone())),
                        other => clean.push((key.clone(), other.to_string())),
                    }
                }
            }
            other => clean.push((key.clone(), other.to_string())),
        }
    }
    clean
}

/// JSON body, `None` when empty, or `{"content": text}` when it is not JSON.
pub fn decode_json(body: &[u8]) -> Value {
    if body.is_empty() {
        return Value::Null;
    }
    serde_json::from_slice(body).unwrap_or_else(|_| json!({"content": String::from_utf8_lossy(body)}))
}

async fn read_json(response: Response, base_url: &str) -> Result<Value, CliError> {
    let body = response
        .bytes()
        .await
        .map_err(|error| unreachable(base_url, Some(transport_reason(&error))))?;
    Ok(decode_json(&body))
}

pub fn unreachable(base_url: &str, reason: Option<&str>) -> CliError {
    let mut details = Map::new();
    details.insert("url".into(), Value::String(base_url.to_string()));
    if let Some(reason) = reason {
        details.insert("reason".into(), Value::String(reason.to_string()));
    }
    CliError::new(
        "bento_unreachable",
        "Bento is not reachable",
        details,
        Some(EXIT_UNREACHABLE),
    )
}

pub async fn api_error(response: Response) -> CliError {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let path = response.url().path().to_string();
    let body = response.bytes().await.map(|bytes| bytes.to_vec()).unwrap_or_default();
    error_from_parts(status, retry_after.as_deref(), &path, &body)
}

/// The mapping of an error response (status, `Retry-After`, request path, body) to a `CliError`.
pub fn error_from_parts(status: u16, retry_after: Option<&str>, path: &str, body: &[u8]) -> CliError {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    if let Some(Value::Object(body)) = parsed {
        if let Some(Value::Object(error)) = body.get("error") {
            if let Some(Value::String(code)) = error.get("code") {
                let mut details = match error.get("details") {
                    Some(Value::Object(details)) => details.clone(),
                    _ => Map::new(),
                };
                if status == 429 && !details.contains_key("retry_after_seconds") {
                    if let Some(seconds) = retry_after.and_then(|value| value.trim().parse::<i64>().ok()) {
                        details.insert("retry_after_seconds".into(), json!(seconds));
                    }
                }
                let exit_code = AUTH_CODES.contains(&code.as_str()).then_some(EXIT_UNREACHABLE);
                let message = match error.get("message") {
                    Some(Value::String(m)) if !m.is_empty() => m.clone(),
                    Some(Value::Null) | None => code.clone(),
                    Some(Value::String(_)) => code.clone(),
                    Some(other) => other.to_string(),
                };
                return CliError::with_status(code, &message, details, exit_code, Some(status));
            }
        }
        let detail = body.get("detail");
        if let Some(Value::Object(detail)) = detail {
            if let Some(Value::String(code)) = detail.get("code") {
                let exit_code = AUTH_CODES.contains(&code.as_str()).then_some(EXIT_UNREACHABLE);
                let message = detail
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .unwrap_or(code)
                    .to_string();
                return CliError::with_status(code, &message, Map::new(), exit_code, Some(status));
            }
        }
        let detail_text = detail.and_then(Value::as_str);
        if (status == 404 && detail_text == Some("Not Found"))
            || (status == 405 && detail_text == Some("Method Not Allowed"))
        {
            let mut details = Map::new();
            details.insert("path".into(), Value::String(path.to_string()));
            return CliError::with_status(
                ROUTE_MISSING,
                "This Bento version does not provide this endpoint; update Bento",
                details,
                Some(1),
                Some(status),
            );
        }
        if status == 422 {
            if let Some(Value::Array(items)) = detail {
                let fields: Vec<Value> = items
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|item| {
                        let parts: Vec<String> = item
                            .get("loc")
                            .and_then(Value::as_array)
                            .map(|loc| {
                                loc.iter()
                                    .filter(|part| part.as_str() != Some("body"))
                                    .map(|part| match part {
                                        Value::String(s) => s.clone(),
                                        other => other.to_string(),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Value::String(parts.join("."))
                    })
                    .collect();
                let mut details = Map::new();
                details.insert("fields".into(), Value::Array(fields));
                return CliError::with_status(
                    "request_validation_failed",
                    "The API rejected the request",
                    details,
                    Some(2),
                    Some(status),
                );
            }
        }
    }
    let mut details = Map::new();
    details.insert("status".into(), json!(status));
    CliError::with_status("http_error", &format!("HTTP {status}"), details, None, Some(status))
}

/// MIME type from a file name (`mimetypes.guess_type`), `application/octet-stream` when unknown.
pub fn guess_mime(name: &str) -> String {
    mime_guess::from_path(Path::new(name))
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn api_error_shapes() {
        let domain = error_from_parts(
            409,
            None,
            "/api/x",
            &body(
                json!({"error": {"code": "path_ambiguous", "message": "m", "details": {"candidates": []}, "request_id": "r"}}),
            ),
        );
        assert_eq!(domain.code, "path_ambiguous");
        assert_eq!(domain.exit_code, 4);
        assert_eq!(Value::Object(domain.details), json!({"candidates": []}));
        let flood = error_from_parts(
            429,
            Some("17"),
            "/api/x",
            &body(json!({"error": {"code": "telegram_flood_wait", "message": "m", "details": {}}})),
        );
        assert_eq!(flood.exit_code, 8);
        assert_eq!(flood.details["retry_after_seconds"], 17);
        let missing = error_from_parts(404, None, "/api/x", &body(json!({"detail": "Not Found"})));
        assert_eq!(missing.code, "endpoint_not_available");
        assert_eq!(missing.exit_code, 1);
        let schema = error_from_parts(
            422,
            None,
            "/api/x",
            &body(json!({"detail": [{"loc": ["body", "name"], "msg": "x"}]})),
        );
        assert_eq!(schema.exit_code, 2);
        assert_eq!(schema.details["fields"], json!(["name"]));
        let desktop = error_from_parts(
            401,
            None,
            "/api/x",
            &body(json!({"detail": {"code": "desktop_auth_required", "message": "Request rejected"}})),
        );
        assert_eq!(desktop.code, "desktop_auth_required");
        assert_eq!(desktop.exit_code, 5);
        let token = error_from_parts(
            401,
            None,
            "/api/x",
            &body(json!({"error": {"code": "api_token_required", "message": "m", "details": {}}})),
        );
        assert_eq!(token.exit_code, 5);
        let other = error_from_parts(500, None, "/api/x", b"oops");
        assert_eq!(other.code, "http_error");
        assert_eq!(other.exit_code, 1);
    }

    #[test]
    fn paths_and_params() {
        assert_eq!(api_path("/health"), "/api/health");
        assert_eq!(api_path("health"), "/api/health");
        assert_eq!(api_path("/api/x"), "/api/x");
        let clean = clean_params(Some(&json!({"a": null, "b": true, "c": 3, "d": "x"})));
        assert_eq!(
            clean,
            vec![
                ("b".to_string(), "true".to_string()),
                ("c".into(), "3".into()),
                ("d".into(), "x".into())
            ]
        );
    }

    #[test]
    fn decode_json_fallbacks() {
        assert_eq!(decode_json(b""), Value::Null);
        assert_eq!(decode_json(b"{\"a\":1}"), json!({"a": 1}));
        assert_eq!(decode_json(b"plain"), json!({"content": "plain"}));
    }

    #[test]
    fn debug_never_prints_the_token() {
        let client = BentoClient::new("http://127.0.0.1:1/", Some("secret-token"), "0", 5.0).unwrap();
        assert_eq!(client.base_url, "http://127.0.0.1:1");
        assert!(!format!("{client:?}").contains("secret-token"));
    }
}
