//! AES-GCM, streaming blob AEAD, vault crypto, pairing crypto and the
//! device key store. Byte-compatible with earlier Bento versions; `apps/engine/conformance/*.json` pins the formats.
pub mod aes_gcm;
pub mod key_passphrase;
pub mod key_store;
pub mod noop;
pub mod pairing_crypto;
pub mod phone_mailbox;
pub mod primitives;
pub mod space_crypto;
pub mod stream_aead;
pub mod vault_crypto;

#[cfg(test)]
mod crypto_vectors;
#[cfg(test)]
pub(crate) mod test_support;

pub use self::aes_gcm::{LocalAesGcmEncryptionAdapter, decode_encryption_key};
pub use self::key_store::{InMemoryKeyStore, WrappedFileKeyStore, WrappingKey, load_wrapping_key};
pub use self::noop::NoOpEncryptionAdapter;
pub use self::pairing_crypto::{
    FallbackPairingKeys, PairingCryptoFactory, PairingCryptoSession, SAS_EMOJIS, verify_commitment,
};
pub use self::stream_aead::StreamingBlobCipher;
pub use self::vault_crypto::VaultCrypto;
