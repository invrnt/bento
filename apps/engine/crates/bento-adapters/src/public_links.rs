//! The public links service over HTTPS (`docs/api/public-links-contract.md`).
//!
//! Each link gets a fresh AES-256 key. The photo leaves the device only as the envelope
//! `0x01 | nonce | AES-256-GCM(payload, aad = "bento/share/v1")`; the key is returned to the caller for the link's
//! fragment and never sent.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use bento_domain::errors::DomainError;
use bento_ports::public_links::{PublicLinkHostPort, PublishedLink};

use crate::security::primitives::{
    KEY_BYTES, NONCE_BYTES, RandomBytes, aes_gcm_encrypt, b64url_encode, os_random, run_blocking,
};

/// Where links point when the build names no public site (`BENTO_PUBLIC_SITE_URL`).
pub const DEFAULT_SITE: &str = "https://bentocloud.app";
pub const ENVELOPE_VERSION: u8 = 1;
pub const AAD: &[u8] = b"bento/share/v1";
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// `{site}/api/share/v1`, or `endpoint` when given (`BENTO_PUBLIC_LINKS_ENDPOINT`: tests, a local Pages dev server).
pub struct HttpPublicLinkHost {
    site: String,
    endpoint: String,
    client: reqwest::Client,
    random: RandomBytes,
}

impl HttpPublicLinkHost {
    pub fn new(site: Option<String>, endpoint: Option<String>) -> Result<Self, DomainError> {
        let site = site
            .map(|site| site.trim().trim_end_matches('/').to_string())
            .filter(|site| !site.is_empty())
            .unwrap_or_else(|| DEFAULT_SITE.to_string());
        let endpoint = endpoint
            .map(|endpoint| endpoint.trim().trim_end_matches('/').to_string())
            .filter(|endpoint| !endpoint.is_empty())
            .unwrap_or_else(|| format!("{site}/api/share/v1"));
        let client = crate::http_client::client_builder()
            .timeout(UPLOAD_TIMEOUT)
            .user_agent("Bento")
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| unavailable())?;
        Ok(Self {
            site,
            endpoint,
            client,
            random: os_random(),
        })
    }

    pub fn with_random(mut self, random: RandomBytes) -> Self {
        self.random = random;
        self
    }
}

/// The envelope the server stores: version, nonce, then ciphertext and tag.
pub fn seal(key: &[u8], nonce: &[u8], payload: &[u8]) -> Result<Vec<u8>, DomainError> {
    let sealed = aes_gcm_encrypt(key, nonce, payload, AAD)?;
    let mut envelope = Vec::with_capacity(1 + nonce.len() + sealed.len());
    envelope.push(ENVELOPE_VERSION);
    envelope.extend_from_slice(nonce);
    envelope.extend_from_slice(&sealed);
    Ok(envelope)
}

#[derive(Deserialize)]
struct CreatedLink {
    id: String,
    delete_token: String,
    expires_at: DateTime<Utc>,
    size: i64,
}

#[derive(Deserialize)]
struct ErrorCode {
    code: String,
}

fn unavailable() -> DomainError {
    DomainError::simple(
        "public_link_unavailable",
        "The public links service could not be reached",
    )
}

/// The service's answer as the engine's error codes.
fn rejection(status: u16, code: Option<&str>) -> DomainError {
    match (status, code) {
        (429, _) => DomainError::simple("public_link_daily_limit", "Too many public links today; try tomorrow"),
        (507, _) => DomainError::simple(
            "public_link_storage_full",
            "The public links service is full; try later",
        ),
        (413, _) => bento_domain::public_links::too_large(),
        _ => unavailable(),
    }
}

/// Attempts per part: a dropped connection on a phone should not cost the whole link.
const PART_ATTEMPTS: usize = 3;

impl HttpPublicLinkHost {
    async fn put_part(&self, id: &str, token: &str, part: usize, envelope: Vec<u8>) -> Result<(), DomainError> {
        let mut last = unavailable();
        for attempt in 0..PART_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
            let sent = self
                .client
                .put(format!("{}/links/{id}/parts/{part}", self.endpoint))
                .bearer_auth(token)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(envelope.clone())
                .send()
                .await;
            match sent {
                Ok(response) if response.status().as_u16() == 204 => return Ok(()),
                // Retry what may pass the next time; a refusal will not.
                Ok(response) if response.status().is_server_error() => last = unavailable(),
                Ok(response) => return Err(rejection(response.status().as_u16(), None)),
                Err(_) => last = unavailable(),
            }
        }
        Err(last)
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

#[async_trait]
impl PublicLinkHostPort for HttpPublicLinkHost {
    fn site(&self) -> &str {
        &self.site
    }

    async fn publish(&self, payload: Vec<u8>, ttl_days: u32) -> Result<PublishedLink, DomainError> {
        let key = (self.random)(KEY_BYTES);
        let nonce = (self.random)(NONCE_BYTES);
        let key_text = b64url_encode(&key);
        let envelope = run_blocking(move || seal(&key, &nonce, &payload)).await?;
        let response = self
            .client
            .post(format!("{}/links?ttl_days={ttl_days}", self.endpoint))
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(envelope)
            .send()
            .await
            .map_err(|_| unavailable())?;
        let status = response.status().as_u16();
        if status != 201 {
            let code = response.json::<ErrorCode>().await.ok().map(|body| body.code);
            return Err(rejection(status, code.as_deref()));
        }
        let created: CreatedLink = response.json().await.map_err(|_| unavailable())?;
        if !valid_id(&created.id) {
            return Err(unavailable());
        }
        Ok(PublishedLink {
            id: created.id,
            key: key_text,
            delete_token: created.delete_token,
            size_bytes: created.size,
            expires_at: created.expires_at,
        })
    }

    async fn publish_parts(&self, payloads: Vec<Vec<u8>>, ttl_days: u32) -> Result<PublishedLink, DomainError> {
        let key = (self.random)(KEY_BYTES);
        let key_text = b64url_encode(&key);
        // One key, a fresh nonce per part: each part is an envelope of its own.
        let mut envelopes = Vec::with_capacity(payloads.len());
        for payload in payloads {
            let nonce = (self.random)(NONCE_BYTES);
            let key = key.clone();
            envelopes.push(run_blocking(move || seal(&key, &nonce, &payload)).await?);
        }
        let sizes: Vec<usize> = envelopes.iter().map(Vec::len).collect();
        let response = self
            .client
            .post(format!("{}/links?ttl_days={ttl_days}", self.endpoint))
            .json(&serde_json::json!({ "parts": sizes }))
            .send()
            .await
            .map_err(|_| unavailable())?;
        let status = response.status().as_u16();
        if status != 201 {
            let code = response.json::<ErrorCode>().await.ok().map(|body| body.code);
            return Err(rejection(status, code.as_deref()));
        }
        let created: CreatedLink = response.json().await.map_err(|_| unavailable())?;
        if !valid_id(&created.id) {
            return Err(unavailable());
        }
        for (part, envelope) in envelopes.into_iter().enumerate() {
            if let Err(error) = self.put_part(&created.id, &created.delete_token, part, envelope).await {
                // Half a link is useless and holds the quota: take it down.
                let _ = self.revoke(&created.id, &created.delete_token).await;
                return Err(error);
            }
        }
        Ok(PublishedLink {
            id: created.id,
            key: key_text,
            delete_token: created.delete_token,
            size_bytes: created.size,
            expires_at: created.expires_at,
        })
    }

    async fn revoke(&self, id: &str, delete_token: &str) -> Result<(), DomainError> {
        if !valid_id(id) {
            return Ok(());
        }
        let response = self
            .client
            .delete(format!("{}/links/{id}", self.endpoint))
            .bearer_auth(delete_token)
            .send()
            .await
            .map_err(|_| unavailable())?;
        match response.status().as_u16() {
            200..=299 | 404 => Ok(()),
            status => Err(rejection(status, None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::primitives::aes_gcm_decrypt;

    #[test]
    fn the_envelope_opens_with_the_key_and_the_share_aad_only() {
        let key = os_random()(KEY_BYTES);
        let nonce = os_random()(NONCE_BYTES);
        let envelope = seal(&key, &nonce, b"payload").unwrap();
        assert_eq!(envelope[0], 1);
        assert_eq!(&envelope[1..13], &nonce);
        assert_eq!(
            aes_gcm_decrypt(&key, &nonce, &envelope[13..], AAD).as_deref(),
            Some(&b"payload"[..])
        );
        assert!(aes_gcm_decrypt(&key, &nonce, &envelope[13..], b"other").is_none());
        assert_eq!(envelope.len(), 1 + 12 + b"payload".len() + 16);
    }

    #[test]
    fn the_endpoint_follows_the_site_unless_given() {
        let host = HttpPublicLinkHost::new(Some("https://bento.example/".into()), None).unwrap();
        assert_eq!(host.site(), "https://bento.example");
        assert_eq!(host.endpoint, "https://bento.example/api/share/v1");
        let host = HttpPublicLinkHost::new(None, Some("http://127.0.0.1:8788/api/share/v1/".into())).unwrap();
        assert_eq!(host.site(), DEFAULT_SITE);
        assert_eq!(host.endpoint, "http://127.0.0.1:8788/api/share/v1");
    }

    #[test]
    fn service_answers_map_to_engine_codes() {
        assert_eq!(rejection(429, Some("daily_limit")).code, "public_link_daily_limit");
        assert_eq!(rejection(507, None).code, "public_link_storage_full");
        assert_eq!(rejection(413, None).code, "public_link_too_large");
        assert_eq!(rejection(503, None).code, "public_link_unavailable");
    }
}
