//! Port of `bento/infrastructure/mtproto/client.py`.
//!
//! MTProto (grammers) client construction for this device.

use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::telegram_mtproto::client::{ClientOptions, MtprotoClient};
use bento_adapters::telegram_mtproto::errors::not_authorized;
use bento_adapters::telegram_mtproto::session::ClientFactory;
use bento_domain::errors::DomainError;

use super::config::{ClientIdentity, TelegramAppCredentials};
use super::flood::BoxFuture;

pub type IdentityProvider = Arc<dyn Fn() -> BoxFuture<'static, Result<ClientIdentity, DomainError>> + Send + Sync>;

/// `ClientFactory`: an in-memory copy of the stored Telethon `StringSession` per process, announced as
/// `Bento (<device suffix>)`.
///
/// Flood waits are never slept inside grammers (its retry policy has a zero flood threshold); `FloodWaitPolicy`
/// owns them. Updates are always received (grammers reads them on every connection), which `wait_for_activity`
/// and the QR login need, as Telethon's `receive_updates=True, catch_up=False` did.
pub struct MtprotoClientFactory {
    credentials: TelegramAppCredentials,
    identity: IdentityProvider,
}

/// Python name of [`MtprotoClientFactory`].
pub type TelethonClientFactory = MtprotoClientFactory;

impl MtprotoClientFactory {
    pub fn new(credentials: TelegramAppCredentials, identity: IdentityProvider) -> Self {
        Self { credentials, identity }
    }

    /// The `initConnection` parameters of a new client.
    pub async fn options(&self) -> Result<ClientOptions, DomainError> {
        let identity = (self.identity)().await?;
        Ok(ClientOptions {
            api_id: self.credentials.api_id,
            api_hash: self.credentials.api_hash.clone(),
            device_model: identity.device_model,
            system_version: identity.system_version,
            app_version: identity.app_version,
            use_ipv6: false,
        })
    }
}

#[async_trait]
impl ClientFactory for MtprotoClientFactory {
    async fn create(&self, session_string: &str) -> Result<MtprotoClient, DomainError> {
        let options = self.options().await?;
        // An unreadable stored session cannot sign anything in: the device reads as signed out.
        MtprotoClient::new(session_string, options).map_err(|_| not_authorized())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn client_factory_announces_bento() {
        let identity: IdentityProvider = Arc::new(|| {
            Box::pin(async {
                Ok(ClientIdentity {
                    device_model: "Bento (a1b2c3)".to_string(),
                    system_version: "Linux 6.8".to_string(),
                    app_version: "0.1.0".to_string(),
                })
            })
        });
        let factory = MtprotoClientFactory::new(
            TelegramAppCredentials {
                api_id: 42,
                api_hash: "hash".to_string(),
            },
            identity,
        );
        let options = factory.options().await.unwrap();
        assert_eq!(options.api_id, 42);
        assert_eq!(options.api_hash, "hash");
        assert_eq!(options.device_model, "Bento (a1b2c3)");
        assert_eq!(options.system_version, "Linux 6.8");
        assert_eq!(options.app_version, "0.1.0");
        assert!(!format!("{options:?}").contains("hash\""));

        // An empty session builds a signed-out client without touching the network.
        let client = factory.create("").await.unwrap();
        assert!(client.save_session().is_empty());
        assert!(!client.is_connected());
    }
}
