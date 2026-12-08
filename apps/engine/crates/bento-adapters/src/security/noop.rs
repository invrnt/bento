//! Port of `bento/adapters/security/noop.py`.

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};

use crate::security::primitives::validation_failed;

#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpEncryptionAdapter;

impl NoOpEncryptionAdapter {
    pub async fn encrypt(&self, source_ref: &str) -> Result<(String, EncryptionMetadata), DomainError> {
        Ok((source_ref.to_owned(), unencrypted_metadata()))
    }

    /// Python raised a plain `ValueError` here; it surfaces as `validation_failed` with the same message.
    pub async fn decrypt(&self, source_ref: &str, metadata: &EncryptionMetadata) -> Result<String, DomainError> {
        if metadata.mode != EncryptionMode::None {
            return Err(validation_failed(
                "NoOpEncryptionAdapter can only decrypt unencrypted blobs",
            ));
        }
        Ok(source_ref.to_owned())
    }
}

#[async_trait]
impl bento_ports::security::EncryptionPort for NoOpEncryptionAdapter {
    async fn encrypt(&self, source_ref: &str) -> Result<(String, EncryptionMetadata), DomainError> {
        NoOpEncryptionAdapter::encrypt(self, source_ref).await
    }

    async fn decrypt(&self, source_ref: &str, metadata: &EncryptionMetadata) -> Result<String, DomainError> {
        NoOpEncryptionAdapter::decrypt(self, source_ref, metadata).await
    }
}

/// `EncryptionMetadata(mode=EncryptionMode.NONE)` with the dataclass defaults.
fn unencrypted_metadata() -> EncryptionMetadata {
    EncryptionMetadata {
        mode: EncryptionMode::None,
        key_id: None,
        nonce: None,
        tag: None,
        key_epoch: None,
        format_version: 1,
        cipher_header_sha256: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn noop_encryption_round_trip_returns_same_reference() {
        let adapter = NoOpEncryptionAdapter;
        let (encrypted_ref, metadata) = adapter.encrypt("tmp/upload.bin").await.unwrap();
        let decrypted_ref = adapter.decrypt(&encrypted_ref, &metadata).await.unwrap();
        assert_eq!(encrypted_ref, "tmp/upload.bin");
        assert_eq!(decrypted_ref, "tmp/upload.bin");
        assert_eq!(metadata, unencrypted_metadata());
    }

    #[tokio::test]
    async fn noop_encryption_rejects_encrypted_metadata() {
        let adapter = NoOpEncryptionAdapter;
        let mut metadata = unencrypted_metadata();
        metadata.mode = EncryptionMode::AesGcm;
        let error = adapter.decrypt("tmp/upload.bin", &metadata).await.unwrap_err();
        assert!(error.message.contains("can only decrypt unencrypted blobs"));
    }
}
