//! The read-only WebDAV server (RFC 4918, class 1): OPTIONS, PROPFIND (Depth 0 and 1), GET and HEAD with a single
//! byte range. Writes and locks are refused: with no LOCK support macOS Finder mounts the share read-only, and
//! Windows and rclone only read.
//!
//! In loopback mode the `Host` header must be a loopback name (DNS-rebinding protection, like the engine's own
//! guard); with `--allow-remote` every request needs the generated Basic credentials instead.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use tokio_util::sync::CancellationToken;

use bento_http::request_guard::{compare_digest, host_name, loopback_hosts};
use bento_http::routes_content::parse_byte_range;

use crate::errors::CliError;
use crate::webdav::library::{Dir, FileInfo, Kind, Library, Node};
use crate::webdav::path::{Location, href, locate, segments};
use crate::webdav::xml::{Entry, PropRequest, finite_depth_error, http_date, multistatus, parse_propfind};

pub const ALLOW: &str = "OPTIONS, GET, HEAD, PROPFIND";
const MAX_PROPFIND_BODY: usize = 64 * 1024;
const WRITE_METHODS: [&str; 6] = ["PUT", "DELETE", "MKCOL", "MOVE", "COPY", "PROPPATCH"];
const LOCK_METHODS: [&str; 2] = ["LOCK", "UNLOCK"];

pub struct Options {
    /// `user:password` for Basic auth (remote mode); `None`: loopback mode, checked by `Host`.
    pub credentials: Option<String>,
}

pub struct Server {
    library: Library,
    options: Options,
}

impl Server {
    pub fn new(library: Library, options: Options) -> Arc<Self> {
        Arc::new(Self { library, options })
    }
}

pub fn router(server: Arc<Server>) -> Router {
    Router::new().fallback(handle).with_state(server)
}

/// Serves until `stop` is cancelled.
pub async fn serve(
    listener: tokio::net::TcpListener,
    server: Arc<Server>,
    stop: CancellationToken,
) -> std::io::Result<()> {
    axum::serve(listener, router(server))
        .with_graceful_shutdown(stop.cancelled_owned())
        .await
}

fn status(code: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = code;
    response
}

fn with_text(code: StatusCode, text: &str) -> Response {
    let mut response = Response::new(Body::from(format!("{text}\n")));
    *response.status_mut() = code;
    set(&mut response, header::CONTENT_TYPE, "text/plain; charset=utf-8");
    response
}

fn set(response: &mut Response, name: header::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().insert(name, value);
    }
}

/// `Some(response)` when the request may not go on.
fn gate(options: &Options, headers: &HeaderMap) -> Option<Response> {
    match &options.credentials {
        None => {
            let host = headers
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .and_then(host_name);
            match host {
                Some(host) if loopback_hosts().contains(&host) => None,
                _ => Some(with_text(
                    StatusCode::FORBIDDEN,
                    "Only loopback host names are accepted",
                )),
            }
        }
        Some(expected) => {
            let given = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Basic "))
                .and_then(|encoded| base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok());
            match given {
                Some(given) if compare_digest(&given, expected.as_bytes()) => None,
                _ => {
                    let mut response = with_text(StatusCode::UNAUTHORIZED, "Authentication required");
                    set(
                        &mut response,
                        header::WWW_AUTHENTICATE,
                        "Basic realm=\"Bento\", charset=\"UTF-8\"",
                    );
                    Some(response)
                }
            }
        }
    }
}

async fn handle(State(server): State<Arc<Server>>, request: Request) -> Response {
    if let Some(refused) = gate(&server.options, request.headers()) {
        return refused;
    }
    let method = request.method().clone();
    let Ok(path) = segments(request.uri().path()) else {
        return with_text(StatusCode::BAD_REQUEST, "Invalid path");
    };
    let location = locate(&path);
    let mut response = match method.as_str() {
        "OPTIONS" => options_response(),
        "PROPFIND" => propfind(&server.library, &path, &location, request).await,
        "GET" | "HEAD" => get(&server.library, &path, &location, &method, request.headers()).await,
        name if WRITE_METHODS.contains(&name) => with_text(StatusCode::FORBIDDEN, "This WebDAV server is read-only"),
        name if LOCK_METHODS.contains(&name) => {
            let mut response = with_text(StatusCode::METHOD_NOT_ALLOWED, "Locking is not supported");
            set(&mut response, header::ALLOW, ALLOW);
            response
        }
        _ => {
            let mut response = status(StatusCode::METHOD_NOT_ALLOWED);
            set(&mut response, header::ALLOW, ALLOW);
            response
        }
    };
    set(&mut response, header::HeaderName::from_static("dav"), "1");
    response
}

fn options_response() -> Response {
    let mut response = status(StatusCode::OK);
    set(&mut response, header::ALLOW, ALLOW);
    // Windows' WebDAV redirector looks for this header.
    set(&mut response, header::HeaderName::from_static("ms-author-via"), "DAV");
    set(&mut response, header::CONTENT_LENGTH, "0");
    response
}

fn engine_failure(error: &CliError) -> Response {
    if error.code == "path_not_found" || error.code == "not_found" || error.status == Some(404) {
        return with_text(StatusCode::NOT_FOUND, "Not found");
    }
    tracing::warn!(code = %error.code, "webdav: engine request failed");
    with_text(StatusCode::BAD_GATEWAY, "The Bento engine did not answer")
}

fn entry(parent: &[&str], node: &Node) -> Entry {
    let mut names: Vec<&str> = parent.to_vec();
    if !node.name.is_empty() {
        names.push(&node.name);
    }
    let (collection, file) = match &node.kind {
        Kind::Dir(_) => (true, None),
        Kind::File(info) => (false, Some(info)),
    };
    Entry {
        href: href(&names, collection),
        name: node.name.clone(),
        collection,
        size: file.map(|info| info.size),
        modified: node.modified,
        created: node.created,
        content_type: file.map(|info| info.content_type.clone()),
        etag: file.map(|info| info.etag.clone()),
    }
}

async fn propfind(library: &Library, path: &[String], location: &Location, request: Request) -> Response {
    let depth = request
        .headers()
        .get("depth")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_ascii_lowercase());
    let with_children = match depth.as_deref() {
        Some("0") => false,
        Some("1") => true,
        // Missing means infinity (RFC 4918 §9.1), which is refused.
        _ => {
            let mut response = Response::new(Body::from(finite_depth_error()));
            *response.status_mut() = StatusCode::FORBIDDEN;
            set(&mut response, header::CONTENT_TYPE, "application/xml; charset=utf-8");
            return response;
        }
    };
    let Ok(body) = to_bytes(request.into_body(), MAX_PROPFIND_BODY).await else {
        return with_text(StatusCode::PAYLOAD_TOO_LARGE, "PROPFIND body too large");
    };
    let Ok(asked) = parse_propfind(&body) else {
        return with_text(StatusCode::BAD_REQUEST, "Invalid PROPFIND body");
    };
    let node = match library.stat(location).await {
        Ok(node) => node,
        Err(error) => return engine_failure(&error),
    };
    // The node's own href uses the names the request matched (canonical names from the listing).
    let parent: Vec<&str> = path[..path.len().saturating_sub(1)]
        .iter()
        .map(String::as_str)
        .collect();
    let mut entries = vec![entry(&parent, &node)];
    if let (true, Kind::Dir(dir)) = (with_children, &node.kind) {
        match library.children(dir).await {
            Ok(children) => {
                let own: Vec<&str> = if matches!(dir, Dir::Root) {
                    Vec::new()
                } else {
                    let mut own = parent.clone();
                    own.push(&node.name);
                    own
                };
                entries.extend(children.iter().map(|child| entry(&own, child)));
            }
            Err(error) => return engine_failure(&error),
        }
    }
    multistatus_response(&entries, &asked)
}

fn multistatus_response(entries: &[Entry], asked: &PropRequest) -> Response {
    let mut response = Response::new(Body::from(multistatus(entries, asked)));
    *response.status_mut() = StatusCode::MULTI_STATUS;
    set(&mut response, header::CONTENT_TYPE, "application/xml; charset=utf-8");
    response
}

async fn get(
    library: &Library,
    path: &[String],
    location: &Location,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let node = match library.stat(location).await {
        Ok(node) => node,
        Err(error) => return engine_failure(&error),
    };
    match &node.kind {
        Kind::Dir(dir) => {
            let children = match library.children(dir).await {
                Ok(children) => children,
                Err(error) => return engine_failure(&error),
            };
            let page = listing_page(path, &children);
            let mut response = Response::new(if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(page)
            });
            set(&mut response, header::CONTENT_TYPE, "text/html; charset=utf-8");
            response
        }
        Kind::File(info) => file(library, &node, info, method, headers).await,
    }
}

/// A `Range` that cannot be served (`416`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsatisfiable;

/// The single byte range to serve: `Ok(None)` for the whole file, `Err(Unsatisfiable)` for a `416`.
/// A stale `If-Range` validator, other units and multi-range requests get the whole file (RFC 9110 §14.2).
pub fn requested_range(headers: &HeaderMap, size: u64, etag: &str) -> Result<Option<(u64, u64)>, Unsatisfiable> {
    let Some(range) = headers.get(header::RANGE).and_then(|value| value.to_str().ok()) else {
        return Ok(None);
    };
    if let Some(validator) = headers.get(header::IF_RANGE).and_then(|value| value.to_str().ok())
        && validator.trim() != etag
    {
        return Ok(None);
    }
    match parse_byte_range(Some(range), size as i64) {
        Ok(Some((start, end))) => Ok(Some((start as u64, end as u64))),
        Ok(None) => Ok(None),
        Err(_) => Err(Unsatisfiable),
    }
}

async fn file(library: &Library, node: &Node, info: &FileInfo, method: &Method, headers: &HeaderMap) -> Response {
    let range = match requested_range(headers, info.size, &info.etag) {
        Ok(range) => range,
        Err(Unsatisfiable) => {
            let mut response = status(StatusCode::RANGE_NOT_SATISFIABLE);
            set(&mut response, header::CONTENT_RANGE, &format!("bytes */{}", info.size));
            return response;
        }
    };
    let mut response = if method == Method::HEAD {
        status(StatusCode::OK)
    } else {
        let upstream = match library.download(&info.asset_id, range).await {
            Ok(upstream) => upstream,
            Err(error) => return engine_failure(&error),
        };
        let partial = upstream.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
        if range.is_some() && !partial {
            // The engine sent the whole file: say so.
            set(&mut response, header::CONTENT_LENGTH, &info.size.to_string());
        } else if let Some((start, end)) = range {
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            set(
                &mut response,
                header::CONTENT_RANGE,
                &format!("bytes {start}-{end}/{}", info.size),
            );
            set(&mut response, header::CONTENT_LENGTH, &(end - start + 1).to_string());
        } else {
            set(&mut response, header::CONTENT_LENGTH, &info.size.to_string());
        }
        response
    };
    if method == Method::HEAD {
        set(&mut response, header::CONTENT_LENGTH, &info.size.to_string());
    }
    set(&mut response, header::CONTENT_TYPE, &info.content_type);
    set(&mut response, header::ACCEPT_RANGES, "bytes");
    set(&mut response, header::ETAG, &info.etag);
    if let Some(modified) = &node.modified {
        set(&mut response, header::LAST_MODIFIED, &http_date(modified));
    }
    response
}

/// A plain HTML index of a collection, for browsers.
fn listing_page(path: &[String], children: &[Node]) -> String {
    use crate::webdav::xml::escape;
    let names: Vec<&str> = path.iter().map(String::as_str).collect();
    let title = format!("/{}", names.join("/"));
    let mut page = format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>Bento {}</title></head><body>\n<h1>{}</h1>\n<ul>\n",
        escape(&title),
        escape(&title)
    );
    if !names.is_empty() {
        page.push_str(&format!(
            "<li><a href=\"{}\">../</a></li>\n",
            escape(&href(&names[..names.len() - 1], true))
        ));
    }
    for child in children {
        let mut child_path = names.clone();
        child_path.push(&child.name);
        let collection = matches!(child.kind, Kind::Dir(_));
        page.push_str(&format!(
            "<li><a href=\"{}\">{}{}</a></li>\n",
            escape(&href(&child_path, collection)),
            escape(&child.name),
            if collection { "/" } else { "" }
        ));
    }
    page.push_str("</ul>\n</body></html>\n");
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::BentoClient;
    use crate::commands::test_support::FakeApi;
    use serde_json::json;
    use tower::ServiceExt;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn ranges() {
        let etag = "\"x-10\"";
        assert_eq!(requested_range(&headers(&[]), 10, etag), Ok(None));
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=2-5")]), 10, etag),
            Ok(Some((2, 5)))
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=-3")]), 10, etag),
            Ok(Some((7, 9)))
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=4-")]), 10, etag),
            Ok(Some((4, 9)))
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=8-99")]), 10, etag),
            Ok(Some((8, 9)))
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=10-")]), 10, etag),
            Err(Unsatisfiable)
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=5-2")]), 10, etag),
            Err(Unsatisfiable)
        );
        assert_eq!(
            requested_range(&headers(&[("range", "bytes=0-1,4-5")]), 10, etag),
            Ok(None)
        );
        assert_eq!(requested_range(&headers(&[("range", "items=0-1")]), 10, etag), Ok(None));
        let stale = headers(&[("range", "bytes=2-5"), ("if-range", "\"old\"")]);
        assert_eq!(requested_range(&stale, 10, etag), Ok(None));
        let fresh = headers(&[("range", "bytes=2-5"), ("if-range", etag)]);
        assert_eq!(requested_range(&fresh, 10, etag), Ok(Some((2, 5))));
    }

    fn server(api: &FakeApi, credentials: Option<&str>) -> Router {
        let client = BentoClient::new(&api.url, None, "test", 5.0).unwrap();
        router(Server::new(
            Library::new(client, None),
            Options {
                credentials: credentials.map(ToOwned::to_owned),
            },
        ))
    }

    fn call(method: &str, uri: &str, extra: &[(&str, &str)]) -> Request {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost:8765");
        for (name, value) in extra {
            builder = builder.header(*name, *value);
        }
        builder.body(Body::empty()).unwrap()
    }

    async fn text(response: Response) -> String {
        String::from_utf8(to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap()
    }

    #[tokio::test]
    async fn options_and_refused_methods() {
        let api = FakeApi::start().await;
        let app = server(&api, None);
        let options = app.clone().oneshot(call("OPTIONS", "/", &[])).await.unwrap();
        assert_eq!(options.status(), StatusCode::OK);
        assert_eq!(options.headers()["dav"], "1");
        assert_eq!(options.headers()["allow"], ALLOW);
        assert_eq!(options.headers()["ms-author-via"], "DAV");
        for method in WRITE_METHODS {
            let response = app.clone().oneshot(call(method, "/Files/a.txt", &[])).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method}");
        }
        for method in ["LOCK", "UNLOCK", "PATCH", "POST"] {
            let response = app.clone().oneshot(call(method, "/Files/a.txt", &[])).await.unwrap();
            assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
            assert_eq!(response.headers()["allow"], ALLOW);
        }
        assert!(api.requests().is_empty(), "nothing reached the engine");
    }

    #[tokio::test]
    async fn propfind_depth_and_paths() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/items",
            vec![json!({"items": [], "next_cursor": null}).into()],
        );
        let app = server(&api, None);
        for depth in [None, Some("infinity")] {
            let extra: Vec<(&str, &str)> = depth.iter().map(|d| ("depth", *d)).collect();
            let response = app.clone().oneshot(call("PROPFIND", "/", &extra)).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert!(text(response).await.contains("propfind-finite-depth"));
        }
        let root = app
            .clone()
            .oneshot(call("PROPFIND", "/", &[("depth", "1")]))
            .await
            .unwrap();
        assert_eq!(root.status(), StatusCode::MULTI_STATUS);
        assert_eq!(root.headers()["content-type"], "application/xml; charset=utf-8");
        let body = text(root).await;
        for href in [
            "<D:href>/</D:href>",
            "<D:href>/Files/</D:href>",
            "<D:href>/Photos/</D:href>",
        ] {
            assert!(body.contains(href), "{href} in {body}");
        }
        let files = app
            .clone()
            .oneshot(call("PROPFIND", "/Files", &[("depth", "0")]))
            .await
            .unwrap();
        assert_eq!(files.status(), StatusCode::MULTI_STATUS);
        let body = text(files).await;
        assert_eq!(body.matches("<D:response>").count(), 1);
        for (path, code) in [
            ("/Files/%2e%2e/x", StatusCode::BAD_REQUEST),
            ("/Files/nope.txt", StatusCode::NOT_FOUND),
            ("/elsewhere", StatusCode::NOT_FOUND),
        ] {
            let response = app
                .clone()
                .oneshot(call("PROPFIND", path, &[("depth", "0")]))
                .await
                .unwrap();
            assert_eq!(response.status(), code, "{path}");
        }
        let bad_body = Request::builder()
            .method("PROPFIND")
            .uri("/")
            .header("host", "127.0.0.1:1")
            .header("depth", "0")
            .body(Body::from("<nope"))
            .unwrap();
        assert_eq!(app.oneshot(bad_body).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn loopback_mode_refuses_foreign_hosts() {
        let api = FakeApi::start().await;
        let app = server(&api, None);
        for host in [
            "attacker.bento.example",
            "attacker.bento.example:8765",
            "192.168.1.4:8765",
        ] {
            let request = Request::builder()
                .method("OPTIONS")
                .uri("/")
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                app.clone().oneshot(request).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "{host}"
            );
        }
        for host in ["127.0.0.1:8765", "[::1]:8765", "LOCALHOST"] {
            let request = Request::builder()
                .method("OPTIONS")
                .uri("/")
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                app.clone().oneshot(request).await.unwrap().status(),
                StatusCode::OK,
                "{host}"
            );
        }
    }

    #[tokio::test]
    async fn remote_mode_needs_basic_credentials() {
        let api = FakeApi::start().await;
        let app = server(&api, Some("bento:s3cret"));
        let request = |auth: Option<&str>| {
            let mut builder = Request::builder()
                .method("OPTIONS")
                .uri("/")
                .header("host", "nas.bento.example:8765");
            if let Some(auth) = auth {
                builder = builder.header("authorization", auth);
            }
            builder.body(Body::empty()).unwrap()
        };
        let missing = app.clone().oneshot(request(None)).await.unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
        assert!(
            missing.headers()["www-authenticate"]
                .to_str()
                .unwrap()
                .starts_with("Basic realm=")
        );
        let wrong = base64::engine::general_purpose::STANDARD.encode("bento:nope");
        let wrong = app
            .clone()
            .oneshot(request(Some(&format!("Basic {wrong}"))))
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
        let right = base64::engine::general_purpose::STANDARD.encode("bento:s3cret");
        let right = app.oneshot(request(Some(&format!("Basic {right}")))).await.unwrap();
        assert_eq!(right.status(), StatusCode::OK);
    }

    #[test]
    fn listing_pages_escape_names() {
        let nodes = vec![Node {
            name: "<b>&.txt".into(),
            kind: Kind::File(FileInfo {
                asset_id: "a".into(),
                size: 1,
                content_type: "text/plain".into(),
                etag: "\"e\"".into(),
            }),
            modified: None,
            created: None,
        }];
        let page = listing_page(&["Files".into()], &nodes);
        assert!(
            page.contains("href=\"/Files/%3Cb%3E%26.txt\">&lt;b&gt;&amp;.txt</a>"),
            "{page}"
        );
        assert!(page.contains("href=\"/\">../</a>"));
    }
}
