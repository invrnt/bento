//! Test helpers for command flows.
//!
//! `FakeApi` is a loopback HTTP/1.1 server on its own thread that answers canned JSON per `(method, path)` and
//! records every request; `FakeApi::cli` runs the CLI in memory against it with an isolated `BENTO_HOME`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use percent_encoding::percent_decode_str;
use serde_json::{Value, json};

use crate::app::testing::{CliResult, invoke};

/// A recorded request.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    /// Full path including `/api`, without the query string.
    pub path: String,
    pub query: Vec<(String, String)>,
    /// Lower-cased header names.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Recorded {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn param(&self, name: &str) -> Option<String> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }
}

/// One canned answer.
#[derive(Clone)]
pub enum Responder {
    /// `200` with this JSON body.
    Json(Value),
    /// Any status, JSON body and extra headers.
    Response {
        status: u16,
        body: Value,
        headers: Vec<(String, String)>,
    },
    /// Computed from the request.
    Func(Arc<dyn Fn(&Recorded) -> Responder + Send + Sync>),
    /// `200` with these raw bytes (`application/octet-stream`), e.g. a download.
    Raw(Vec<u8>),
}

impl From<Value> for Responder {
    fn from(value: Value) -> Self {
        Responder::Json(value)
    }
}

/// An error response with `status`, `code` and `details`.
pub fn error_response(status: u16, code: &str, details: Value) -> Responder {
    Responder::Response {
        status,
        body: json!({"error": {"code": code, "message": code, "details": details, "request_id": "r"}}),
        headers: Vec::new(),
    }
}

type Routes = HashMap<(String, String), Vec<Responder>>;

pub struct FakeApi {
    pub url: String,
    routes: Arc<Mutex<Routes>>,
    requests: Arc<Mutex<Vec<Recorded>>>,
    home: tempfile::TempDir,
}

impl FakeApi {
    pub async fn start() -> FakeApi {
        Self::start_blocking()
    }

    pub fn start_blocking() -> FakeApi {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let routes: Arc<Mutex<Routes>> = Arc::new(Mutex::new(HashMap::new()));
        let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let thread_routes = Arc::clone(&routes);
        let thread_requests = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let routes = Arc::clone(&thread_routes);
                let requests = Arc::clone(&thread_requests);
                std::thread::spawn(move || serve(stream, &routes, &requests));
            }
        });
        FakeApi {
            url: format!("http://127.0.0.1:{port}"),
            routes,
            requests,
            home: tempfile::tempdir().expect("tempdir"),
        }
    }

    /// Answers for `(method, path)` (path without `/api`): one per call, the last one repeats.
    pub fn on(&self, method: &str, path: &str, responses: Vec<Responder>) {
        self.routes
            .lock()
            .expect("routes")
            .insert((method.to_owned(), path.to_owned()), responses);
    }

    /// Prepend-free replacement helper: a responder computed from the request.
    pub fn func(handler: impl Fn(&Recorded) -> Responder + Send + Sync + 'static) -> Responder {
        Responder::Func(Arc::new(handler))
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("requests").clone()
    }

    pub fn calls(&self, method: &str, path: &str) -> Vec<Recorded> {
        let full = format!("/api{path}");
        self.requests()
            .into_iter()
            .filter(|request| request.method == method && request.path == full)
            .collect()
    }

    /// The `cli_env` fixture plus `BENTO_API_URL`.
    pub fn env(&self, extra: &[(&str, &str)]) -> HashMap<String, String> {
        let home = self.home.path();
        let mut env: HashMap<String, String> = [
            ("BENTO_HOME", home.join("cli-home").to_string_lossy().into_owned()),
            (
                "BENTO_DESKTOP_USER_DATA",
                home.join("no-desktop").to_string_lossy().into_owned(),
            ),
            ("BENTO_LANG", "en".to_owned()),
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("BENTO_API_URL", self.url.clone()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        for (key, value) in extra {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        env
    }

    pub async fn cli(&self, args: &[&str], stdin: &str) -> CliResult {
        invoke(args, self.env(&[]), stdin).await
    }

    pub async fn cli_env(&self, args: &[&str], stdin: &str, extra: &[(&str, &str)]) -> CliResult {
        invoke(args, self.env(extra), stdin).await
    }
}

fn serve(stream: TcpStream, routes: &Mutex<Routes>, requests: &Mutex<Vec<Recorded>>) {
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    loop {
        let Some(request) = read_request(&mut reader) else {
            return;
        };
        requests.lock().expect("requests").push(request.clone());
        let key = (
            request.method.clone(),
            request.path.strip_prefix("/api").unwrap_or(&request.path).to_owned(),
        );
        let responder = {
            let mut routes = routes.lock().expect("routes");
            match routes.get_mut(&key) {
                Some(list) if !list.is_empty() => {
                    if list.len() > 1 {
                        Some(list.remove(0))
                    } else {
                        Some(list[0].clone())
                    }
                }
                _ => None,
            }
        };
        let (status, payload, content_type, headers) = match responder {
            None => materialize(
                Responder::Response {
                    status: 404,
                    body: json!({"detail": "Not Found"}),
                    headers: Vec::new(),
                },
                &request,
            ),
            Some(responder) => materialize(responder, &request),
        };
        let mut head = format!(
            "HTTP/1.1 {status} {}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n",
            reason(status),
            payload.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        if writer.write_all(head.as_bytes()).is_err() || writer.write_all(&payload).is_err() {
            return;
        }
        let _ = writer.flush();
    }
}

type Materialized = (u16, Vec<u8>, &'static str, Vec<(String, String)>);

fn materialize(responder: Responder, request: &Recorded) -> Materialized {
    let json_body = |body: &Value| serde_json::to_vec(body).unwrap_or_default();
    match responder {
        Responder::Json(body) => (200, json_body(&body), "application/json", Vec::new()),
        Responder::Response { status, body, headers } => (status, json_body(&body), "application/json", headers),
        Responder::Func(handler) => materialize(handler(request), request),
        Responder::Raw(bytes) => (200, bytes, "application/octet-stream", Vec::new()),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn decode(text: &str) -> String {
    percent_decode_str(&text.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Recorded> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let mut body = Vec::new();
    if let Some(length) = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
    {
        body.resize(length, 0);
        reader.read_exact(&mut body).ok()?;
    } else if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        loop {
            let mut size_line = String::new();
            reader.read_line(&mut size_line).ok()?;
            let size = usize::from_str_radix(size_line.trim().split(';').next()?, 16).ok()?;
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk).ok()?;
            if size == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..size]);
        }
    }
    let (path, query_text) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let query = query_text
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key), decode(value))
        })
        .collect();
    Some(Recorded {
        method,
        path: decode(path),
        query,
        headers,
        body,
    })
}
