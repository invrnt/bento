//! `PhoneMailboxPort` over HTTPS to the pairing relay (`docs/api/pairing-relay-contract.md` § Phone mailboxes).
//!
//! Buckets, registration secrets and sealed requests are never logged.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_ports::pairing::{MailboxItem, PhoneMailboxPort, PushTarget};

use crate::pairing::frames::{health_url, normalize_relay_url};

const TIMEOUT: Duration = Duration::from_secs(15);

fn unavailable(reason: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("reason".to_owned(), Value::from(reason));
    DomainError {
        code: "pairing_relay_unavailable".to_owned(),
        message: "The pairing relay is unavailable".to_owned(),
        details,
    }
}

fn rate_limited() -> DomainError {
    DomainError {
        code: "rate_limited".to_owned(),
        message: "Too many requests to this phone number; try again in a few minutes".to_owned(),
        details: Map::new(),
    }
}

/// The relay's `https://` origin for a `wss://` relay URL (`http://` for a loopback `ws://` one).
pub fn mailbox_base_url(relay_url: &str) -> Option<String> {
    let normalized = normalize_relay_url(relay_url).ok()?;
    if normalized.is_empty() {
        return None;
    }
    health_url(&normalized).strip_suffix("/v1/health").map(str::to_owned)
}

pub struct HttpPhoneMailbox {
    base: Option<String>,
    client: reqwest::Client,
}

impl HttpPhoneMailbox {
    pub fn new(relay_url: &str) -> Self {
        let client = crate::http_client::client_builder()
            .timeout(TIMEOUT)
            .user_agent("Bento")
            .build()
            .unwrap_or_default();
        Self {
            base: mailbox_base_url(relay_url),
            client,
        }
    }

    fn url(&self, bucket: &str, rest: &str) -> Result<String, DomainError> {
        let base = self.base.as_ref().ok_or_else(|| unavailable("relay_not_configured"))?;
        Ok(format!("{base}/v1/mailboxes/{bucket}{rest}"))
    }

    async fn check(response: Result<reqwest::Response, reqwest::Error>) -> Result<reqwest::Response, DomainError> {
        let response = response.map_err(|_| unavailable("relay_unreachable"))?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            429 => Err(rate_limited()),
            404 => Err(unavailable("relay_outdated")),
            _ => Err(unavailable("relay_error")),
        }
    }
}

#[derive(Deserialize)]
struct ListBody {
    items: Vec<ListItem>,
}

#[derive(Deserialize)]
struct ListItem {
    id: String,
    sealed: String,
}

#[async_trait]
impl PhoneMailboxPort for HttpPhoneMailbox {
    async fn register(
        &self,
        bucket: &str,
        device: &str,
        secret: &str,
        push: Option<&PushTarget>,
    ) -> Result<(), DomainError> {
        let url = self.url(bucket, &format!("/devices/{device}"))?;
        let body = json!({ "push": push });
        Self::check(self.client.put(url).bearer_auth(secret).json(&body).send().await).await?;
        Ok(())
    }

    async fn unregister(&self, bucket: &str, device: &str, secret: &str) -> Result<(), DomainError> {
        let url = self.url(bucket, &format!("/devices/{device}"))?;
        Self::check(self.client.delete(url).bearer_auth(secret).send().await).await?;
        Ok(())
    }

    async fn post(&self, bucket: &str, sealed: &str) -> Result<(), DomainError> {
        let url = self.url(bucket, "/requests")?;
        Self::check(self.client.post(url).json(&json!({ "sealed": sealed })).send().await).await?;
        Ok(())
    }

    async fn list(&self, bucket: &str) -> Result<Vec<MailboxItem>, DomainError> {
        let url = self.url(bucket, "/requests")?;
        let response = Self::check(self.client.get(url).send().await).await?;
        let body: ListBody = response.json().await.map_err(|_| unavailable("relay_error"))?;
        Ok(body
            .items
            .into_iter()
            .map(|item| MailboxItem {
                id: item.id,
                sealed: item.sealed,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_follows_the_relay_url() {
        assert_eq!(
            mailbox_base_url("wss://bento-relay.example.workers.dev/").as_deref(),
            Some("https://bento-relay.example.workers.dev")
        );
        assert_eq!(
            mailbox_base_url("ws://127.0.0.1:8787").as_deref(),
            Some("http://127.0.0.1:8787")
        );
        assert_eq!(mailbox_base_url(""), None);
        assert_eq!(mailbox_base_url("https://relay.example.com"), None);
    }

    #[test]
    fn push_targets_serialize_as_the_relay_expects() {
        let fcm = PushTarget::Fcm { token: "t".to_owned() };
        assert_eq!(
            serde_json::to_value(&fcm).unwrap(),
            json!({"type": "fcm", "token": "t"})
        );
        let web = PushTarget::Webpush {
            endpoint: "https://up.example/x".to_owned(),
            p256dh: "k".to_owned(),
            auth: "a".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&web).unwrap(),
            json!({"type": "webpush", "endpoint": "https://up.example/x", "p256dh": "k", "auth": "a"})
        );
    }
}
