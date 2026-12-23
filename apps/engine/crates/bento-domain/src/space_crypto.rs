//! Byte formats of shared-space signatures (architecture `shared-spaces.md` § Signed payloads, § Keys messages,
//! § Invitations): the `BSGN` frame inside a sealed envelope, the messages each signature covers, the re-key proof,
//! grant additional data and the input of the safety emojis.
//!
//! Pure: no keys and no Ed25519 here. Signing and verifying are `bento_ports::security::SpaceCryptoPort`; the
//! domain rules take a [`SignatureVerifier`] so they stay testable without real keys.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::errors::DomainError;
use crate::security::SealPurpose;
use crate::vault::canonical_json;

pub const SIGNED_MAGIC: &[u8; 4] = b"BSGN";
pub const SIGNED_VERSION: u8 = 1;
pub const SIGNATURE_BYTES: usize = 64;
pub const SIGN_PUBLIC_KEY_BYTES: usize = 32;
pub const BOX_PUBLIC_KEY_BYTES: usize = 32;
/// `"BSGN" | version | user_id u64 | key_version u32 | signature`.
pub const SIGNED_HEADER_BYTES: usize = 4 + 1 + 8 + 4 + SIGNATURE_BYTES;

const PAYLOAD_CONTEXT: &[u8] = b"bento/v1/space-sig";
const DOCUMENT_CONTEXT: &[u8] = b"bento/v1/space-doc";
const REKEY_CONTEXT: &[u8] = b"bento/v1/space-rekey";
const GRANT_CONTEXT: &[u8] = b"bento/v1/space-grant";
/// HKDF info of the safety emojis (the adapter derives 60 bits from [`safety_ikm`] with it).
pub const SAFETY_INFO: &[u8] = b"bento/v1/space-safety";
/// Number of safety emojis shown for a pair of members (6 bits each).
pub const SAFETY_EMOJI_COUNT: usize = 10;
/// Field of a plaintext control document that carries its signature.
pub const SIG_FIELD: &str = "sig";

/// Checks an Ed25519 signature. Implemented by the crypto adapter; tests use a deterministic fake.
pub trait SignatureVerifier: Send + Sync {
    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool;
}

/// The parsed `BSGN` frame of a shared-space envelope's plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedFrame {
    pub user_id: i64,
    pub key_version: i64,
    pub signature: Vec<u8>,
    /// `zlib(JSON)`, exactly what an unsigned envelope would carry.
    pub payload: Vec<u8>,
}

fn frame_error() -> DomainError {
    DomainError::integrity("signed_frame")
}

/// `"BSGN" | 1 | user_id u64 BE | key_version u32 BE | signature | payload`.
pub fn frame_signed(user_id: i64, key_version: i64, signature: &[u8], payload: &[u8]) -> Result<Vec<u8>, DomainError> {
    let user_id = u64::try_from(user_id).map_err(|_| frame_error())?;
    let key_version = u32::try_from(key_version).map_err(|_| frame_error())?;
    if signature.len() != SIGNATURE_BYTES {
        return Err(frame_error());
    }
    let mut out = Vec::with_capacity(SIGNED_HEADER_BYTES + payload.len());
    out.extend_from_slice(SIGNED_MAGIC);
    out.push(SIGNED_VERSION);
    out.extend_from_slice(&user_id.to_be_bytes());
    out.extend_from_slice(&key_version.to_be_bytes());
    out.extend_from_slice(signature);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Fails with `IntegrityError("signed_frame")` on a wrong magic or version, a short frame, or ids out of range.
pub fn parse_signed(bytes: &[u8]) -> Result<SignedFrame, DomainError> {
    if bytes.len() < SIGNED_HEADER_BYTES || &bytes[..4] != SIGNED_MAGIC || bytes[4] != SIGNED_VERSION {
        return Err(frame_error());
    }
    let user_id = u64::from_be_bytes(bytes[5..13].try_into().expect("8 bytes"));
    let key_version = u32::from_be_bytes(bytes[13..17].try_into().expect("4 bytes"));
    let user_id = i64::try_from(user_id).map_err(|_| frame_error())?;
    if user_id <= 0 || key_version == 0 {
        return Err(frame_error());
    }
    Ok(SignedFrame {
        user_id,
        key_version: i64::from(key_version),
        signature: bytes[17..SIGNED_HEADER_BYTES].to_vec(),
        payload: bytes[SIGNED_HEADER_BYTES..].to_vec(),
    })
}

/// What a payload signature covers:
/// `"bento/v1/space-sig" | 0 | space_id | 0 | purpose u8 | epoch u32 BE | SHA-256(payload)`.
pub fn payload_signing_message(space_id: &str, purpose: SealPurpose, epoch: i64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PAYLOAD_CONTEXT.len() + space_id.len() + 39);
    out.extend_from_slice(PAYLOAD_CONTEXT);
    out.push(0);
    out.extend_from_slice(space_id.as_bytes());
    out.push(0);
    out.push(purpose.value());
    out.extend_from_slice(&(epoch as u32).to_be_bytes());
    out.extend_from_slice(&Sha256::digest(payload));
    out
}

/// A control document without its `sig` field.
pub fn unsigned_document(document: &Map<String, Value>) -> Map<String, Value> {
    let mut unsigned = document.clone();
    unsigned.remove(SIG_FIELD);
    unsigned
}

/// What a control document signature covers: `"bento/v1/space-doc" | 0 | canonical JSON without "sig"`.
pub fn document_signing_message(document: &Map<String, Value>) -> Vec<u8> {
    let mut out = DOCUMENT_CONTEXT.to_vec();
    out.push(0);
    out.extend_from_slice(&canonical_json(&Value::Object(unsigned_document(document))));
    out
}

/// The `sig` of a control document, decoded; `None` when absent or malformed.
pub fn document_signature(document: &Map<String, Value>) -> Option<Vec<u8>> {
    let text = document.get(SIG_FIELD)?.as_str()?;
    let signature = crate::sync_codec::b64url_decode(text).ok()?;
    (signature.len() == SIGNATURE_BYTES).then_some(signature)
}

/// `verify(public_key, document_signing_message(document), document.sig)`.
pub fn verify_document(verifier: &dyn SignatureVerifier, public_key: &[u8], document: &Map<String, Value>) -> bool {
    match document_signature(document) {
        Some(signature) => verifier.verify(public_key, &document_signing_message(document), &signature),
        None => false,
    }
}

/// What a re-key proof covers (signed by the **new** signing key):
/// `"bento/v1/space-rekey" | 0 | space_id | 0 | user_id u64 BE | key_version u32 BE | sign_pub | box_pub`.
pub fn rekey_proof_message(space_id: &str, user_id: i64, key_version: i64, sign_pub: &[u8], box_pub: &[u8]) -> Vec<u8> {
    let mut out = REKEY_CONTEXT.to_vec();
    out.push(0);
    out.extend_from_slice(space_id.as_bytes());
    out.push(0);
    out.extend_from_slice(&(user_id as u64).to_be_bytes());
    out.extend_from_slice(&(key_version as u32).to_be_bytes());
    out.extend_from_slice(sign_pub);
    out.extend_from_slice(box_pub);
    out
}

/// Additional data of a keyring grant in a keys message: `space_id | 0 | epoch u32 BE`.
pub fn keys_grant_aad(space_id: &str, epoch: i64) -> Vec<u8> {
    let mut out = space_id.as_bytes().to_vec();
    out.push(0);
    out.extend_from_slice(&(epoch as u32).to_be_bytes());
    out
}

pub const KEY_COMMITMENT_CONTEXT: &[u8] = b"bento/v1/space-key-commitment";
pub const KEY_COMMITMENT_BYTES: usize = 32;

/// The commitment a keys message carries to the key of its epoch (signed with the message):
/// `SHA-256("bento/v1/space-key-commitment" | 0 | space_id | 0 | epoch u32 BE | key)`. A grant that opens to any
/// other key is detected, so a member cannot hand one person a wrong key while everyone else gets the right one.
pub fn key_commitment(space_id: &str, epoch: i64, key: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(KEY_COMMITMENT_CONTEXT);
    hasher.update([0]);
    hasher.update(space_id.as_bytes());
    hasher.update([0]);
    hasher.update((epoch as u32).to_be_bytes());
    hasher.update(key);
    hasher.finalize().to_vec()
}

/// Additional data of an invitation grant: `"bento/v1/space-grant" | 0 | space_id | 0 | invite_id`.
pub fn invite_grant_aad(space_id: &str, invite_id: &str) -> Vec<u8> {
    let mut out = GRANT_CONTEXT.to_vec();
    out.push(0);
    out.extend_from_slice(space_id.as_bytes());
    out.push(0);
    out.extend_from_slice(invite_id.as_bytes());
    out
}

/// Input key of the safety emojis of a pair of members: `SHA-256(space_id | min(a, b) | max(a, b))`. Symmetric, so
/// both people see the same emojis.
pub fn safety_ikm(space_id: &str, sign_pub_a: &[u8], sign_pub_b: &[u8]) -> [u8; 32] {
    let (low, high) = if sign_pub_a <= sign_pub_b {
        (sign_pub_a, sign_pub_b)
    } else {
        (sign_pub_b, sign_pub_a)
    };
    let mut hasher = Sha256::new();
    hasher.update(space_id.as_bytes());
    hasher.update(low);
    hasher.update(high);
    hasher.finalize().into()
}

/// Indexes (0..64) of the safety emojis from at least 8 bytes of HKDF output: the first 60 bits, 6 bits each, most
/// significant first.
pub fn safety_indexes(bits: &[u8]) -> Result<[usize; SAFETY_EMOJI_COUNT], DomainError> {
    if bits.len() < 8 {
        return Err(DomainError::validation_failed("Safety emojis need 60 bits", None));
    }
    let value = u64::from_be_bytes(bits[..8].try_into().expect("8 bytes"));
    let mut out = [0usize; SAFETY_EMOJI_COUNT];
    for (index, slot) in out.iter_mut().enumerate() {
        let shift = 64 - 6 * (index as u32 + 1);
        *slot = ((value >> shift) & 63) as usize;
    }
    Ok(out)
}

#[cfg(test)]
pub mod test_verifier {
    //! A deterministic stand-in for Ed25519 in pure tests: the "public key" is the secret, and a signature is
    //! `SHA-256(key | message)` twice.
    use super::*;

    pub struct FakeVerifier;

    pub fn fake_sign(key: &[u8], message: &[u8]) -> Vec<u8> {
        let digest = Sha256::new().chain_update(key).chain_update(message).finalize();
        [digest.as_slice(), digest.as_slice()].concat()
    }

    impl SignatureVerifier for FakeVerifier {
        fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
            fake_sign(public_key, message) == signature
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::test_verifier::{FakeVerifier, fake_sign};
    use super::*;
    use crate::sync_codec::b64url_encode;

    #[test]
    fn frames_round_trip_and_reject_damage() {
        let signature = [7u8; 64];
        let framed = frame_signed(777_000_002, 3, &signature, b"zlib").unwrap();
        assert_eq!(framed.len(), SIGNED_HEADER_BYTES + 4);
        let frame = parse_signed(&framed).unwrap();
        assert_eq!(
            frame,
            SignedFrame {
                user_id: 777_000_002,
                key_version: 3,
                signature: signature.to_vec(),
                payload: b"zlib".to_vec()
            }
        );
        let mut wrong_magic = framed.clone();
        wrong_magic[0] = b'X';
        assert!(parse_signed(&wrong_magic).is_err());
        let mut wrong_version = framed.clone();
        wrong_version[4] = 2;
        assert!(parse_signed(&wrong_version).is_err());
        assert!(parse_signed(&framed[..SIGNED_HEADER_BYTES - 1]).is_err());
        assert!(frame_signed(1, 1, &[0; 63], b"").is_err());
        assert!(frame_signed(-1, 1, &signature, b"").is_err());
        let zero_version = frame_signed(1, 0, &signature, b"").unwrap();
        assert!(parse_signed(&zero_version).is_err());
        // An unsigned (personal) zlib payload never parses as a frame.
        assert!(parse_signed(&[0x78, 0x9c, 1, 2, 3]).is_err());
    }

    #[test]
    fn payload_signatures_bind_space_purpose_epoch_and_payload() {
        let base = payload_signing_message("spc_a", SealPurpose::Sync, 2, b"p");
        assert_ne!(base, payload_signing_message("spc_b", SealPurpose::Sync, 2, b"p"));
        assert_ne!(base, payload_signing_message("spc_a", SealPurpose::Snapshot, 2, b"p"));
        assert_ne!(base, payload_signing_message("spc_a", SealPurpose::Sync, 3, b"p"));
        assert_ne!(base, payload_signing_message("spc_a", SealPurpose::Sync, 2, b"q"));
        assert!(base.starts_with(b"bento/v1/space-sig\0spc_a\0\x01\0\0\0\x02"));
    }

    #[test]
    fn documents_are_signed_without_their_sig() {
        let key = b"owner-key";
        let mut document = json!({"bento": "space-header", "v": 1, "b": [1, 2]})
            .as_object()
            .cloned()
            .unwrap();
        let signature = fake_sign(key, &document_signing_message(&document));
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        assert!(verify_document(&FakeVerifier, key, &document));
        assert!(!verify_document(&FakeVerifier, b"other", &document));
        let mut changed = document.clone();
        changed.insert("v".into(), Value::from(2));
        assert!(!verify_document(&FakeVerifier, key, &changed));
        let mut unsigned = document.clone();
        unsigned.remove(SIG_FIELD);
        assert!(!verify_document(&FakeVerifier, key, &unsigned));
        unsigned.insert(SIG_FIELD.into(), Value::from("short"));
        assert!(!verify_document(&FakeVerifier, key, &unsigned));
    }

    #[test]
    fn safety_input_is_symmetric_and_space_bound() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        assert_eq!(safety_ikm("spc_x", &a, &b), safety_ikm("spc_x", &b, &a));
        assert_ne!(safety_ikm("spc_x", &a, &b), safety_ikm("spc_y", &a, &b));
        let indexes = safety_indexes(&[0xff; 8]).unwrap();
        assert_eq!(indexes, [63; 10]);
        let indexes = safety_indexes(&[0b0000_0100, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(indexes[0], 1);
        assert!(safety_indexes(&[0; 7]).is_err());
    }

    #[test]
    fn aads_and_proofs_are_distinct() {
        assert_eq!(keys_grant_aad("spc_a", 3), b"spc_a\0\0\0\0\x03".to_vec());
        assert_ne!(invite_grant_aad("spc_a", "inv_1"), invite_grant_aad("spc_a", "inv_2"));
        assert_ne!(
            rekey_proof_message("spc_a", 7, 2, &[1; 32], &[2; 32]),
            rekey_proof_message("spc_a", 7, 3, &[1; 32], &[2; 32])
        );
    }
}
