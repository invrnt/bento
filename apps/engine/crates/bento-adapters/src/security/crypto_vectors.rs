//! Known-answer vectors pinning every Telegram-first crypto format.
//!
//! `apps/engine/conformance/crypto_vectors.json` was recorded from fixed inputs; it pins the formats earlier Bento
//! versions wrote. Any refactor that changes a byte of any format fails here. Three checks: recomputing every format
//! matches the fixture, the published vectors still open, and every format follows the spec formulas recomputed from
//! raw primitives.

use std::collections::BTreeMap;
use std::path::Path;

use ::aes_gcm::Aes256Gcm;
use ::aes_gcm::aead::{Aead, KeyInit, Payload};
use bento_domain::security::{BlobCipherParams, RecoveryWrap, SealPurpose, VaultKeyring};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::vault::canonical_json;
use bento_ports::security::FallbackTranscript;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::security::primitives::{RandomBytes, b64url_decode, hkdf_sha256, hmac_sha256, vault_subkey};
use crate::security::stream_aead::{blob_file_key, encode_blob_header};
use crate::security::test_support::{deterministic_random, load, pattern, sha256_hex, unhex};
use crate::security::vault_crypto::recovery_wrap_key;
use crate::security::{
    PairingCryptoFactory, SAS_EMOJIS, StreamingBlobCipher, VaultCrypto, WrappedFileKeyStore, verify_commitment,
};

const VAULT_ID: &str = "vlt_kat";
const PAIRING_PASSWORD: &[u8] = b"MXR9T4WA";
const FALLBACK_REQUEST_ID: &str = "req_kat_ñ";
const REMOVED_DEVICE_ID: &str = "dev_removed_kat";
const SUBKEY_LABELS: [&str; 6] = ["blob", "sync", "snapshot", "header-mac", "device-record", "pairing"];
const SIZES: [usize; 6] = [0, 1, 4095, 4096, 4097, 9000];
const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn wrapping_key() -> Vec<u8> {
    (64u8..96).collect()
}

fn keyring() -> VaultKeyring {
    VaultKeyring::new(
        VAULT_ID,
        2,
        BTreeMap::from([(1, (0u8..32).collect()), (2, (32u8..64).collect())]),
    )
    .unwrap()
}

fn blob_params() -> BlobCipherParams {
    BlobCipherParams::new(1, (100u8..116).collect(), (200u8..207).collect(), 4096).unwrap()
}

fn fixture() -> Value {
    load("crypto_vectors.json")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn purposes() -> [(&'static str, SealPurpose); 4] {
    [
        ("sync", SealPurpose::Sync),
        ("snapshot", SealPurpose::Snapshot),
        ("device_record", SealPurpose::DeviceRecord),
        ("pairing", SealPurpose::Pairing),
    ]
}

fn transcript(device: &[u8], guest_eph: &[u8], host_eph: &[u8]) -> FallbackTranscript {
    FallbackTranscript {
        request_id: FALLBACK_REQUEST_ID.to_owned(),
        guest_device_public_key: device.to_vec(),
        guest_ephemeral_public_key: guest_eph.to_vec(),
        host_ephemeral_public_key: host_eph.to_vec(),
    }
}

fn sas_list(sas: &(String, String, String, String)) -> Value {
    json!([sas.0, sas.1, sas.2, sas.3])
}

fn gcm_decrypt(key: &[u8], nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> Vec<u8> {
    Aes256Gcm::new_from_slice(key)
        .unwrap()
        .decrypt(
            <&::aes_gcm::aead::Nonce<Aes256Gcm>>::try_from(nonce).unwrap(),
            Payload { msg: ciphertext, aad },
        )
        .expect("spec decryption")
}

fn gcm_encrypt(key: &[u8], nonce: &[u8], plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
    Aes256Gcm::new_from_slice(key)
        .unwrap()
        .encrypt(
            <&::aes_gcm::aead::Nonce<Aes256Gcm>>::try_from(nonce).unwrap(),
            Payload { msg: plaintext, aad },
        )
        .unwrap()
}

fn x25519(private: &[u8], public: &[u8]) -> Vec<u8> {
    let secret = StaticSecret::from(<[u8; 32]>::try_from(private).unwrap());
    let peer = PublicKey::from(<[u8; 32]>::try_from(public).unwrap());
    secret.diffie_hellman(&peer).as_bytes().to_vec()
}

fn x25519_public(private: &[u8]) -> Vec<u8> {
    PublicKey::from(&StaticSecret::from(<[u8; 32]>::try_from(private).unwrap()))
        .to_bytes()
        .to_vec()
}

fn sas_from_value(bits: &[u8]) -> Value {
    let value = u32::from(bits[0]) << 16 | u32::from(bits[1]) << 8 | u32::from(bits[2]);
    json!(
        [18, 12, 6, 0]
            .iter()
            .map(|shift| SAS_EMOJIS[((value >> shift) & 63) as usize])
            .collect::<Vec<_>>()
    )
}

/// Every format recomputed from the fixed inputs, keyed like the fixture (same random-draw order as the fixture).
async fn compute_vectors(directory: &Path) -> serde_json::Map<String, Value> {
    let ring = keyring();
    let mut vectors = serde_json::Map::new();
    vectors.insert(
        "inputs".into(),
        json!({
            "vault_id": VAULT_ID,
            "vmk": {"1": hex::encode(&ring.keys[&1]), "2": hex::encode(&ring.keys[&2])},
            "pairing_password": "MXR9T4WA",
            "wrapping_key": hex::encode(wrapping_key()),
        }),
    );
    let mut subkeys = serde_json::Map::new();
    for label in SUBKEY_LABELS {
        for epoch in [1, 2] {
            subkeys.insert(
                format!("{label}@{epoch}"),
                hex::encode(vault_subkey(&ring, label, Some(epoch)).unwrap()).into(),
            );
        }
    }
    vectors.insert("subkeys".into(), subkeys.into());

    let crypto = VaultCrypto::new(Some(deterministic_random(b"vault")), None);
    vectors.insert(
        "keyring_json".into(),
        String::from_utf8(crypto.keyring_to_bytes(&ring).unwrap())
            .unwrap()
            .into(),
    );

    let params = blob_params();
    let cipher = StreamingBlobCipher::new(Default::default()).unwrap();
    let mut blobs = serde_json::Map::new();
    for size in SIZES {
        let source = directory.join(format!("plain-{size}"));
        let destination = directory.join(format!("blob-{size}"));
        std::fs::write(&source, pattern(size)).unwrap();
        cipher
            .encrypt_file(&source, &destination, &ring, &params)
            .await
            .unwrap();
        let ciphertext = std::fs::read(&destination).unwrap();
        let mut entry = json!({"size": ciphertext.len(), "sha256": sha256_hex(&ciphertext)});
        if size <= 1 {
            entry["hex"] = hex::encode(&ciphertext).into();
        }
        blobs.insert(size.to_string(), entry);
    }
    vectors.insert(
        "blob_v2".into(),
        json!({
            "params": {
                "epoch": params.epoch,
                "file_salt": hex::encode(&params.file_salt),
                "nonce_prefix": hex::encode(&params.nonce_prefix),
                "segment_size": params.segment_size,
            },
            "header": hex::encode(encode_blob_header(&params).unwrap()),
            "file_key": hex::encode(blob_file_key(&ring, 1, &params.file_salt).unwrap()),
            "ciphertexts": blobs,
        }),
    );

    let mut envelopes = serde_json::Map::new();
    for (name, purpose) in purposes() {
        let envelope = crypto.seal(&ring, purpose, b"envelope payload", b"aad").unwrap();
        envelopes.insert(name.into(), hex::encode(envelope).into());
    }
    vectors.insert("envelope".into(), envelopes.into());
    // zlib output may differ byte-wise between implementations: keep the envelope prefix and what opens.
    let json_envelope = crypto
        .seal_json(
            &ring,
            SealPurpose::Sync,
            &json!({"bento": "sync-batch", "v": 1, "ops": [{"filename": "café.jpg"}]}),
            b"",
        )
        .unwrap();
    vectors.insert("envelope_json".into(), hex::encode(json_envelope).into());

    let unsigned = canonical_json(&json!({"bento": "vault-header", "v": 1, "vault_id": VAULT_ID, "current_epoch": 2}));
    vectors.insert(
        "header_mac".into(),
        json!({
            "unsigned": String::from_utf8(unsigned.clone()).unwrap(),
            "mac": crypto.header_mac(&ring, &unsigned).unwrap(),
        }),
    );

    let code = crypto.generate_recovery_code();
    let secret = recovery_secret(&code);
    let wrap = crypto.wrap_for_recovery(&ring, &code).unwrap();
    vectors.insert(
        "recovery".into(),
        json!({
            "code": code,
            "secret": hex::encode(&secret),
            "wrap_key": hex::encode(recovery_wrap_key(&secret, VAULT_ID)),
            "wrap": {"alg": wrap.alg, "nonce": wrap.nonce, "wrapped_keyring": wrap.wrapped_keyring},
        }),
    );

    let identity = crypto.generate_device_identity();
    vectors.insert(
        "device_identity".into(),
        json!({
            "device_id": identity.device_id,
            "public_key": hex::encode(&identity.public_key),
            "serialized": String::from_utf8(crypto.device_identity_to_bytes(&identity).unwrap()).unwrap(),
        }),
    );
    vectors.insert(
        "sealed_box".into(),
        hex::encode(
            crypto
                .seal_for_device(&identity.public_key, b"sealed keyring", VAULT_ID.as_bytes())
                .unwrap(),
        )
        .into(),
    );

    let grants = VaultCrypto::new(Some(deterministic_random(b"keys-grant")), None);
    let (sender, recipient) = (grants.generate_device_identity(), grants.generate_device_identity());
    vectors.insert(
        "grant_auth".into(),
        json!({
            "sender": String::from_utf8(grants.device_identity_to_bytes(&sender).unwrap()).unwrap(),
            "recipient": String::from_utf8(grants.device_identity_to_bytes(&recipient).unwrap()).unwrap(),
            "payload": "keys grant payload",
            "auth": grants.grant_auth(&sender, &recipient.public_key, b"keys grant payload").unwrap(),
        }),
    );
    // `build_keys_message` (bento-application) by its spec, with the same crypto calls in the same order.
    let sealed = b64url_encode(
        &grants
            .seal_for_device(
                &recipient.public_key,
                &grants.keyring_to_bytes(&ring).unwrap(),
                VAULT_ID.as_bytes(),
            )
            .unwrap(),
    );
    let auth_payload = keys_grant_auth_payload(&sender.device_id, &recipient.device_id, &sealed);
    let auth = grants
        .grant_auth(&sender, &recipient.public_key, &auth_payload)
        .unwrap();
    let keys_message = canonical_json(&json!({
        "bento": "keys",
        "v": 2,
        "vault_id": VAULT_ID,
        "epoch": 2,
        "sender_device_id": sender.device_id,
        "removed_device_ids": [REMOVED_DEVICE_ID],
        "grants": {recipient.device_id.clone(): {"sealed": sealed, "auth": auth}},
    }));
    vectors.insert("keys_message".into(), String::from_utf8(keys_message).unwrap().into());

    let pairing = PairingCryptoFactory::new(Some(deterministic_random(b"pairing")));
    let host = pairing.host_session(PAIRING_PASSWORD).unwrap();
    let guest = pairing.guest_session(PAIRING_PASSWORD).unwrap();
    let (host_hello, guest_hello) = (host.start().unwrap(), guest.start().unwrap());
    host.finish(&guest_hello).unwrap();
    guest.finish(&host_hello).unwrap();
    let (host_confirmation, guest_confirmation) = (host.confirmation().unwrap(), guest.confirmation().unwrap());
    host.verify_peer_confirmation(&guest_confirmation).unwrap();
    guest.verify_peer_confirmation(&host_confirmation).unwrap();
    let frames = |session: &crate::security::PairingCryptoSession, kind: &str| -> Vec<String> {
        (0..2)
            .map(|n| {
                let message = json!({"type": kind, "n": n});
                hex::encode(session.encrypt_message(message.as_object().unwrap()).unwrap())
            })
            .collect()
    };
    vectors.insert(
        "pairing".into(),
        json!({
            "host_hello": hex::encode(&host_hello),
            "guest_hello": hex::encode(&guest_hello),
            "host_confirmation": hex::encode(&host_confirmation),
            "guest_confirmation": hex::encode(&guest_confirmation),
            "sas": sas_list(&host.sas().unwrap()),
            "g2h_frames": frames(&guest, "join_request"),
            "h2g_frames": frames(&host, "vault_grant"),
        }),
    );

    let fallback = PairingCryptoFactory::new(Some(deterministic_random(b"fallback")));
    let (first, second) = (fallback.fallback_keys(), fallback.fallback_keys());
    let t = transcript(&identity.public_key, &first.public_key(), &second.public_key());
    let guest_sas = first.sas_with(&second.public_key(), &t).unwrap();
    assert_eq!(guest_sas, second.sas_with(&first.public_key(), &t).unwrap());
    vectors.insert(
        "fallback".into(),
        json!({
            "public_keys": [hex::encode(first.public_key()), hex::encode(second.public_key())],
            "request_id": FALLBACK_REQUEST_ID,
            "guest_device_public_key": hex::encode(&identity.public_key),
            "commitment": first.commitment(&identity.public_key, FALLBACK_REQUEST_ID).unwrap(),
            "sas": sas_list(&guest_sas),
        }),
    );
    let grant_key = first.grant_key_with(&second.public_key(), &t).unwrap();
    assert_eq!(grant_key, second.grant_key_with(&first.public_key(), &t).unwrap());
    vectors.insert(
        "fallback_grant".into(),
        json!({
            "grant_key": hex::encode(&grant_key),
            "grant": hex::encode(second.seal_grant(&first.public_key(), b"sealed keyring", &t).unwrap()),
        }),
    );

    let store = WrappedFileKeyStore::new(directory.join("secure"), &wrapping_key())
        .unwrap()
        .with_random_bytes(deterministic_random(b"keystore"));
    store.put("vault.keyring", b"key store secret").await.unwrap();
    vectors.insert(
        "key_store_file".into(),
        hex::encode(std::fs::read(directory.join("secure").join("vault.keyring.bin")).unwrap()).into(),
    );
    vectors.insert("sas_emojis".into(), json!(SAS_EMOJIS.to_vec()));
    vectors
}

fn keys_grant_auth_payload(sender_device_id: &str, recipient_device_id: &str, sealed: &str) -> Vec<u8> {
    canonical_json(&json!({
        "bento": "keys-grant",
        "v": 2,
        "vault_id": VAULT_ID,
        "epoch": 2,
        "sender_device_id": sender_device_id,
        "recipient_device_id": recipient_device_id,
        "removed_device_ids": [REMOVED_DEVICE_ID],
        "sealed": sealed,
    }))
}

/// The 20-byte secret inside a canonical recovery code (36 Crockford chars = 160-bit secret || 20-bit checksum);
/// asserts the checksum (top 20 bits of SHA-256(secret)) on the way.
fn recovery_secret(code: &str) -> Vec<u8> {
    let bits: Vec<u8> = code
        .replace('-', "")
        .chars()
        .flat_map(|char| {
            let value = CROCKFORD.find(char).expect("Crockford character") as u8;
            (0..5).rev().map(move |shift| (value >> shift) & 1)
        })
        .collect();
    assert_eq!(bits.len(), 180);
    let secret: Vec<u8> = bits[..160]
        .chunks(8)
        .map(|byte| byte.iter().fold(0u8, |acc, bit| acc << 1 | bit))
        .collect();
    let checksum = bits[160..].iter().fold(0u32, |acc, bit| acc << 1 | u32::from(*bit));
    let digest = Sha256::digest(&secret);
    assert_eq!(
        checksum,
        (u32::from(digest[0]) << 16 | u32::from(digest[1]) << 8 | u32::from(digest[2])) >> 4
    );
    secret
}

#[tokio::test]
async fn formats_match_published_vectors() {
    let directory = tempfile::tempdir().unwrap();
    let vectors = compute_vectors(directory.path()).await;
    let fixture = fixture();
    let fixture = fixture.as_object().unwrap();
    let ring = keyring();
    let mut sections: Vec<&String> = fixture.keys().chain(vectors.keys()).collect();
    sections.sort();
    sections.dedup();
    for section in sections {
        if section == "envelope_json" {
            // Same envelope header and nonce, and both open to the same canonical JSON.
            let ours = unhex(&vectors[section]);
            let theirs = unhex(&fixture[section]);
            assert_eq!(ours[..22], theirs[..22], "crypto format changed: {section}");
            let crypto = VaultCrypto::new(None, None);
            assert_eq!(
                crypto.open_json(&ring, SealPurpose::Sync, &ours, b"", None).unwrap(),
                crypto.open_json(&ring, SealPurpose::Sync, &theirs, b"", None).unwrap(),
            );
            continue;
        }
        assert_eq!(
            vectors.get(section),
            fixture.get(section),
            "crypto format changed: {section}"
        );
    }
}

#[tokio::test]
async fn published_vectors_still_decrypt() {
    let fixture = fixture();
    let ring = keyring();
    let crypto = VaultCrypto::new(None, None);

    for (name, purpose) in purposes() {
        let envelope = unhex(&fixture["envelope"][name]);
        assert_eq!(
            crypto.open(&ring, purpose, &envelope, b"aad").unwrap(),
            b"envelope payload"
        );
    }
    let opened = crypto
        .open_json(&ring, SealPurpose::Sync, &unhex(&fixture["envelope_json"]), b"", None)
        .unwrap();
    assert_eq!(opened["ops"], json!([{"filename": "café.jpg"}]));

    let mac = &fixture["header_mac"];
    assert!(crypto.verify_header_mac(&ring, s(&mac["unsigned"]).as_bytes(), Some(s(&mac["mac"]))));

    let recovery = &fixture["recovery"];
    let wrap = RecoveryWrap {
        alg: s(&recovery["wrap"]["alg"]).to_owned(),
        nonce: s(&recovery["wrap"]["nonce"]).to_owned(),
        wrapped_keyring: s(&recovery["wrap"]["wrapped_keyring"]).to_owned(),
        confirmed_at: None,
    };
    assert_eq!(
        crypto
            .unwrap_with_recovery(&wrap, s(&recovery["code"]), VAULT_ID)
            .unwrap(),
        ring
    );

    let identity = crypto
        .device_identity_from_bytes(s(&fixture["device_identity"]["serialized"]).as_bytes())
        .unwrap();
    assert_eq!(
        hex::encode(&identity.public_key),
        s(&fixture["device_identity"]["public_key"])
    );
    assert_eq!(
        crypto
            .open_sealed(&identity, &unhex(&fixture["sealed_box"]), VAULT_ID.as_bytes())
            .unwrap(),
        b"sealed keyring"
    );

    let grant_vector = &fixture["grant_auth"];
    let sender = crypto
        .device_identity_from_bytes(s(&grant_vector["sender"]).as_bytes())
        .unwrap();
    let recipient = crypto
        .device_identity_from_bytes(s(&grant_vector["recipient"]).as_bytes())
        .unwrap();
    assert!(crypto.verify_grant_auth(
        &recipient,
        &sender.public_key,
        s(&grant_vector["payload"]).as_bytes(),
        s(&grant_vector["auth"])
    ));
    let keys: Value = serde_json::from_str(s(&fixture["keys_message"])).unwrap();
    assert_eq!(keys["sender_device_id"], json!(sender.device_id));
    assert_eq!(keys["removed_device_ids"], json!([REMOVED_DEVICE_ID]));
    let grant = &keys["grants"][&recipient.device_id];
    let payload = keys_grant_auth_payload(&sender.device_id, &recipient.device_id, s(&grant["sealed"]));
    assert!(crypto.verify_grant_auth(&recipient, &sender.public_key, &payload, s(&grant["auth"])));
    let opened = crypto
        .open_sealed(
            &recipient,
            &b64url_decode(s(&grant["sealed"])).unwrap(),
            VAULT_ID.as_bytes(),
        )
        .unwrap();
    assert_eq!(crypto.keyring_from_bytes(&opened).unwrap(), ring);

    let directory = tempfile::tempdir().unwrap();
    let blob = directory.path().join("blob");
    let plain = directory.path().join("plain");
    std::fs::write(&blob, unhex(&fixture["blob_v2"]["ciphertexts"]["1"]["hex"])).unwrap();
    StreamingBlobCipher::new(Default::default())
        .unwrap()
        .decrypt_file(&blob, &plain, &ring, None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&plain).unwrap(), pattern(1));

    let secure = directory.path().join("secure");
    std::fs::create_dir(&secure).unwrap();
    std::fs::write(secure.join("vault.keyring.bin"), unhex(&fixture["key_store_file"])).unwrap();
    let store = WrappedFileKeyStore::new(&secure, &wrapping_key()).unwrap();
    assert_eq!(store.get("vault.keyring").await.unwrap().unwrap(), b"key store secret");

    assert_eq!(
        crypto
            .keyring_from_bytes(s(&fixture["keyring_json"]).as_bytes())
            .unwrap(),
        ring
    );

    let fallback = &fixture["fallback"];
    assert!(verify_commitment(
        s(&fallback["commitment"]),
        &unhex(&fallback["public_keys"][0]),
        &unhex(&fallback["guest_device_public_key"]),
        s(&fallback["request_id"]),
    ));
    assert_eq!(b64url_decode(s(&mac["mac"])).unwrap().len(), 32);
}

/// `random_bytes` as the SPAKE2 `entropy_f` of earlier Bento versions (python-spake2) seen through the `spake2` crate
/// (64 bytes, reversed endianness).
struct Entropy(RandomBytes);

impl rand_core_06::RngCore for Entropy {
    fn next_u32(&mut self) -> u32 {
        unimplemented!()
    }

    fn next_u64(&mut self) -> u64 {
        unimplemented!()
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let mut bytes = (self.0)(dest.len());
        bytes.reverse();
        dest.copy_from_slice(&bytes);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core_06::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core_06::CryptoRng for Entropy {}

/// Recompute every format straight from the architecture spec using raw primitives.
#[test]
fn published_vectors_follow_spec_formulas() {
    let fixture = fixture();
    let vmk1: Vec<u8> = (0u8..32).collect();
    let vmk2: Vec<u8> = (32u8..64).collect();
    let salt = VAULT_ID.as_bytes();
    let hkdf = |ikm: &[u8], salt: Option<&[u8]>, info: &[u8]| hkdf_sha256(ikm, salt, info, 32);
    let info = |label: &str| [b"bento/v1/".as_slice(), label.as_bytes()].concat();

    for (name, value) in fixture["subkeys"].as_object().unwrap() {
        let (label, epoch) = name.split_once('@').unwrap();
        let vmk = if epoch == "1" { &vmk1 } else { &vmk2 };
        assert_eq!(hex::encode(hkdf(vmk, Some(salt), &info(label))), s(value), "{name}");
    }
    assert_eq!(fixture["subkeys"].as_object().unwrap().len(), SUBKEY_LABELS.len() * 2);

    let blob = &fixture["blob_v2"];
    let file_salt: Vec<u8> = (100u8..116).collect();
    let prefix: Vec<u8> = (200u8..207).collect();
    let header = [
        b"BNT2".as_slice(),
        &[2],
        1u32.to_be_bytes().as_slice(),
        file_salt.as_slice(),
        4096u32.to_be_bytes().as_slice(),
        prefix.as_slice(),
    ]
    .concat();
    assert_eq!(header.len(), 36);
    assert_eq!(hex::encode(&header), s(&blob["header"]));
    let file_key = hkdf(
        &hkdf(&vmk1, Some(salt), b"bento/v1/blob"),
        Some(&file_salt),
        b"bento/v1/blob-file",
    );
    assert_eq!(hex::encode(&file_key), s(&blob["file_key"]));
    let segment = |index: u32, last: bool, data: &[u8]| {
        let nonce = [prefix.as_slice(), index.to_be_bytes().as_slice(), &[u8::from(last)]].concat();
        gcm_encrypt(&file_key, &nonce, data, &header)
    };
    for size in SIZES {
        let plain = pattern(size);
        let chunks: Vec<&[u8]> = if plain.is_empty() {
            vec![&plain[..]]
        } else {
            plain.chunks(4096).collect()
        };
        let mut ciphertext = header.clone();
        for (index, chunk) in chunks.iter().enumerate() {
            ciphertext.extend(segment(index as u32, index == chunks.len() - 1, chunk));
        }
        let entry = &blob["ciphertexts"][size.to_string()];
        assert_eq!(ciphertext.len() as u64, entry["size"].as_u64().unwrap(), "{size}");
        assert_eq!(sha256_hex(&ciphertext), s(&entry["sha256"]), "{size}");
    }

    for (name, code, label) in [
        ("sync", 1u8, "sync"),
        ("snapshot", 2, "snapshot"),
        ("device_record", 3, "device-record"),
        ("pairing", 4, "pairing"),
    ] {
        let envelope = unhex(&fixture["envelope"][name]);
        assert_eq!(&envelope[..4], b"BENV");
        assert_eq!((envelope[4], envelope[5]), (1, code));
        assert_eq!(envelope[6..10], 2u32.to_be_bytes());
        let key = hkdf(&vmk2, Some(salt), &info(label));
        let aad = [&envelope[..22], b"aad".as_slice()].concat();
        assert_eq!(
            gcm_decrypt(&key, &envelope[10..22], &envelope[22..], &aad),
            b"envelope payload"
        );
    }

    let mac = &fixture["header_mac"];
    let raw_mac = hmac_sha256(
        &hkdf(&vmk2, Some(salt), b"bento/v1/header-mac"),
        s(&mac["unsigned"]).as_bytes(),
    );
    assert_eq!(b64url_decode(s(&mac["mac"])).unwrap(), raw_mac);
    assert!(!s(&mac["mac"]).contains('='));

    let recovery = &fixture["recovery"];
    let secret = unhex(&recovery["secret"]);
    assert_eq!(recovery_secret(s(&recovery["code"])), secret);
    let wrap_key = hkdf(&secret, Some(b"bento/v1/recovery"), salt);
    assert_eq!(hex::encode(&wrap_key), s(&recovery["wrap_key"]));
    let keyring_json = gcm_decrypt(
        &wrap_key,
        &b64url_decode(s(&recovery["wrap"]["nonce"])).unwrap(),
        &b64url_decode(s(&recovery["wrap"]["wrapped_keyring"])).unwrap(),
        salt,
    );
    assert_eq!(keyring_json, s(&fixture["keyring_json"]).as_bytes());

    let identity: Value = serde_json::from_str(s(&fixture["device_identity"]["serialized"])).unwrap();
    let private = b64url_decode(s(&identity["private_key"])).unwrap();
    let recipient_public = x25519_public(&private);
    let sealed = unhex(&fixture["sealed_box"]);
    assert_eq!(&sealed[..5], b"BBOX\x01");
    let (ephemeral, nonce) = (&sealed[5..37], &sealed[37..49]);
    let box_key = hkdf(
        &x25519(&private, ephemeral),
        Some(&[ephemeral, recipient_public.as_slice()].concat()),
        b"bento/v1/sealed-box",
    );
    assert_eq!(
        gcm_decrypt(&box_key, nonce, &sealed[49..], &[&sealed[..49], salt].concat()),
        b"sealed keyring"
    );

    let grant_vector = &fixture["grant_auth"];
    let sender: Value = serde_json::from_str(s(&grant_vector["sender"])).unwrap();
    let recipient: Value = serde_json::from_str(s(&grant_vector["recipient"])).unwrap();
    let sender_public = x25519_public(&b64url_decode(s(&sender["private_key"])).unwrap());
    let recipient_private = b64url_decode(s(&recipient["private_key"])).unwrap();
    let grant_recipient_public = x25519_public(&recipient_private);
    let static_shared = x25519(&recipient_private, &sender_public);
    let ordered = if sender_public <= grant_recipient_public {
        [sender_public.as_slice(), grant_recipient_public.as_slice()].concat()
    } else {
        [grant_recipient_public.as_slice(), sender_public.as_slice()].concat()
    };
    let grant_auth_key = hkdf(&static_shared, Some(&ordered), b"bento/v1/keys-grant-auth");
    assert_eq!(
        b64url_decode(s(&grant_vector["auth"])).unwrap(),
        hmac_sha256(&grant_auth_key, s(&grant_vector["payload"]).as_bytes())
    );

    let keys: Value = serde_json::from_str(s(&fixture["keys_message"])).unwrap();
    assert_eq!(s(&fixture["keys_message"]).as_bytes(), canonical_json(&keys));
    let recipient_id = s(&recipient["device_id"]);
    let grant = &keys["grants"][recipient_id];
    assert_eq!(
        keys,
        json!({
            "bento": "keys",
            "v": 2,
            "vault_id": VAULT_ID,
            "epoch": 2,
            "sender_device_id": sender["device_id"],
            "removed_device_ids": [REMOVED_DEVICE_ID],
            "grants": {recipient_id: {"sealed": grant["sealed"], "auth": grant["auth"]}},
        })
    );
    let auth_payload = keys_grant_auth_payload(s(&sender["device_id"]), recipient_id, s(&grant["sealed"]));
    assert_eq!(
        b64url_decode(s(&grant["auth"])).unwrap(),
        hmac_sha256(&grant_auth_key, &auth_payload)
    );
    let grant_box = b64url_decode(s(&grant["sealed"])).unwrap();
    let grant_box_key = hkdf(
        &x25519(&recipient_private, &grant_box[5..37]),
        Some(&[&grant_box[5..37], grant_recipient_public.as_slice()].concat()),
        b"bento/v1/sealed-box",
    );
    assert_eq!(
        gcm_decrypt(
            &grant_box_key,
            &grant_box[37..49],
            &grant_box[49..],
            &[&grant_box[..49], salt].concat()
        ),
        s(&fixture["keyring_json"]).as_bytes()
    );

    let pairing = &fixture["pairing"];
    let entropy = deterministic_random(b"pairing");
    let password = Password::new(PAIRING_PASSWORD);
    let (host_id, guest_id) = (Identity::new(b"bento-host"), Identity::new(b"bento-guest"));
    let (host, host_hello) =
        Spake2::<Ed25519Group>::start_a_with_rng(&password, &host_id, &guest_id, Entropy(entropy.clone()));
    let (guest, guest_hello) =
        Spake2::<Ed25519Group>::start_b_with_rng(&password, &host_id, &guest_id, Entropy(entropy));
    assert_eq!(
        hex::encode([&[1u8][..], host_hello.as_slice()].concat()),
        s(&pairing["host_hello"])
    );
    assert_eq!(
        hex::encode([&[1u8][..], guest_hello.as_slice()].concat()),
        s(&pairing["guest_hello"])
    );
    let shared = host.finish(&guest_hello).unwrap();
    assert_eq!(shared, guest.finish(&host_hello).unwrap());
    assert_eq!(
        hex::encode([&[2u8][..], hmac_sha256(&shared, b"host-confirm").as_slice()].concat()),
        s(&pairing["host_confirmation"])
    );
    assert_eq!(
        hex::encode([&[2u8][..], hmac_sha256(&shared, b"guest-confirm").as_slice()].concat()),
        s(&pairing["guest_confirmation"])
    );
    assert_eq!(
        pairing["sas"],
        sas_from_value(&hkdf_sha256(&shared, None, b"bento/v1/pairing/sas", 3))
    );
    for (direction, label, kind) in [
        ("g2h_frames", "g2h", "join_request"),
        ("h2g_frames", "h2g", "vault_grant"),
    ] {
        let key = hkdf(&shared, None, &info(&format!("pairing/{label}")));
        for (counter, frame) in pairing[direction].as_array().unwrap().iter().enumerate() {
            let frame = unhex(frame);
            assert_eq!(frame[0], 0x03);
            let nonce = [[0u8; 4].as_slice(), (counter as u64).to_be_bytes().as_slice()].concat();
            let plain: Value = serde_json::from_slice(&gcm_decrypt(&key, &nonce, &frame[1..], b"")).unwrap();
            assert_eq!(plain, json!({"type": kind, "n": counter}));
        }
    }

    let fallback = &fixture["fallback"];
    let fallback_entropy = deterministic_random(b"fallback");
    let (first, second) = (fallback_entropy(32), fallback_entropy(32));
    let publics = [x25519_public(&first), x25519_public(&second)];
    assert_eq!(
        json!([hex::encode(&publics[0]), hex::encode(&publics[1])]),
        fallback["public_keys"]
    );
    let request_id = s(&fallback["request_id"]).as_bytes();
    let device_key = unhex(&fallback["guest_device_public_key"]);
    assert_eq!(device_key, recipient_public);
    let commitment = Sha256::digest(
        [
            b"bento/v1/pair-commit".as_slice(),
            publics[0].as_slice(),
            device_key.as_slice(),
            request_id,
        ]
        .concat(),
    );
    assert_eq!(b64url_decode(s(&fallback["commitment"])).unwrap(), commitment.to_vec());
    assert!(!s(&fallback["commitment"]).contains('='));
    let fallback_shared = x25519(&first, &publics[1]);
    let transcript_salt = Sha256::digest(
        [
            request_id,
            device_key.as_slice(),
            publics[0].as_slice(),
            publics[1].as_slice(),
        ]
        .concat(),
    )
    .to_vec();
    assert_eq!(
        fallback["sas"],
        sas_from_value(&hkdf_sha256(
            &fallback_shared,
            Some(&transcript_salt),
            b"bento/v1/pairing/fallback-sas",
            3
        ))
    );
    let grant_key = hkdf(
        &fallback_shared,
        Some(&transcript_salt),
        b"bento/v1/pairing/fallback-grant",
    );
    assert_eq!(hex::encode(&grant_key), s(&fixture["fallback_grant"]["grant_key"]));
    let grant = unhex(&fixture["fallback_grant"]["grant"]);
    assert_eq!(
        gcm_decrypt(&grant_key, &grant[..12], &grant[12..], request_id),
        b"sealed keyring"
    );

    let stored = unhex(&fixture["key_store_file"]);
    assert_eq!(&stored[..5], b"BKEY\x01");
    assert_eq!(
        gcm_decrypt(&wrapping_key(), &stored[5..17], &stored[17..], b"vault.keyring"),
        b"key store secret"
    );
}
