//! Port of `bento/interfaces/android/server_proof.py`.
//!
//! Server identity proof for the embedded loopback API (`architecture/android-runtime.md` §2.1).
//!
//! Every API start gets a fresh bearer token and a fresh `server_key`; both live in memory only. The Kotlin client
//! sends a random `X-Bento-Nonce` with each request, and this middleware answers with
//! `X-Bento-Proof: base64url(HMAC-SHA256(server_key, "bento-server-proof-v1|<port>|<nonce>"))`. The key never
//! crosses the socket, so another app that binds a port Bento freed cannot produce a valid proof, and the client
//! drops the response and restarts the API with new credentials. Binding the port into the MAC stops a squatter
//! from relaying a nonce to the real API on its new port.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::header::{HeaderMap, HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use hmac::{KeyInit, Mac};
use once_cell::sync::Lazy;
use regex::bytes::Regex;
use sha2::Sha256;

use bento_domain::sync_codec::b64url_encode;

pub const NONCE_HEADER: &str = "x-bento-nonce";
pub const PROOF_HEADER: &str = "x-bento-proof";
pub const PROOF_LABEL: &[u8] = b"bento-server-proof-v1";
pub const MIN_KEY_LENGTH: usize = 32;

static NONCE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9_-]{16,128}$").expect("static nonce pattern"));

type HmacSha256 = hmac::Hmac<Sha256>;

/// `ServerProofMiddleware(...)` was given a key shorter than [`MIN_KEY_LENGTH`] (Python raised `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("server_key must contain at least {MIN_KEY_LENGTH} characters")]
pub struct ServerKeyTooShort;

/// The proof for `nonce` on `port` (base64url, no padding); shared with the Kotlin client's check.
pub fn server_proof(key: &str, port: u16, nonce: &str) -> String {
    let port_text = port.to_string();
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(PROOF_LABEL);
    mac.update(b"|");
    mac.update(port_text.as_bytes());
    mac.update(b"|");
    mac.update(nonce.as_bytes());
    b64url_encode(&mac.finalize().into_bytes())
}

/// Adds `X-Bento-Proof` to HTTP responses and WebSocket accepts (101 upgrade responses) that carry a well-formed
/// nonce.
///
/// It wraps the request guard (apply it as the outermost layer), so rejections (401, 400) are signed too: the proof
/// says who answered, not whether the caller is authorized.
#[derive(Clone)]
pub struct ServerProofMiddleware {
    key: Arc<str>,
    port: u16,
}

impl std::fmt::Debug for ServerProofMiddleware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerProofMiddleware")
            .field("key", &"<redacted>")
            .field("port", &self.port)
            .finish()
    }
}

impl ServerProofMiddleware {
    pub fn new(key: &str, port: u16) -> Result<Self, ServerKeyTooShort> {
        if key.chars().count() < MIN_KEY_LENGTH {
            return Err(ServerKeyTooShort);
        }
        Ok(Self {
            key: Arc::from(key),
            port,
        })
    }

    /// Wraps `app` so that every response passes through [`ServerProofMiddleware::sign`]. Call it after every other
    /// layer (request guard included) so the proof layer is the outermost one.
    pub fn wrap(self, app: Router) -> Router {
        app.layer(axum::middleware::from_fn_with_state(Arc::new(self), server_proof_layer))
    }

    /// The proof header value for a request, or `None` when it carries no (or more than one, or a malformed) nonce.
    pub fn proof_for(&self, request_headers: &HeaderMap) -> Option<HeaderValue> {
        let mut nonces = request_headers.get_all(NONCE_HEADER).iter();
        let nonce = nonces.next()?;
        if nonces.next().is_some() || !NONCE.is_match(nonce.as_bytes()) {
            return None;
        }
        // The pattern only admits ASCII, so the conversions below cannot fail.
        let nonce = std::str::from_utf8(nonce.as_bytes()).ok()?;
        HeaderValue::from_str(&server_proof(&self.key, self.port, nonce)).ok()
    }

    /// Replace any proof header the inner app set with ours.
    pub fn sign(proof: HeaderValue, response_headers: &mut HeaderMap) {
        let name = HeaderName::from_static(PROOF_HEADER);
        response_headers.remove(&name);
        response_headers.insert(name, proof);
    }
}

async fn server_proof_layer(
    State(middleware): State<Arc<ServerProofMiddleware>>,
    request: Request,
    next: Next,
) -> Response {
    let proof = middleware.proof_for(request.headers());
    let mut response = next.run(request).await;
    if let Some(proof) = proof {
        ServerProofMiddleware::sign(proof, response.headers_mut());
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(NONCE_HEADER, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn sec01_server_proof_matches_the_kotlin_test_vector() {
        // Same vector as `ServerProofTest` in `core/api` (Kotlin) and the Python suite.
        assert_eq!(
            server_proof("server-key-0123456789abcdef0123456789", 41000, "nonce-0123456789ab"),
            "gUIkCMgwLLTTAlQIPwi9Rt5QVQlaB93G7MgR42IWw8g"
        );
    }

    #[test]
    fn sec01_server_proof_signs_nonced_requests_only() {
        let key = "k".repeat(43);
        let middleware = ServerProofMiddleware::new(&key, 4242).unwrap();
        let nonce = "n0nce-0123456789abcdef";
        let proof = middleware.proof_for(&headers(&[nonce])).unwrap();
        assert_eq!(proof.to_str().unwrap(), server_proof(&key, 4242, nonce));
        assert!(middleware.proof_for(&HeaderMap::new()).is_none());
        assert!(middleware.proof_for(&headers(&["short"])).is_none());
        assert!(middleware.proof_for(&headers(&["bad nonce with spaces!!"])).is_none());
        assert!(middleware.proof_for(&headers(&[nonce, nonce])).is_none());
        // The port is part of the MAC: a proof relayed from another port does not verify.
        assert_ne!(server_proof(&key, 4242, nonce), server_proof(&key, 4243, nonce));
        assert_eq!(ServerProofMiddleware::new("short", 1).unwrap_err(), ServerKeyTooShort);
    }

    #[test]
    fn sign_replaces_a_proof_set_by_the_inner_app() {
        let mut response = HeaderMap::new();
        response.insert(PROOF_HEADER, HeaderValue::from_static("forged"));
        ServerProofMiddleware::sign(HeaderValue::from_static("real"), &mut response);
        let values: Vec<_> = response.get_all(PROOF_HEADER).iter().collect();
        assert_eq!(values, vec![HeaderValue::from_static("real")]);
    }

    #[test]
    fn debug_never_prints_the_key() {
        let key = "s".repeat(40);
        let middleware = ServerProofMiddleware::new(&key, 1).unwrap();
        assert!(!format!("{middleware:?}").contains(&key));
    }
}
