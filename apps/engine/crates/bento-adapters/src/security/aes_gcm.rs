//! Port of `bento/adapters/security/aes_gcm.py`: legacy v1 blob envelopes (streaming AES-256-GCM).
//!
//! ```txt
//! BENTOENC\x01 | key_id_len u8 | key_id | nonce 12B | ciphertext | tag 16B      (AAD = everything before ciphertext)
//! ```
//!
//! Files can be large, so encryption and decryption stream in 1 MiB chunks through [`GcmStream`] (AES-256 in
//! counter mode plus GHASH), which produces exactly the bytes of one-shot AES-256-GCM.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ::aes_gcm::aes::Aes256;
use ::aes_gcm::aes::cipher::{BlockCipherEncrypt, KeyInit};
use async_trait::async_trait;
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};

use crate::security::primitives::{
    RandomBytes, b64url_encode, bytes_eq, create_temporary, io_failure, os_random, run_blocking, validation_failed,
};

const MAGIC: &[u8] = b"BENTOENC\x01";
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const CHUNK_BYTES: usize = 1024 * 1024;

pub const LEGACY_V1_MAGIC: &[u8] = MAGIC;

/// Parsed v1 envelope: `BENTOENC\x01 | key_id_len u8 | key_id | nonce 12B | ciphertext | tag 16B`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyEnvelope {
    pub header: Vec<u8>,
    pub key_id: String,
    pub nonce: Vec<u8>,
    pub tag: Vec<u8>,
    pub ciphertext_bytes: i64,
}

/// Failure of [`decrypt_legacy_body`]: Python raised `InvalidTag` (after the last chunk) or a domain error.
#[derive(Debug, thiserror::Error)]
pub enum LegacyBodyError {
    #[error("Encrypted blob authentication failed")]
    InvalidTag,
    #[error("{0}")]
    Domain(DomainError),
}

impl From<DomainError> for LegacyBodyError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

/// Parse a v1 envelope and leave `source` positioned at the first ciphertext byte.
pub fn read_legacy_envelope<R: Read + Seek>(source: &mut R) -> Result<LegacyEnvelope, DomainError> {
    let (header, key_id, nonce) = read_header(source)?;
    let tag = read_tag(source)?;
    let end = source.seek(SeekFrom::End(0)).map_err(|error| io_failure(&error))? as i64;
    let ciphertext_bytes = end - header.len() as i64 - TAG_BYTES as i64;
    if ciphertext_bytes < 0 {
        return Err(validation_failed("Encrypted blob is truncated"));
    }
    source
        .seek(SeekFrom::Start(header.len() as u64))
        .map_err(|error| io_failure(&error))?;
    Ok(LegacyEnvelope {
        header,
        key_id,
        nonce,
        tag,
        ciphertext_bytes,
    })
}

/// Stream-decrypt a v1 body into `write`; fails with [`LegacyBodyError::InvalidTag`] after the last chunk if tampered.
///
/// Plaintext is emitted before the tag is verified, so callers must discard it on failure.
pub fn decrypt_legacy_body<R: Read>(
    source: &mut R,
    envelope: &LegacyEnvelope,
    key: &[u8],
    write: &mut dyn FnMut(&[u8]) -> Result<(), DomainError>,
) -> Result<(), LegacyBodyError> {
    let mut stream = GcmStream::new(key, &envelope.nonce, &envelope.header)?;
    let mut remaining = envelope.ciphertext_bytes.max(0) as usize;
    let mut buffer = vec![0u8; CHUNK_BYTES.min(remaining.max(1))];
    while remaining > 0 {
        let wanted = CHUNK_BYTES.min(remaining);
        let read = read_some(source, &mut buffer[..wanted])?;
        if read == 0 {
            return Err(validation_failed("Encrypted blob is truncated").into());
        }
        remaining -= read;
        let chunk = &mut buffer[..read];
        stream.decrypt_in_place(chunk);
        write(chunk)?;
    }
    if !bytes_eq(&stream.finalize(), &envelope.tag) {
        return Err(LegacyBodyError::InvalidTag);
    }
    Ok(())
}

/// Streaming AES-256-GCM envelope encryption for large local files.
pub struct LocalAesGcmEncryptionAdapter {
    key: Zeroizing<Vec<u8>>,
    key_id: String,
    temp_dir: PathBuf,
    random: RandomBytes,
}

impl std::fmt::Debug for LocalAesGcmEncryptionAdapter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalAesGcmEncryptionAdapter")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

impl LocalAesGcmEncryptionAdapter {
    pub fn new(key: &[u8], key_id: &str, temp_dir: impl Into<PathBuf>) -> Result<Self, DomainError> {
        if key.len() != 32 {
            return Err(validation_failed(
                "Bento encryption key must decode to exactly 32 bytes",
            ));
        }
        if key_id.is_empty() || key_id.len() > 255 {
            return Err(validation_failed(
                "Bento encryption key id must contain between 1 and 255 bytes",
            ));
        }
        Ok(Self {
            key: Zeroizing::new(key.to_vec()),
            key_id: key_id.to_owned(),
            temp_dir: temp_dir.into(),
            random: os_random(),
        })
    }

    /// Replace the nonce source (known-answer tests only).
    pub fn with_random_bytes(mut self, random: RandomBytes) -> Self {
        self.random = random;
        self
    }

    pub async fn encrypt(&self, source_ref: &str) -> Result<(String, EncryptionMetadata), DomainError> {
        let worker = self.worker();
        let source = PathBuf::from(source_ref);
        run_blocking(move || worker.encrypt_file(&source)).await
    }

    pub async fn decrypt(&self, source_ref: &str, metadata: &EncryptionMetadata) -> Result<String, DomainError> {
        let worker = self.worker();
        let source = PathBuf::from(source_ref);
        let metadata = metadata.clone();
        run_blocking(move || worker.decrypt_file(&source, &metadata)).await
    }

    fn worker(&self) -> Worker {
        Worker {
            key: self.key.clone(),
            key_id: self.key_id.clone(),
            temp_dir: self.temp_dir.clone(),
            random: self.random.clone(),
        }
    }
}

#[async_trait]
impl bento_ports::security::EncryptionPort for LocalAesGcmEncryptionAdapter {
    async fn encrypt(&self, source_ref: &str) -> Result<(String, EncryptionMetadata), DomainError> {
        LocalAesGcmEncryptionAdapter::encrypt(self, source_ref).await
    }

    async fn decrypt(&self, source_ref: &str, metadata: &EncryptionMetadata) -> Result<String, DomainError> {
        LocalAesGcmEncryptionAdapter::decrypt(self, source_ref, metadata).await
    }
}

/// Owned copy of the adapter state moved into a blocking task.
struct Worker {
    key: Zeroizing<Vec<u8>>,
    key_id: String,
    temp_dir: PathBuf,
    random: RandomBytes,
}

impl Worker {
    fn encrypt_file(&self, source_path: &Path) -> Result<(String, EncryptionMetadata), DomainError> {
        if !source_path.is_file() {
            return Err(validation_failed("Encryption source file does not exist"));
        }
        std::fs::create_dir_all(&self.temp_dir).map_err(|error| io_failure(&error))?;
        let nonce = (self.random)(NONCE_BYTES);
        let key_id_bytes = self.key_id.as_bytes();
        let mut header = MAGIC.to_vec();
        header.push(key_id_bytes.len() as u8);
        header.extend_from_slice(key_id_bytes);
        header.extend_from_slice(&nonce);
        let (target, output_path) =
            create_temporary(&self.temp_dir, "bento-crypto-", ".bento").map_err(|error| io_failure(&error))?;
        let result = self.encrypt_into(source_path, target, &header, &nonce);
        match result {
            Ok(tag) => Ok((
                output_path.to_string_lossy().into_owned(),
                EncryptionMetadata {
                    mode: EncryptionMode::AesGcm,
                    key_id: Some(self.key_id.clone()),
                    nonce: Some(b64url_encode(&nonce)),
                    tag: Some(b64url_encode(&tag)),
                    key_epoch: None,
                    format_version: 1,
                    cipher_header_sha256: None,
                },
            )),
            Err(error) => {
                let _ = std::fs::remove_file(&output_path);
                Err(error)
            }
        }
    }

    fn encrypt_into(
        &self,
        source_path: &Path,
        target: File,
        header: &[u8],
        nonce: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let mut source = File::open(source_path).map_err(|error| io_failure(&error))?;
        let mut target = io::BufWriter::new(target);
        let mut stream = GcmStream::new(&self.key, nonce, header)?;
        target.write_all(header).map_err(|error| io_failure(&error))?;
        let mut buffer = vec![0u8; CHUNK_BYTES];
        loop {
            let read = read_some(&mut source, &mut buffer)?;
            if read == 0 {
                break;
            }
            let chunk = &mut buffer[..read];
            stream.encrypt_in_place(chunk);
            target.write_all(chunk).map_err(|error| io_failure(&error))?;
        }
        let tag = stream.finalize();
        target.write_all(&tag).map_err(|error| io_failure(&error))?;
        target.flush().map_err(|error| io_failure(&error))?;
        Ok(tag.to_vec())
    }

    fn decrypt_file(&self, source_path: &Path, metadata: &EncryptionMetadata) -> Result<String, DomainError> {
        if metadata.mode != EncryptionMode::AesGcm {
            return Err(validation_failed("AES-GCM adapter cannot decrypt this encryption mode"));
        }
        std::fs::create_dir_all(&self.temp_dir).map_err(|error| io_failure(&error))?;
        let (target, output_path) =
            create_temporary(&self.temp_dir, "bento-crypto-", ".plain").map_err(|error| io_failure(&error))?;
        match self.decrypt_into(source_path, metadata, target) {
            Ok(()) => Ok(output_path.to_string_lossy().into_owned()),
            Err(error) => {
                let _ = std::fs::remove_file(&output_path);
                Err(error)
            }
        }
    }

    fn decrypt_into(&self, source_path: &Path, metadata: &EncryptionMetadata, target: File) -> Result<(), DomainError> {
        let mut source = File::open(source_path).map_err(|error| io_failure(&error))?;
        let envelope = read_legacy_envelope(&mut source)?;
        if envelope.key_id != self.key_id || metadata.key_id.as_deref() != Some(self.key_id.as_str()) {
            return Err(validation_failed("Required Bento encryption key is not available"));
        }
        if metadata.nonce.as_deref() != Some(b64url_encode(&envelope.nonce).as_str())
            || metadata.tag.as_deref() != Some(b64url_encode(&envelope.tag).as_str())
        {
            return Err(validation_failed("Encrypted blob metadata does not match its envelope"));
        }
        let mut target = io::BufWriter::new(target);
        let mut write = |chunk: &[u8]| target.write_all(chunk).map_err(|error| io_failure(&error));
        match decrypt_legacy_body(&mut source, &envelope, &self.key, &mut write) {
            Ok(()) => {}
            Err(LegacyBodyError::InvalidTag) => return Err(validation_failed("Encrypted blob authentication failed")),
            Err(LegacyBodyError::Domain(error)) => return Err(error),
        }
        target.flush().map_err(|error| io_failure(&error))
    }
}

/// `BENTO_ENCRYPTION_KEY` decoding: lenient URL-safe base64 (Python `base64.urlsafe_b64decode`, padding optional).
pub fn decode_encryption_key(value: &str) -> Result<Vec<u8>, DomainError> {
    use base64::Engine as _;
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    // urlsafe_b64decode maps `-_` to `+/` and, like binascii in non-strict mode, ignores other non-alphabet bytes.
    let normalized: String = value
        .trim()
        .chars()
        .map(|char| match char {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .filter(|char| char.is_ascii_alphanumeric() || matches!(char, '+' | '/' | '='))
        .collect();
    let body = normalized.split('=').next().unwrap_or_default();
    if body.len() % 4 == 1 {
        return Err(validation_failed("Bento encryption key must be URL-safe base64"));
    }
    LENIENT
        .decode(body)
        .map_err(|_| validation_failed("Bento encryption key must be URL-safe base64"))
}

fn read_header<R: Read>(source: &mut R) -> Result<(Vec<u8>, String, Vec<u8>), DomainError> {
    let mut prefix = vec![0u8; MAGIC.len() + 1];
    let read = read_some_exact(source, &mut prefix)?;
    if read != prefix.len() || !prefix.starts_with(MAGIC) {
        return Err(validation_failed("Encrypted blob has an invalid Bento envelope"));
    }
    let key_id_length = prefix[MAGIC.len()] as usize;
    let mut key_id_bytes = vec![0u8; key_id_length];
    let key_id_read = read_some_exact(source, &mut key_id_bytes)?;
    let mut nonce = vec![0u8; NONCE_BYTES];
    let nonce_read = read_some_exact(source, &mut nonce)?;
    if key_id_read != key_id_length || nonce_read != NONCE_BYTES {
        return Err(validation_failed("Encrypted blob is truncated"));
    }
    let key_id =
        String::from_utf8(key_id_bytes.clone()).map_err(|_| validation_failed("Encrypted blob key id is invalid"))?;
    let mut header = prefix;
    header.extend_from_slice(&key_id_bytes);
    header.extend_from_slice(&nonce);
    Ok((header, key_id, nonce))
}

fn read_tag<R: Read + Seek>(source: &mut R) -> Result<Vec<u8>, DomainError> {
    let size = source.seek(SeekFrom::End(0)).map_err(|error| io_failure(&error))?;
    if size < TAG_BYTES as u64 {
        return Err(validation_failed("Encrypted blob is truncated"));
    }
    source
        .seek(SeekFrom::End(-(TAG_BYTES as i64)))
        .map_err(|error| io_failure(&error))?;
    let mut tag = vec![0u8; TAG_BYTES];
    if read_some_exact(source, &mut tag)? != TAG_BYTES {
        return Err(validation_failed("Encrypted blob is truncated"));
    }
    Ok(tag)
}

/// One `read` call (Python `source.read(n)` on a regular file returns everything available up to `n`).
fn read_some<R: Read>(source: &mut R, buffer: &mut [u8]) -> Result<usize, DomainError> {
    read_some_exact(source, buffer)
}

/// Fill `buffer` until EOF; returns how many bytes were read.
fn read_some_exact<R: Read>(source: &mut R, buffer: &mut [u8]) -> Result<usize, DomainError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match source.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(io_failure(&error)),
        }
    }
    Ok(filled)
}

/// Incremental AES-256-GCM with a 96-bit nonce (NIST SP 800-38D), byte-identical to one-shot AES-GCM.
///
/// Used where Python streamed `Cipher(AES(key), GCM(nonce)).encryptor()/decryptor()` over large files.
pub(crate) struct GcmStream {
    cipher: Aes256,
    h: u128,
    j0: [u8; 16],
    counter: u32,
    keystream: [u8; 16],
    keystream_used: usize,
    ghash: u128,
    pending: [u8; 16],
    pending_len: usize,
    aad_len: u64,
    text_len: u64,
}

impl GcmStream {
    pub(crate) fn new(key: &[u8], nonce: &[u8], aad: &[u8]) -> Result<Self, DomainError> {
        let cipher = Aes256::new_from_slice(key).map_err(|_| validation_failed("AES-256-GCM keys must be 32 bytes"))?;
        if nonce.len() != NONCE_BYTES {
            return Err(validation_failed("AES-GCM nonces must be 12 bytes"));
        }
        let mut zero = ::aes_gcm::aes::Block::default();
        cipher.encrypt_block(&mut zero);
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;
        let mut stream = Self {
            cipher,
            h: u128::from_be_bytes(zero.into()),
            j0,
            counter: 1,
            keystream: [0u8; 16],
            keystream_used: 16,
            ghash: 0,
            pending: [0u8; 16],
            pending_len: 0,
            aad_len: aad.len() as u64,
            text_len: 0,
        };
        stream.absorb(aad);
        stream.flush_padded();
        Ok(stream)
    }

    pub(crate) fn encrypt_in_place(&mut self, data: &mut [u8]) {
        self.apply_keystream(data);
        self.absorb(data);
        self.text_len += data.len() as u64;
    }

    pub(crate) fn decrypt_in_place(&mut self, data: &mut [u8]) {
        self.absorb(data);
        self.text_len += data.len() as u64;
        self.apply_keystream(data);
    }

    /// The 16-byte authentication tag over everything processed so far.
    pub(crate) fn finalize(mut self) -> [u8; 16] {
        self.flush_padded();
        let lengths = (u128::from(self.aad_len * 8) << 64) | u128::from(self.text_len * 8);
        let s = gf_mul(self.ghash ^ lengths, self.h);
        let mut tag = ::aes_gcm::aes::Block::from(self.j0);
        self.cipher.encrypt_block(&mut tag);
        let tag: [u8; 16] = tag.into();
        (u128::from_be_bytes(tag) ^ s).to_be_bytes()
    }

    fn apply_keystream(&mut self, data: &mut [u8]) {
        for byte in data.iter_mut() {
            if self.keystream_used == 16 {
                self.counter = self.counter.wrapping_add(1);
                let mut block = [0u8; 16];
                block[..12].copy_from_slice(&self.j0[..12]);
                block[12..].copy_from_slice(&self.counter.to_be_bytes());
                let mut block = ::aes_gcm::aes::Block::from(block);
                self.cipher.encrypt_block(&mut block);
                self.keystream = block.into();
                self.keystream_used = 0;
            }
            *byte ^= self.keystream[self.keystream_used];
            self.keystream_used += 1;
        }
    }

    fn absorb(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (16 - self.pending_len).min(data.len());
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&data[..take]);
            self.pending_len += take;
            data = &data[take..];
            if self.pending_len == 16 {
                self.ghash = gf_mul(self.ghash ^ u128::from_be_bytes(self.pending), self.h);
                self.pending_len = 0;
            }
        }
    }

    fn flush_padded(&mut self) {
        if self.pending_len > 0 {
            self.pending[self.pending_len..].fill(0);
            self.ghash = gf_mul(self.ghash ^ u128::from_be_bytes(self.pending), self.h);
            self.pending_len = 0;
        }
    }
}

/// Multiplication in GF(2^128) with the GCM bit order (SP 800-38D Algorithm 1), branch-free on the operands.
fn gf_mul(x: u128, y: u128) -> u128 {
    const R: u128 = 0xE1 << 120;
    let mut z = 0u128;
    let mut v = y;
    for bit in (0..128).rev() {
        z ^= v & 0u128.wrapping_sub((x >> bit) & 1);
        v = (v >> 1) ^ (R & 0u128.wrapping_sub(v & 1));
    }
    z
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::primitives::{aes_gcm_encrypt, b64url_decode};
    use crate::security::test_support::{load, pattern, sha256_hex, unhex};

    fn adapter(directory: &Path) -> LocalAesGcmEncryptionAdapter {
        LocalAesGcmEncryptionAdapter::new(&[b'k'; 32], "primary", directory.join("crypto")).unwrap()
    }

    #[test]
    fn gcm_stream_equals_one_shot_aes_gcm_for_any_chunking() {
        let key = [3u8; 32];
        let nonce = [9u8; 12];
        for size in [0usize, 1, 15, 16, 17, 31, 32, 33, 100, 1000] {
            for aad_size in [0usize, 1, 16, 21] {
                let plaintext = pattern(size);
                let aad = pattern(aad_size);
                let expected = aes_gcm_encrypt(&key, &nonce, &plaintext, &aad).unwrap();
                for chunk in [1usize, 7, 16, 64, 4096] {
                    let mut stream = GcmStream::new(&key, &nonce, &aad).unwrap();
                    let mut output = Vec::new();
                    for part in plaintext.chunks(chunk) {
                        let mut part = part.to_vec();
                        stream.encrypt_in_place(&mut part);
                        output.extend_from_slice(&part);
                    }
                    output.extend_from_slice(&stream.finalize());
                    assert_eq!(output, expected, "size {size} aad {aad_size} chunk {chunk}");

                    let mut stream = GcmStream::new(&key, &nonce, &aad).unwrap();
                    let mut decrypted = Vec::new();
                    for part in expected[..size].chunks(chunk) {
                        let mut part = part.to_vec();
                        stream.decrypt_in_place(&mut part);
                        decrypted.extend_from_slice(&part);
                    }
                    assert_eq!(decrypted, plaintext);
                    assert_eq!(stream.finalize().as_slice(), &expected[size..]);
                }
            }
        }
    }

    #[tokio::test]
    async fn legacy_envelopes_match_python_vectors() {
        let vectors = load("aes_gcm.json");
        let key = unhex(&vectors["key"]);
        let key_id = vectors["key_id"].as_str().unwrap();
        let directory = tempfile::tempdir().unwrap();
        for case in vectors["envelopes"].as_array().unwrap() {
            let size = case["plaintext_size"].as_u64().unwrap() as usize;
            let source = directory.path().join(format!("plain-{size}"));
            std::fs::write(&source, pattern(size)).unwrap();
            let nonce = unhex(&case["nonce"]);
            let adapter = LocalAesGcmEncryptionAdapter::new(&key, key_id, directory.path().join("legacy"))
                .unwrap()
                .with_random_bytes(std::sync::Arc::new(move |_| nonce.clone()));
            let (encrypted, metadata) = adapter.encrypt(source.to_str().unwrap()).await.unwrap();
            let ciphertext = std::fs::read(&encrypted).unwrap();
            assert_eq!(ciphertext.len() as u64, case["ciphertext_size"].as_u64().unwrap());
            assert_eq!(sha256_hex(&ciphertext), case["ciphertext_sha256"].as_str().unwrap());
            if let Some(expected) = case.get("ciphertext") {
                assert_eq!(hex::encode(&ciphertext), expected.as_str().unwrap());
            }
            let expected_metadata = &case["metadata"];
            assert_eq!(metadata.mode, EncryptionMode::AesGcm);
            assert_eq!(metadata.key_id.as_deref(), expected_metadata["key_id"].as_str());
            assert_eq!(metadata.nonce.as_deref(), expected_metadata["nonce"].as_str());
            assert_eq!(metadata.tag.as_deref(), expected_metadata["tag"].as_str());

            let plaintext = adapter.decrypt(&encrypted, &metadata).await.unwrap();
            assert_eq!(std::fs::read(&plaintext).unwrap(), pattern(size));

            let mut reader = std::io::Cursor::new(ciphertext.clone());
            let envelope = read_legacy_envelope(&mut reader).unwrap();
            assert_eq!(hex::encode(&envelope.header), case["header"].as_str().unwrap());
            assert_eq!(
                envelope.tag,
                b64url_decode(expected_metadata["tag"].as_str().unwrap()).unwrap()
            );
            assert_eq!(envelope.ciphertext_bytes as usize, size);
        }
    }

    #[test]
    fn decode_encryption_key_matches_python_vectors() {
        let vectors = load("aes_gcm.json");
        for case in vectors["decode_encryption_key"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            match (decode_encryption_key(text), case.get("ok")) {
                (Ok(decoded), Some(expected)) => assert_eq!(hex::encode(decoded), expected.as_str().unwrap()),
                (Err(error), None) => assert_eq!(error.code, case["error"].as_str().unwrap()),
                (result, expected) => panic!("{text:?}: got {result:?}, expected {expected:?}"),
            }
        }
    }

    #[tokio::test]
    async fn aes_gcm_streaming_round_trip_and_random_nonce() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("private.txt");
        let mut content = b"private-content-".repeat(100_000);
        content.extend_from_slice(b"end");
        std::fs::write(&source, &content).unwrap();
        let adapter = adapter(directory.path());

        let (first_path, first_metadata) = adapter.encrypt(source.to_str().unwrap()).await.unwrap();
        let (second_path, second_metadata) = adapter.encrypt(source.to_str().unwrap()).await.unwrap();
        let first_ciphertext = std::fs::read(&first_path).unwrap();
        assert!(
            !first_ciphertext
                .windows(content.len())
                .any(|window| window == content.as_slice())
        );
        assert_ne!(first_ciphertext, std::fs::read(&second_path).unwrap());
        assert_eq!(first_metadata.mode, EncryptionMode::AesGcm);
        assert_ne!(first_metadata.nonce, second_metadata.nonce);

        let plaintext_path = adapter.decrypt(&first_path, &first_metadata).await.unwrap();
        assert_eq!(std::fs::read(&plaintext_path).unwrap(), content);
    }

    #[tokio::test]
    async fn aes_gcm_rejects_tampered_ciphertext() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("private.txt");
        std::fs::write(&source, b"authenticated content").unwrap();
        let adapter = adapter(directory.path());
        let (encrypted, metadata) = adapter.encrypt(source.to_str().unwrap()).await.unwrap();
        let mut payload = std::fs::read(&encrypted).unwrap();
        let middle = payload.len() / 2;
        payload[middle] ^= 1;
        std::fs::write(&encrypted, &payload).unwrap();
        let error = adapter.decrypt(&encrypted, &metadata).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(error.message.contains("authentication failed"));
        let leftovers: Vec<_> = std::fs::read_dir(directory.path().join("crypto"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".plain"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "failed decryption must not leave plaintext behind"
        );
    }

    #[tokio::test]
    async fn aes_gcm_rejects_wrong_key_id_mode_and_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("private.txt");
        std::fs::write(&source, b"content").unwrap();
        let adapter = adapter(directory.path());
        let (encrypted, metadata) = adapter.encrypt(source.to_str().unwrap()).await.unwrap();
        let other = LocalAesGcmEncryptionAdapter::new(&[b'k'; 32], "other", directory.path().join("crypto")).unwrap();
        assert!(
            other
                .decrypt(&encrypted, &metadata)
                .await
                .unwrap_err()
                .message
                .contains("not available")
        );
        let mut wrong_mode = metadata.clone();
        wrong_mode.mode = EncryptionMode::AesGcmStream;
        assert!(adapter.decrypt(&encrypted, &wrong_mode).await.is_err());
        let mut wrong_tag = metadata.clone();
        wrong_tag.tag = Some(b64url_encode(&[0u8; 16]));
        assert!(
            adapter
                .decrypt(&encrypted, &wrong_tag)
                .await
                .unwrap_err()
                .message
                .contains("does not match")
        );
        assert!(
            adapter
                .encrypt(directory.path().join("missing").to_str().unwrap())
                .await
                .is_err()
        );
    }

    #[test]
    fn adapter_validates_key_and_key_id() {
        assert!(LocalAesGcmEncryptionAdapter::new(&[0u8; 31], "primary", "tmp").is_err());
        assert!(LocalAesGcmEncryptionAdapter::new(&[0u8; 32], "", "tmp").is_err());
        assert!(LocalAesGcmEncryptionAdapter::new(&[0u8; 32], &"x".repeat(256), "tmp").is_err());
        assert!(LocalAesGcmEncryptionAdapter::new(&[0u8; 32], &"x".repeat(255), "tmp").is_ok());
    }

    #[test]
    fn legacy_envelope_parsing_fails_closed() {
        for data in [b"".to_vec(), b"BENTOENC\x01".to_vec(), b"NOTBENTO\x01\x01x".to_vec()] {
            assert!(read_legacy_envelope(&mut std::io::Cursor::new(data)).is_err());
        }
        let mut truncated = MAGIC.to_vec();
        truncated.push(7);
        truncated.extend_from_slice(b"primary");
        truncated.extend_from_slice(&[0u8; 11]);
        assert!(read_legacy_envelope(&mut std::io::Cursor::new(truncated)).is_err());
    }
}
