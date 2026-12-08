//! Port of `bento/adapters/runtime/local_http.py`.
//!
//! A tiny blocking HTTP/1.1 JSON client for the local embedding server.
//!
//! Speaks to `http://127.0.0.1:<port>` and to `http+unix://<socket path>` (Linux/macOS). Callers run it in a
//! blocking thread (`spawn_blocking`). Errors carry the status and at most the server's short error message,
//! never the request body.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use percent_encoding::percent_decode_str;
use serde_json::Value;

pub const UNIX_SCHEME: &str = "http+unix://";
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ERROR_MESSAGE: usize = 200;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// The server could not be reached (`status` is `None`) or answered with an unusable body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct LocalHttpError {
    pub message: String,
    pub status: Option<u16>,
}

impl LocalHttpError {
    pub fn new(message: impl Into<String>, status: Option<u16>) -> Self {
        Self {
            message: message.into(),
            status,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Result<Value, LocalHttpError> {
        let text = std::str::from_utf8(&self.body)
            .map_err(|_| LocalHttpError::new("The server answered with invalid JSON", Some(self.status)))?;
        serde_json::from_str(text)
            .map_err(|_| LocalHttpError::new("The server answered with invalid JSON", Some(self.status)))
    }

    /// The server's own short error message (llama-server: `{"error": {"message": ...}}`).
    pub fn error_message(&self) -> String {
        let Ok(text) = std::str::from_utf8(&self.body) else {
            return String::new();
        };
        let Ok(payload) = serde_json::from_str::<Value>(text) else {
            return String::new();
        };
        let error = match &payload {
            Value::Object(map) => map.get("error").cloned(),
            _ => None,
        };
        let message = match error {
            Some(Value::Object(map)) => map.get("message").cloned(),
            other => other,
        };
        match message {
            Some(value) if truthy(&value) => python_str(&value).chars().take(MAX_ERROR_MESSAGE).collect(),
            _ => String::new(),
        }
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn python_str(value: &Value) -> String {
    match value {
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn unix_base_url(socket_path: &str) -> String {
    format!("{UNIX_SCHEME}{socket_path}")
}

pub fn is_unix_url(base_url: &str) -> bool {
    base_url.starts_with(UNIX_SCHEME)
}

/// Send one request; returns any HTTP status. Fails with `LocalHttpError` only when unreachable (or the answer
/// is too large).
pub fn request(
    base_url: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    api_key: Option<&str>,
    timeout: f64,
) -> Result<HttpResponse, LocalHttpError> {
    let target = parse_target(base_url)?;
    let payload = body.map(|value| value.to_string().into_bytes());
    if let Target::Https { url } = &target {
        return https_request(url, method, path, payload, api_key, timeout);
    }
    let timeout = Duration::from_secs_f64(if timeout > 0.0 { timeout } else { 30.0 });
    let (host_header, prefix) = match &target {
        Target::Tcp { host, port, prefix } => (format_host(host, *port), prefix.clone()),
        Target::Unix { .. } => ("localhost".to_string(), String::new()),
        Target::Https { .. } => unreachable!("handled above"),
    };
    let mut head = format!(
        "{method} {prefix}{path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: application/json\r\nConnection: close\r\nAccept-Encoding: identity\r\n"
    );
    if payload.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        head.push_str(&format!("Authorization: Bearer {key}\r\n"));
    }
    let length = payload.as_ref().map(Vec::len).unwrap_or(0);
    if payload.is_some() || matches!(method, "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    head.push_str("\r\n");

    let unreachable = |kind: &str| LocalHttpError::new(format!("The embedding server is unreachable ({kind})"), None);
    let result = match &target {
        Target::Tcp { host, port, .. } => {
            let stream = connect_tcp(host, *port, timeout).map_err(|err| unreachable(&io_kind(&err)))?;
            exchange(stream, head.as_bytes(), payload.as_deref(), timeout)
        }
        #[cfg(unix)]
        Target::Unix { socket_path } => {
            let stream =
                std::os::unix::net::UnixStream::connect(socket_path).map_err(|err| unreachable(&io_kind(&err)))?;
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            exchange(stream, head.as_bytes(), payload.as_deref(), timeout)
        }
        #[cfg(not(unix))]
        Target::Unix { .. } => return Err(LocalHttpError::new("Unix sockets are not supported here", None)),
        Target::Https { .. } => unreachable!("handled above"),
    };
    match result {
        Ok(response) => Ok(response),
        Err(ExchangeError::Io(kind)) => Err(unreachable(&kind)),
        Err(ExchangeError::TooLarge(status)) => Err(LocalHttpError::new(
            "The embedding server response is too large",
            Some(status),
        )),
    }
}

enum Target {
    Tcp { host: String, port: u16, prefix: String },
    Unix { socket_path: String },
    Https { url: url::Url },
}

fn parse_target(base_url: &str) -> Result<Target, LocalHttpError> {
    if is_unix_url(base_url) {
        let raw = &base_url[UNIX_SCHEME.len()..];
        let socket_path = percent_decode_str(raw).decode_utf8_lossy().into_owned();
        if socket_path.is_empty() {
            return Err(LocalHttpError::new("Malformed unix socket URL", None));
        }
        return Ok(Target::Unix { socket_path });
    }
    let parts = url::Url::parse(base_url).map_err(|_| LocalHttpError::new("Unsupported embedding server URL", None))?;
    let Some(host) = parts.host_str().filter(|h| !h.is_empty()) else {
        return Err(LocalHttpError::new("Unsupported embedding server URL", None));
    };
    match parts.scheme() {
        "http" => Ok(Target::Tcp {
            host: host.trim_start_matches('[').trim_end_matches(']').to_string(),
            port: parts.port().unwrap_or(80),
            prefix: parts.path().trim_end_matches('/').to_string(),
        }),
        "https" => Ok(Target::Https { url: parts }),
        _ => Err(LocalHttpError::new("Unsupported embedding server URL", None)),
    }
}

fn format_host(host: &str, port: u16) -> String {
    let shown = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == 80 { shown } else { format!("{shown}:{port}") }
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address");
    for addr in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                stream.set_read_timeout(Some(timeout))?;
                stream.set_write_timeout(Some(timeout))?;
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last = err,
        }
    }
    Err(last)
}

enum ExchangeError {
    Io(String),
    TooLarge(u16),
}

fn io_kind(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::ConnectionRefused => "ConnectionRefusedError".to_string(),
        std::io::ErrorKind::NotFound => "FileNotFoundError".to_string(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "TimeoutError".to_string(),
        std::io::ErrorKind::ConnectionReset => "ConnectionResetError".to_string(),
        std::io::ErrorKind::PermissionDenied => "PermissionError".to_string(),
        _ => "OSError".to_string(),
    }
}

fn exchange<S: Read + Write>(
    mut stream: S,
    head: &[u8],
    payload: Option<&[u8]>,
    _timeout: Duration,
) -> Result<HttpResponse, ExchangeError> {
    let io = |err: std::io::Error| ExchangeError::Io(io_kind(&err));
    stream.write_all(head).map_err(io)?;
    if let Some(body) = payload {
        stream.write_all(body).map_err(io)?;
    }
    stream.flush().map_err(io)?;
    let mut reader = BufReader::new(stream);
    loop {
        let (status, headers) = read_head(&mut reader)?;
        // `100 Continue` and other interim answers precede the real one.
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        let body = read_body(&mut reader, status, &headers)?;
        return Ok(HttpResponse { status, body });
    }
}

fn read_head<R: BufRead>(reader: &mut R) -> Result<(u16, Vec<(String, String)>), ExchangeError> {
    let mut consumed = 0usize;
    let mut status_line = String::new();
    let read = reader
        .read_line(&mut status_line)
        .map_err(|e| ExchangeError::Io(io_kind(&e)))?;
    if read == 0 {
        return Err(ExchangeError::Io("RemoteDisconnected".to_string()));
    }
    consumed += read;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(ExchangeError::Io("BadStatusLine".to_string()));
    }
    let status: u16 = parts
        .next()
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| ExchangeError::Io("BadStatusLine".to_string()))?;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| ExchangeError::Io(io_kind(&e)))?;
        consumed += read;
        if consumed > MAX_HEADER_BYTES {
            return Err(ExchangeError::Io("LineTooLong".to_string()));
        }
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    Ok((status, headers))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn read_body<R: BufRead>(reader: &mut R, status: u16, headers: &[(String, String)]) -> Result<Vec<u8>, ExchangeError> {
    let io = |err: std::io::Error| ExchangeError::Io(io_kind(&err));
    if status == 204 || status == 304 {
        return Ok(Vec::new());
    }
    let chunked = header(headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        let mut body = Vec::new();
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line).map_err(io)? == 0 {
                return Err(ExchangeError::Io("IncompleteRead".to_string()));
            }
            let size_text = size_line.trim().split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_text, 16).map_err(|_| ExchangeError::Io("IncompleteRead".into()))?;
            if size == 0 {
                // Trailers until the empty line.
                loop {
                    let mut trailer = String::new();
                    let read = reader.read_line(&mut trailer).map_err(io)?;
                    if read == 0 || trailer == "\r\n" || trailer == "\n" {
                        break;
                    }
                }
                return Ok(body);
            }
            if body.len() + size > MAX_RESPONSE_BYTES {
                return Err(ExchangeError::TooLarge(status));
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..]).map_err(io)?;
            let mut crlf = String::new();
            reader.read_line(&mut crlf).map_err(io)?;
        }
    }
    if let Some(length) = header(headers, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        if length > MAX_RESPONSE_BYTES {
            return Err(ExchangeError::TooLarge(status));
        }
        let mut body = vec![0_u8; length];
        reader.read_exact(&mut body).map_err(io)?;
        return Ok(body);
    }
    let mut body = Vec::new();
    reader
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(io)?;
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(ExchangeError::TooLarge(status));
    }
    Ok(body)
}

/// `https` external servers (rare: `embedding_server_url` behind TLS). Runs reqwest on a private
/// current-thread runtime in its own OS thread, so it works from any blocking caller.
fn https_request(
    base: &url::Url,
    method: &str,
    path: &str,
    payload: Option<Vec<u8>>,
    api_key: Option<&str>,
    timeout: f64,
) -> Result<HttpResponse, LocalHttpError> {
    let prefix = base.path().trim_end_matches('/');
    let mut target = base.clone();
    target.set_query(None);
    target.set_fragment(None);
    target.set_path(&format!("{prefix}{path}"));
    let method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|_| LocalHttpError::new("Unsupported HTTP method", None))?;
    let api_key = api_key.filter(|k| !k.is_empty()).map(str::to_string);
    let timeout = Duration::from_secs_f64(if timeout > 0.0 { timeout } else { 30.0 });
    let worker = std::thread::spawn(move || -> Result<HttpResponse, LocalHttpError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| LocalHttpError::new("The embedding server is unreachable (RuntimeError)", None))?;
        runtime.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|_| LocalHttpError::new("The embedding server is unreachable (SSLError)", None))?;
            let mut builder = client
                .request(method, target)
                .header(reqwest::header::ACCEPT, "application/json")
                .header(reqwest::header::CONNECTION, "close");
            if let Some(body) = payload {
                builder = builder
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body);
            }
            if let Some(key) = api_key {
                builder = builder.bearer_auth(key);
            }
            let response = builder.send().await.map_err(|err| {
                let kind = if err.is_timeout() {
                    "TimeoutError"
                } else {
                    "ConnectionError"
                };
                LocalHttpError::new(format!("The embedding server is unreachable ({kind})"), None)
            })?;
            let status = response.status().as_u16();
            let body = response
                .bytes()
                .await
                .map_err(|_| LocalHttpError::new("The embedding server is unreachable (IncompleteRead)", None))?;
            if body.len() > MAX_RESPONSE_BYTES {
                return Err(LocalHttpError::new(
                    "The embedding server response is too large",
                    Some(status),
                ));
            }
            Ok(HttpResponse {
                status,
                body: body.to_vec(),
            })
        })
    });
    worker
        .join()
        .map_err(|_| LocalHttpError::new("The embedding server is unreachable (RuntimeError)", None))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(response: &'static [u8]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0_u8; 4096];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response);
            }
        });
        port
    }

    #[test]
    fn reads_a_content_length_answer() {
        let port = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}");
        let response = request(&format!("http://127.0.0.1:{port}"), "GET", "/health", None, None, 5.0).expect("ok");
        assert!(response.ok());
        assert_eq!(response.json().expect("json")["status"], "ok");
    }

    #[test]
    fn reads_a_chunked_error_answer() {
        let port = serve_once(
            b"HTTP/1.1 503 Service Unavailable\r\nTransfer-Encoding: chunked\r\n\r\n1d\r\n{\"error\":{\"message\":\"busy\"}}\r\n0\r\n\r\n",
        );
        let response = request(&format!("http://127.0.0.1:{port}"), "GET", "/health", None, None, 5.0).expect("ok");
        assert_eq!(response.status, 503);
        assert_eq!(response.error_message(), "busy");
    }

    #[test]
    fn unreachable_servers_and_bad_urls_are_errors() {
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let err = request(&format!("http://127.0.0.1:{port}"), "GET", "/health", None, None, 1.0).expect_err("down");
        assert!(err.status.is_none());
        assert!(request("ftp://x", "GET", "/", None, None, 1.0).is_err());
        assert!(request("http+unix://", "GET", "/", None, None, 1.0).is_err());
        assert!(is_unix_url(&unix_base_url("/tmp/s.sock")));
    }

    #[test]
    fn error_message_handles_plain_and_nested_errors() {
        let plain = HttpResponse {
            status: 400,
            body: br#"{"error":"bad input"}"#.to_vec(),
        };
        assert_eq!(plain.error_message(), "bad input");
        let none = HttpResponse {
            status: 500,
            body: b"not json".to_vec(),
        };
        assert_eq!(none.error_message(), "");
        assert!(none.json().is_err());
    }
}
