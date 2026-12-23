//! Member keys of shared spaces (architecture `shared-spaces.md` § Keys): Ed25519 signatures, the existing `BBOX`
//! sealed box to a member's X25519 key, signed (`BSGN`) envelopes and the safety emojis.
//!
//! ```txt
//! signed envelope = seal(keyring, purpose, "BSGN" | 1 | user_id u64 | key_version u32 | sig 64B | zlib(JSON), aad)
//! sig             = Ed25519(sign_priv, payload_signing_message(space_id, purpose, epoch, zlib(JSON)))
//! safety emojis   = 10 x 6 bits of HKDF-SHA256(safety_ikm(space_id, a, b), salt=None, info=SAFETY_INFO, 8)
//! ```
//!
//! Envelopes and sealed boxes reuse [`VaultCrypto`]; only the Ed25519 layer is new here.

use std::io::Write as _;

use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde_json::Value;
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{
    SAFETY_INFO, SIGNATURE_BYTES, SignatureVerifier, frame_signed, parse_signed, payload_signing_message, safety_ikm,
    safety_indexes,
};
use bento_domain::space_invites::{INVITE_AUTH_INFO, INVITE_SECRET_BYTES};
use bento_domain::space_membership::MemberKeys;
use bento_domain::vault::canonical_json;
use bento_ports::security::{OpenedSigned, SpaceCryptoPort};

use crate::security::pairing_crypto::SAS_EMOJIS;
use crate::security::primitives::{KEY_BYTES, RandomBytes, hkdf_sha256, hmac_sha256, os_random};
use crate::security::vault_crypto::{DEFAULT_MAX_JSON_BYTES, VaultCrypto, inflate_limited, x25519_public_key};

/// Device id of the transient identity that opens a member's sealed boxes (`open_sealed` wants a `dev_` id).
const MEMBER_BOX_IDENTITY: &str = "dev_space_member";

/// `SpaceCryptoPort` implementation. `random_bytes` is injectable only for known-answer tests.
#[derive(Clone)]
pub struct SpaceCrypto {
    vault: VaultCrypto,
    random: RandomBytes,
    max_json_bytes: i64,
}

impl std::fmt::Debug for SpaceCrypto {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SpaceCrypto()")
    }
}

impl Default for SpaceCrypto {
    fn default() -> Self {
        Self::new(None, None)
    }
}

fn invalid_keys() -> DomainError {
    DomainError::validation_failed("Member keys must be 32-byte keys", None)
}

impl SpaceCrypto {
    /// Same arguments and defaults as [`VaultCrypto::new`] (one random source for both layers).
    pub fn new(random_bytes: Option<RandomBytes>, max_json_bytes: Option<i64>) -> Self {
        let random = random_bytes.unwrap_or_else(os_random);
        let max_json_bytes = max_json_bytes.unwrap_or(DEFAULT_MAX_JSON_BYTES);
        Self {
            vault: VaultCrypto::new(Some(random.clone()), Some(max_json_bytes)),
            random,
            max_json_bytes,
        }
    }

    fn signing_key(keys: &MemberKeys) -> Result<SigningKey, DomainError> {
        let seed: Zeroizing<[u8; 32]> =
            Zeroizing::new(keys.sign_priv.as_slice().try_into().map_err(|_| invalid_keys())?);
        Ok(SigningKey::from_bytes(&seed))
    }

    fn random_key(&self) -> Vec<u8> {
        let bytes = (self.random)(KEY_BYTES);
        assert_eq!(bytes.len(), KEY_BYTES, "random source returned a short key");
        bytes
    }

    fn deflate(payload: &Value) -> Result<Vec<u8>, DomainError> {
        let failed = || DomainError::validation_failed("Sealed payload must be JSON serializable", None);
        let encoded = canonical_json(payload);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        encoder.write_all(&encoded).map_err(|_| failed())?;
        encoder.finish().map_err(|_| failed())
    }
}

impl SignatureVerifier for SpaceCrypto {
    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        let Ok(public_key) = <[u8; 32]>::try_from(public_key) else {
            return false;
        };
        let Ok(verifying_key) = VerifyingKey::from_bytes(&public_key) else {
            return false;
        };
        if signature.len() != SIGNATURE_BYTES {
            return false;
        }
        let Ok(signature) = Signature::from_slice(signature) else {
            return false;
        };
        verifying_key.verify_strict(message, &signature).is_ok()
    }
}

impl SpaceCryptoPort for SpaceCrypto {
    fn generate_member_keys(&self, key_version: i64) -> MemberKeys {
        MemberKeys {
            key_version,
            sign_priv: self.random_key(),
            box_priv: self.random_key(),
        }
    }

    fn sign_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        Ok(Self::signing_key(keys)?.verifying_key().to_bytes().to_vec())
    }

    fn box_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        x25519_public_key(&keys.box_priv)
            .map(|public| public.to_vec())
            .ok_or_else(invalid_keys)
    }

    fn sign(&self, keys: &MemberKeys, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok(Self::signing_key(keys)?.sign(message).to_bytes().to_vec())
    }

    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        SignatureVerifier::verify(self, public_key, message, signature)
    }

    fn verifier(&self) -> &dyn SignatureVerifier {
        self
    }

    fn seal_signed_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
        space_id: &str,
        user_id: i64,
        keys: &MemberKeys,
    ) -> Result<Vec<u8>, DomainError> {
        let compressed = Self::deflate(payload)?;
        let message = payload_signing_message(space_id, purpose, keyring.current_epoch, &compressed);
        let signature = SpaceCryptoPort::sign(self, keys, &message)?;
        let framed = frame_signed(user_id, keys.key_version, &signature, &compressed)?;
        self.vault.seal(keyring, purpose, &framed, aad)
    }

    fn open_signed_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<OpenedSigned, DomainError> {
        let plaintext = self.vault.open(keyring, purpose, envelope, aad)?;
        let frame = parse_signed(&plaintext)?;
        // `open` succeeded, so the envelope holds its whole prefix (epoch at bytes 6..10).
        let epoch_bytes: [u8; 4] = envelope
            .get(6..10)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| DomainError::integrity("envelope"))?;
        let epoch = i64::from(u32::from_be_bytes(epoch_bytes));
        let limit = max_json_bytes
            .map_or(self.max_json_bytes, |value| value.min(self.max_json_bytes))
            .max(0) as usize;
        let encoded =
            inflate_limited(&frame.payload, limit).ok_or_else(|| DomainError::integrity("envelope_payload"))?;
        let payload: Value =
            serde_json::from_slice(&encoded).map_err(|_| DomainError::integrity("envelope_payload"))?;
        Ok(OpenedSigned {
            user_id: frame.user_id,
            key_version: frame.key_version,
            signature: frame.signature,
            epoch,
            compressed: frame.payload,
            payload,
        })
    }

    fn seal_for_member(&self, box_pub: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        self.vault.seal_for_device(box_pub, plaintext, aad)
    }

    fn open_for_member(&self, keys: &MemberKeys, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        let public_key = x25519_public_key(&keys.box_priv).ok_or_else(|| DomainError::integrity("sealed_box"))?;
        let identity = DeviceIdentity {
            device_id: MEMBER_BOX_IDENTITY.to_owned(),
            private_key: keys.box_priv.clone(),
            public_key: public_key.to_vec(),
        };
        let opened = self.vault.open_sealed(&identity, sealed, aad);
        // The identity's private key is a copy of the member key: wipe it.
        let mut private_key = identity.private_key;
        zeroize::Zeroize::zeroize(&mut private_key);
        opened
    }

    fn safety_emojis(&self, space_id: &str, sign_pub_a: &[u8], sign_pub_b: &[u8]) -> Result<Vec<String>, DomainError> {
        let ikm = Zeroizing::new(safety_ikm(space_id, sign_pub_a, sign_pub_b));
        let bits = hkdf_sha256(ikm.as_slice(), None, SAFETY_INFO, 8);
        let indexes = safety_indexes(&bits)?;
        Ok(indexes.iter().map(|index| SAS_EMOJIS[*index].to_owned()).collect())
    }

    fn random_secret(&self) -> Vec<u8> {
        self.random_key()
    }

    fn invite_tag(&self, secret: &[u8], invite_id: &str, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        if secret.len() != INVITE_SECRET_BYTES {
            return Err(DomainError::validation_failed(
                "An invitation secret must have 32 bytes",
                None,
            ));
        }
        let key = Zeroizing::new(hkdf_sha256(
            secret,
            Some(invite_id.as_bytes()),
            INVITE_AUTH_INFO,
            KEY_BYTES,
        ));
        Ok(hmac_sha256(&key, message))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::security::test_support::{deterministic_random, flip_bit};
    use bento_domain::space_crypto::{SAFETY_EMOJI_COUNT, SIGNED_HEADER_BYTES};

    const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";

    fn crypto() -> SpaceCrypto {
        SpaceCrypto::new(Some(deterministic_random(b"space-crypto-tests")), None)
    }

    fn keyring(crypto: &SpaceCrypto) -> VaultKeyring {
        crypto.vault.generate_keyring(SPACE).unwrap()
    }

    #[test]
    fn rfc8032_test_vector_1() {
        let crypto = crypto();
        let keys = MemberKeys {
            key_version: 1,
            sign_priv: hex::decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap(),
            box_priv: vec![1; 32],
        };
        let public = hex::decode("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a").unwrap();
        let expected = hex::decode(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )
        .unwrap();
        assert_eq!(crypto.sign_public_key(&keys).unwrap(), public);
        assert_eq!(SpaceCryptoPort::sign(&crypto, &keys, b"").unwrap(), expected);
        assert!(SpaceCryptoPort::verify(&crypto, &public, b"", &expected));
    }

    #[test]
    fn sign_and_verify_reject_other_keys_tampering_and_malformed_input() {
        let crypto = crypto();
        let keys = crypto.generate_member_keys(1);
        let other = crypto.generate_member_keys(1);
        let public = crypto.sign_public_key(&keys).unwrap();
        let other_public = crypto.sign_public_key(&other).unwrap();
        let signature = SpaceCryptoPort::sign(&crypto, &keys, b"message").unwrap();
        assert_eq!(signature.len(), SIGNATURE_BYTES);
        assert!(SpaceCryptoPort::verify(&crypto, &public, b"message", &signature));
        assert!(crypto.verifier().verify(&public, b"message", &signature));
        assert!(!SpaceCryptoPort::verify(&crypto, &other_public, b"message", &signature));
        assert!(!SpaceCryptoPort::verify(&crypto, &public, b"messagf", &signature));
        assert!(!SpaceCryptoPort::verify(
            &crypto,
            &public,
            b"message",
            &flip_bit(&signature, 3)
        ));
        assert!(!SpaceCryptoPort::verify(&crypto, &public, b"message", &signature[..63]));
        assert!(!SpaceCryptoPort::verify(&crypto, &public, b"message", &[]));
        assert!(!SpaceCryptoPort::verify(&crypto, &public[..31], b"message", &signature));
        assert!(!SpaceCryptoPort::verify(&crypto, &[0u8; 32], b"message", &signature));
        // A non-canonical scalar (s >= L) is refused by strict verification.
        let mut high_s = signature.clone();
        high_s[63] |= 0xf0;
        assert!(!SpaceCryptoPort::verify(&crypto, &public, b"message", &high_s));
        let short = MemberKeys {
            key_version: 1,
            sign_priv: vec![1; 31],
            box_priv: vec![1; 32],
        };
        assert!(SpaceCryptoPort::sign(&crypto, &short, b"m").is_err());
        assert!(crypto.sign_public_key(&short).is_err());
    }

    #[test]
    fn generated_keys_are_distinct_with_32_byte_publics() {
        let crypto = SpaceCrypto::default();
        let a = crypto.generate_member_keys(1);
        let b = crypto.generate_member_keys(2);
        assert_eq!(a.key_version, 1);
        assert_eq!(b.key_version, 2);
        assert_eq!(a.sign_priv.len(), 32);
        assert_eq!(a.box_priv.len(), 32);
        assert_ne!(a.sign_priv, a.box_priv);
        assert_ne!(a.sign_priv, b.sign_priv);
        assert_ne!(a.box_priv, b.box_priv);
        assert_eq!(crypto.sign_public_key(&a).unwrap().len(), 32);
        assert_eq!(crypto.box_public_key(&a).unwrap().len(), 32);
        assert_ne!(crypto.sign_public_key(&a).unwrap(), crypto.sign_public_key(&b).unwrap());
        assert_ne!(crypto.box_public_key(&a).unwrap(), crypto.box_public_key(&b).unwrap());
    }

    #[test]
    fn signed_envelopes_round_trip_and_carry_a_verifiable_frame() {
        let crypto = crypto();
        let keyring = keyring(&crypto);
        let keys = crypto.generate_member_keys(3);
        let payload = json!({"ops": [{"entity": "asset", "id": "a"}], "b": 1});
        let envelope = crypto
            .seal_signed_json(
                &keyring,
                SealPurpose::Sync,
                &payload,
                SPACE.as_bytes(),
                SPACE,
                777_000_002,
                &keys,
            )
            .unwrap();
        let opened = crypto
            .open_signed_json(&keyring, SealPurpose::Sync, &envelope, SPACE.as_bytes(), None)
            .unwrap();
        assert_eq!(opened.payload, payload);
        assert_eq!(opened.user_id, 777_000_002);
        assert_eq!(opened.key_version, 3);
        assert_eq!(opened.epoch, keyring.current_epoch);
        assert_eq!(opened.signature.len(), SIGNATURE_BYTES);
        let message = payload_signing_message(SPACE, SealPurpose::Sync, opened.epoch, &opened.compressed);
        let public = crypto.sign_public_key(&keys).unwrap();
        assert!(SpaceCryptoPort::verify(&crypto, &public, &message, &opened.signature));
        let other_purpose = payload_signing_message(SPACE, SealPurpose::Snapshot, opened.epoch, &opened.compressed);
        assert!(!SpaceCryptoPort::verify(
            &crypto,
            &public,
            &other_purpose,
            &opened.signature
        ));
        // The framed payload is exactly what an unsigned envelope carries.
        let unsigned = crypto.vault.open(
            &keyring,
            SealPurpose::Sync,
            &crypto
                .vault
                .seal_json(&keyring, SealPurpose::Sync, &payload, SPACE.as_bytes())
                .unwrap(),
            SPACE.as_bytes(),
        );
        assert_eq!(unsigned.unwrap(), opened.compressed);
        let plaintext = crypto
            .vault
            .open(&keyring, SealPurpose::Sync, &envelope, SPACE.as_bytes())
            .unwrap();
        assert_eq!(plaintext.len(), SIGNED_HEADER_BYTES + opened.compressed.len());
    }

    #[test]
    fn damaged_unsigned_or_oversized_envelopes_fail_with_integrity() {
        let crypto = crypto();
        let keyring = keyring(&crypto);
        let keys = crypto.generate_member_keys(1);
        let payload = json!({"text": "x".repeat(200)});
        let envelope = crypto
            .seal_signed_json(&keyring, SealPurpose::Sync, &payload, SPACE.as_bytes(), SPACE, 5, &keys)
            .unwrap();
        let open = |bytes: &[u8], aad: &[u8], limit: Option<i64>| {
            crypto.open_signed_json(&keyring, SealPurpose::Sync, bytes, aad, limit)
        };
        let last_bit = envelope.len() * 8 - 1;
        assert_eq!(
            open(&flip_bit(&envelope, last_bit), SPACE.as_bytes(), None)
                .unwrap_err()
                .code,
            "integrity_failed"
        );
        assert_eq!(open(&envelope, b"other", None).unwrap_err().code, "integrity_failed");
        assert_eq!(
            open(&envelope[..20], SPACE.as_bytes(), None).unwrap_err().code,
            "integrity_failed"
        );
        assert_eq!(
            open(&envelope, SPACE.as_bytes(), Some(10)).unwrap_err().code,
            "integrity_failed"
        );
        assert!(open(&envelope, SPACE.as_bytes(), Some(10_000)).is_ok());
        let wrong_purpose = crypto.open_signed_json(&keyring, SealPurpose::Snapshot, &envelope, SPACE.as_bytes(), None);
        assert_eq!(wrong_purpose.unwrap_err().code, "integrity_failed");
        let unsigned = crypto
            .vault
            .seal_json(&keyring, SealPurpose::Sync, &payload, SPACE.as_bytes())
            .unwrap();
        assert_eq!(
            open(&unsigned, SPACE.as_bytes(), None).unwrap_err().code,
            "integrity_failed"
        );
    }

    #[test]
    fn member_boxes_round_trip_and_bind_their_aad() {
        let crypto = crypto();
        let keys = crypto.generate_member_keys(1);
        let box_pub = crypto.box_public_key(&keys).unwrap();
        let sealed = crypto
            .seal_for_member(&box_pub, b"keyring json", b"spc_a\0\0\0\0\x01")
            .unwrap();
        assert_eq!(&sealed[..4], b"BBOX");
        assert_eq!(
            crypto.open_for_member(&keys, &sealed, b"spc_a\0\0\0\0\x01").unwrap(),
            b"keyring json".to_vec()
        );
        assert_eq!(
            crypto
                .open_for_member(&keys, &sealed, b"spc_a\0\0\0\0\x02")
                .unwrap_err()
                .code,
            "integrity_failed"
        );
        let other = crypto.generate_member_keys(1);
        assert!(crypto.open_for_member(&other, &sealed, b"spc_a\0\0\0\0\x01").is_err());
        assert!(crypto.seal_for_member(&box_pub[..31], b"x", b"").is_err());
    }

    #[test]
    fn invite_tags_match_a_known_vector_and_bind_secret_invite_and_message() {
        let crypto = crypto();
        let secret: Vec<u8> = (0u8..32).collect();
        let invite = "inv_AAAAAAAAAAAAAAAAAAAAAA";
        let tag = crypto.invite_tag(&secret, invite, b"hello").unwrap();
        // Computed with Python's hmac/hashlib (RFC 5869 extract and expand, then HMAC).
        assert_eq!(
            hex::encode(&tag),
            "8e244ae5bc8a4df076fe1afee2bb3c7c439b93c8f2c7e0446b8362c2760ac7f1"
        );
        assert_ne!(tag, crypto.invite_tag(&flip_bit(&secret, 0), invite, b"hello").unwrap());
        assert_ne!(
            tag,
            crypto
                .invite_tag(&secret, "inv_BBBBBBBBBBBBBBBBBBBBBB", b"hello")
                .unwrap()
        );
        assert_ne!(tag, crypto.invite_tag(&secret, invite, b"hellp").unwrap());
        for wrong in [&secret[..31], &secret[..0]] {
            assert_eq!(
                crypto.invite_tag(wrong, invite, b"hello").unwrap_err().code,
                "validation_failed"
            );
        }
    }

    #[test]
    fn invite_secrets_are_random_and_32_bytes() {
        let crypto = SpaceCrypto::default();
        let secret = crypto.random_secret();
        assert_eq!(secret.len(), INVITE_SECRET_BYTES);
        assert_ne!(secret, crypto.random_secret());
    }

    #[test]
    fn safety_emojis_are_ten_symmetric_and_space_bound() {
        let crypto = crypto();
        let a = crypto.sign_public_key(&crypto.generate_member_keys(1)).unwrap();
        let b = crypto.sign_public_key(&crypto.generate_member_keys(1)).unwrap();
        let emojis = crypto.safety_emojis(SPACE, &a, &b).unwrap();
        assert_eq!(emojis.len(), SAFETY_EMOJI_COUNT);
        assert!(emojis.iter().all(|emoji| SAS_EMOJIS.contains(&emoji.as_str())));
        assert_eq!(emojis, crypto.safety_emojis(SPACE, &b, &a).unwrap());
        assert_ne!(
            emojis,
            crypto.safety_emojis("spc_BBBBBBBBBBBBBBBBBBBBBB", &a, &b).unwrap()
        );
    }
}
