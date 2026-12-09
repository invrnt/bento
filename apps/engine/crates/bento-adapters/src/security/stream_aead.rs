//! Blob format v2, segmented streaming AES-256-GCM
//! (architecture/telegram-first.md § Blob format v2).
//!
//! ```txt
//! header = "BNT2" | version u8 = 2 | epoch u32 BE | file_salt 16B | segment_size u32 BE | nonce_prefix 7B   (36 bytes)
//! file_key = HKDF-SHA256(ikm=blob_subkey(epoch), salt=file_salt, info="bento/v1/blob-file", length=32)
//! segment i = AES-256-GCM(file_key, nonce = nonce_prefix || u32 BE(i) || u8(last), aad = header) -> ciphertext || tag
//! ```
//!
//! A plaintext of `P` bytes has `max(1, ceil(P / segment_size))` segments: a plaintext that is an exact
//! multiple of the segment size ends with a full final segment (no trailing empty segment); only the
//! empty plaintext produces a single empty segment.
//!
//! The header carries a random `file_salt`, so its SHA-256 (`cipher_header_sha256` of the synced blob ref) names
//! one encryption of one file: reads that expect a digest reject any other ciphertext, even one sealed with the
//! same vault keys, before decrypting a segment.

use std::collections::BTreeMap;
use std::fs::File;
use std::future::Future;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ::aes_gcm::Aes256Gcm;
use ::aes_gcm::aead::{Aead, KeyInit, Payload};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::security::{BlobCipherParams, BlobCipherResult, KeyPurpose, VaultKeyring};

use crate::security::aes_gcm::{LEGACY_V1_MAGIC, LegacyBodyError, decrypt_legacy_body, read_legacy_envelope};
use crate::security::primitives::{
    KEY_BYTES, RandomBytes, TAG_BYTES, U32_MAX, b64url_encode, bytes_eq, create_temporary, hkdf_sha256,
    integrity_error, io_failure, os_random, read_up_to, run_blocking, validation_failed, vault_subkey,
};

pub const BLOB_V2_MAGIC: &[u8] = b"BNT2";
pub const BLOB_V2_VERSION: u8 = 2;
pub const HEADER_SIZE: usize = 36;
pub const DEFAULT_SEGMENT_SIZE: i64 = 1024 * 1024;
pub const MIN_SEGMENT_SIZE: i64 = 4096;
/// Upper bound enforced by this adapter so a forged header cannot force huge reads before authentication.
pub const MAX_SEGMENT_SIZE: i64 = 64 * 1024 * 1024;

const FILE_KEY_INFO: &[u8] = b"bento/v1/blob-file";
const SALT_BYTES: usize = 16;
const NONCE_PREFIX_BYTES: usize = 7;

#[derive(Debug, Clone)]
struct Header {
    raw: Vec<u8>,
    epoch: i64,
    file_salt: Vec<u8>,
    segment_size: i64,
    nonce_prefix: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Layout {
    segment_count: i64,
    last_segment_bytes: i64,
    plaintext_size: i64,
}

pub fn encode_blob_header(params: &BlobCipherParams) -> Result<Vec<u8>, DomainError> {
    if !(0..=U32_MAX).contains(&params.epoch) {
        return Err(validation_failed("Blob key epoch is out of range"));
    }
    if params.segment_size > MAX_SEGMENT_SIZE {
        return Err(validation_failed("Blob segment size is too large"));
    }
    if params.file_salt.len() != SALT_BYTES {
        return Err(validation_failed("Blob file salt must be 16 bytes"));
    }
    if params.nonce_prefix.len() != NONCE_PREFIX_BYTES {
        return Err(validation_failed("Blob nonce prefix must be 7 bytes"));
    }
    if params.segment_size < MIN_SEGMENT_SIZE {
        return Err(validation_failed("Blob segment size is too small"));
    }
    let mut header = Vec::with_capacity(HEADER_SIZE);
    header.extend_from_slice(BLOB_V2_MAGIC);
    header.push(BLOB_V2_VERSION);
    header.extend_from_slice(&(params.epoch as u32).to_be_bytes());
    header.extend_from_slice(&params.file_salt);
    header.extend_from_slice(&(params.segment_size as u32).to_be_bytes());
    header.extend_from_slice(&params.nonce_prefix);
    debug_assert_eq!(header.len(), HEADER_SIZE);
    Ok(header)
}

/// b64url SHA-256 of a raw v2 header.
pub fn blob_header_digest(header: &[u8]) -> String {
    b64url_encode(&Sha256::digest(header))
}

pub fn blob_file_key(keyring: &VaultKeyring, epoch: i64, file_salt: &[u8]) -> Result<Vec<u8>, DomainError> {
    let blob_key = Zeroizing::new(vault_subkey(keyring, KeyPurpose::Blob.as_str(), Some(epoch))?);
    Ok(hkdf_sha256(&blob_key, Some(file_salt), FILE_KEY_INFO, KEY_BYTES))
}

pub fn blob_segment_count(plaintext_size: i64, segment_size: i64) -> i64 {
    std::cmp::max(1, (plaintext_size + segment_size - 1).div_euclid(segment_size))
}

/// Keyword arguments of `StreamingBlobCipher(...)`.
#[derive(Clone)]
pub struct StreamingBlobCipherOptions {
    /// Maps a v1 key id to its 32-byte key (the former `BENTO_ENCRYPTION_KEY`).
    pub legacy_keys: BTreeMap<String, Vec<u8>>,
    pub segment_size: i64,
    /// `None` uses the OS CSPRNG; injectable only for known-answer tests.
    pub random_bytes: Option<RandomBytes>,
}

impl Default for StreamingBlobCipherOptions {
    fn default() -> Self {
        Self {
            legacy_keys: BTreeMap::new(),
            segment_size: DEFAULT_SEGMENT_SIZE,
            random_bytes: None,
        }
    }
}

/// `BlobCipherPort` for blob format v2; full-file decryption also accepts legacy v1 files.
#[derive(Clone)]
pub struct StreamingBlobCipher {
    legacy_keys: BTreeMap<String, Zeroizing<Vec<u8>>>,
    segment_size: i64,
    random: RandomBytes,
}

impl std::fmt::Debug for StreamingBlobCipher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<&String> = self.legacy_keys.keys().collect();
        write!(
            formatter,
            "StreamingBlobCipher(segment_size={}, legacy_key_ids={ids:?})",
            self.segment_size
        )
    }
}

impl Default for StreamingBlobCipher {
    fn default() -> Self {
        Self {
            legacy_keys: BTreeMap::new(),
            segment_size: DEFAULT_SEGMENT_SIZE,
            random: os_random(),
        }
    }
}

impl StreamingBlobCipher {
    pub fn new(options: StreamingBlobCipherOptions) -> Result<Self, DomainError> {
        if !(MIN_SEGMENT_SIZE..=MAX_SEGMENT_SIZE).contains(&options.segment_size) {
            return Err(validation_failed("Blob segment size is out of range"));
        }
        if options.legacy_keys.values().any(|key| key.len() != KEY_BYTES) {
            return Err(validation_failed("Legacy encryption keys must be 32 bytes"));
        }
        Ok(Self {
            legacy_keys: options
                .legacy_keys
                .into_iter()
                .map(|(id, key)| (id, Zeroizing::new(key)))
                .collect(),
            segment_size: options.segment_size,
            random: options.random_bytes.unwrap_or_else(os_random),
        })
    }

    pub fn new_params(&self, keyring: &VaultKeyring) -> BlobCipherParams {
        let file_salt = (self.random)(SALT_BYTES);
        let nonce_prefix = (self.random)(NONCE_PREFIX_BYTES);
        BlobCipherParams {
            epoch: keyring.current_epoch,
            file_salt,
            nonce_prefix,
            segment_size: self.segment_size,
        }
    }

    pub fn header_digest(&self, params: &BlobCipherParams) -> Result<String, DomainError> {
        Ok(blob_header_digest(&encode_blob_header(params)?))
    }

    /// `header_digest` of the v2 header that starts the ciphertext file `source`; `None` for legacy v1.
    pub async fn read_header_digest(&self, source: &Path) -> Result<Option<String>, DomainError> {
        let source = source.to_path_buf();
        run_blocking(move || read_header_digest_sync(&source)).await
    }

    pub fn ciphertext_size(&self, plaintext_size: i64, segment_size: i64) -> Result<i64, DomainError> {
        if plaintext_size < 0 {
            return Err(validation_failed("Plaintext size cannot be negative"));
        }
        if !(MIN_SEGMENT_SIZE..=MAX_SEGMENT_SIZE).contains(&segment_size) {
            return Err(validation_failed("Blob segment size is out of range"));
        }
        Ok(HEADER_SIZE as i64 + plaintext_size + TAG_BYTES as i64 * blob_segment_count(plaintext_size, segment_size))
    }

    /// Deterministic for identical inputs so resumed uploads produce identical ciphertext.
    pub async fn encrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        params: &BlobCipherParams,
    ) -> Result<BlobCipherResult, DomainError> {
        let (source, destination) = (source.to_path_buf(), destination.to_path_buf());
        let (keyring, params) = (keyring.clone(), params.clone());
        run_blocking(move || encrypt_file_sync(&source, &destination, &keyring, &params)).await
    }

    /// Decrypt a full v2 (or legacy v1) file; returns the plaintext sha256 (hex).
    ///
    /// With `expected_header_sha256`, a v2 header with another digest raises `IntegrityError` before decrypting.
    pub async fn decrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<String, DomainError> {
        let this = self.clone();
        let (source, destination) = (source.to_path_buf(), destination.to_path_buf());
        let keyring = keyring.clone();
        let expected = expected_header_sha256.map(str::to_owned);
        run_blocking(move || this.decrypt_file_sync(&source, &destination, &keyring, expected.as_deref())).await
    }

    /// Decrypt plaintext bytes `[start, start+length)` fetching only the needed segments through
    /// `read(offset, length)` (header digest checked as in [`Self::decrypt_file`]).
    pub async fn decrypt_range<F, Fut>(
        &self,
        read: F,
        ciphertext_size: i64,
        start: i64,
        length: i64,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<Vec<u8>, DomainError>
    where
        F: Fn(i64, i64) -> Fut,
        Fut: Future<Output = Result<Vec<u8>, DomainError>>,
    {
        if start < 0 || length < 0 {
            return Err(validation_failed("Invalid blob range"));
        }
        let raw = read(0, HEADER_SIZE as i64).await?;
        if raw.starts_with(LEGACY_V1_MAGIC) {
            return Err(validation_failed("Range decryption requires blob format v2"));
        }
        let header = parse_header(&raw)?;
        check_header_digest(&header, expected_header_sha256)?;
        let layout = layout(ciphertext_size, header.segment_size)?;
        if start + length > layout.plaintext_size {
            return Err(validation_failed("Blob range is outside the plaintext"));
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let aead = decrypt_aead(keyring, &header)?;
        let size = header.segment_size;
        let stride = size + TAG_BYTES as i64;
        let end = start + length;
        let mut output = Vec::with_capacity(length as usize);
        for index in start / size..=(end - 1) / size {
            let last = index == layout.segment_count - 1;
            let expected = if last { layout.last_segment_bytes } else { stride };
            let ciphertext = read(HEADER_SIZE as i64 + index * stride, expected).await?;
            if ciphertext.len() as i64 != expected {
                return Err(integrity_error("blob"));
            }
            let plaintext = open_segment(&aead, &header, index, last, &ciphertext)?;
            let segment_start = index * size;
            let from = std::cmp::max(start - segment_start, 0) as usize;
            let to = std::cmp::min(end - segment_start, plaintext.len() as i64).max(0) as usize;
            if from < to {
                output.extend_from_slice(&plaintext[from..to]);
            }
        }
        if output.len() as i64 != length {
            return Err(integrity_error("blob"));
        }
        Ok(output)
    }

    fn decrypt_file_sync(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<String, DomainError> {
        let mut reader = File::open(source).map_err(|error| io_failure(&error))?;
        let magic = read_up_to(&mut reader, LEGACY_V1_MAGIC.len()).map_err(|error| io_failure(&error))?;
        reader.seek(SeekFrom::Start(0)).map_err(|error| io_failure(&error))?;
        if magic.starts_with(BLOB_V2_MAGIC) {
            return decrypt_v2(reader, destination, keyring, expected_header_sha256);
        }
        if magic == LEGACY_V1_MAGIC && expected_header_sha256.is_none() {
            return self.decrypt_v1(reader, destination);
        }
        Err(integrity_error("blob"))
    }

    fn decrypt_v1(&self, mut reader: File, destination: &Path) -> Result<String, DomainError> {
        let envelope = read_legacy_envelope(&mut reader).map_err(|error| {
            if error.code == "validation_failed" {
                integrity_error("blob")
            } else {
                error
            }
        })?;
        let Some(key) = self.legacy_keys.get(&envelope.key_id) else {
            return Err(validation_failed("Required Bento encryption key is not available"));
        };
        let mut digest = Sha256::new();
        atomic_output(destination, |writer| {
            let mut write = |chunk: &[u8]| -> Result<(), DomainError> {
                digest.update(chunk);
                writer.write_all(chunk).map_err(|error| io_failure(&error))
            };
            match decrypt_legacy_body(&mut reader, &envelope, key, &mut write) {
                Ok(()) => Ok(()),
                Err(LegacyBodyError::InvalidTag) => Err(integrity_error("blob")),
                Err(LegacyBodyError::Domain(error)) if error.code == "validation_failed" => {
                    Err(integrity_error("blob"))
                }
                Err(LegacyBodyError::Domain(error)) => Err(error),
            }
        })?;
        Ok(hex::encode(digest.finalize()))
    }
}

fn read_header_digest_sync(source: &Path) -> Result<Option<String>, DomainError> {
    let mut reader = File::open(source).map_err(|error| io_failure(&error))?;
    let raw = read_up_to(&mut reader, HEADER_SIZE).map_err(|error| io_failure(&error))?;
    if !raw.starts_with(BLOB_V2_MAGIC) {
        return Ok(None);
    }
    Ok(Some(blob_header_digest(&parse_header(&raw)?.raw)))
}

fn encrypt_file_sync(
    source: &Path,
    destination: &Path,
    keyring: &VaultKeyring,
    params: &BlobCipherParams,
) -> Result<BlobCipherResult, DomainError> {
    let header = encode_blob_header(params)?;
    let key = Zeroizing::new(blob_file_key(keyring, params.epoch, &params.file_salt)?);
    let aead = Aes256Gcm::new_from_slice(&key).map_err(|_| validation_failed("Invalid blob file key"))?;
    let size = params.segment_size as usize;
    let mut reader = File::open(source).map_err(|error| io_failure(&error))?;
    let mut digest = Sha256::new();
    let mut plaintext_size: i64 = 0;
    let mut written: i64 = 0;
    atomic_output(destination, |writer| {
        writer.write_all(&header).map_err(|error| io_failure(&error))?;
        written += header.len() as i64;
        let mut index: i64 = 0;
        let mut chunk = read_up_to(&mut reader, size).map_err(|error| io_failure(&error))?;
        loop {
            let following = if chunk.len() == size {
                read_up_to(&mut reader, size).map_err(|error| io_failure(&error))?
            } else {
                Vec::new()
            };
            let last = following.is_empty();
            if index > U32_MAX {
                return Err(validation_failed("Blob is too large for format v2"));
            }
            digest.update(&chunk);
            plaintext_size += chunk.len() as i64;
            let nonce = segment_nonce(&params.nonce_prefix, index, last);
            let sealed = aead
                .encrypt(
                    (&nonce).into(),
                    Payload {
                        msg: &chunk,
                        aad: &header,
                    },
                )
                .map_err(|_| validation_failed("Blob segment is too large"))?;
            writer.write_all(&sealed).map_err(|error| io_failure(&error))?;
            written += sealed.len() as i64;
            if last {
                break;
            }
            chunk = following;
            index += 1;
        }
        Ok(())
    })?;
    Ok(BlobCipherResult {
        params: params.clone(),
        plaintext_size,
        ciphertext_size: written,
        plaintext_sha256: hex::encode(digest.finalize()),
    })
}

fn decrypt_v2(
    mut reader: File,
    destination: &Path,
    keyring: &VaultKeyring,
    expected_header_sha256: Option<&str>,
) -> Result<String, DomainError> {
    let ciphertext_size = reader.metadata().map_err(|error| io_failure(&error))?.len() as i64;
    let header = parse_header(&read_up_to(&mut reader, HEADER_SIZE).map_err(|error| io_failure(&error))?)?;
    check_header_digest(&header, expected_header_sha256)?;
    let layout = layout(ciphertext_size, header.segment_size)?;
    let aead = decrypt_aead(keyring, &header)?;
    let stride = header.segment_size + TAG_BYTES as i64;
    let mut digest = Sha256::new();
    atomic_output(destination, |writer| {
        for index in 0..layout.segment_count {
            let last = index == layout.segment_count - 1;
            let expected = if last { layout.last_segment_bytes } else { stride };
            let ciphertext = read_up_to(&mut reader, expected as usize).map_err(|error| io_failure(&error))?;
            if ciphertext.len() as i64 != expected {
                return Err(integrity_error("blob"));
            }
            let plaintext = open_segment(&aead, &header, index, last, &ciphertext)?;
            digest.update(&plaintext);
            writer.write_all(&plaintext).map_err(|error| io_failure(&error))?;
        }
        if !read_up_to(&mut reader, 1)
            .map_err(|error| io_failure(&error))?
            .is_empty()
        {
            return Err(integrity_error("blob"));
        }
        Ok(())
    })?;
    Ok(hex::encode(digest.finalize()))
}

fn parse_header(raw: &[u8]) -> Result<Header, DomainError> {
    if raw.len() != HEADER_SIZE {
        return Err(integrity_error("blob"));
    }
    if &raw[..4] != BLOB_V2_MAGIC || raw[4] != BLOB_V2_VERSION {
        return Err(integrity_error("blob"));
    }
    let epoch = i64::from(u32::from_be_bytes(raw[5..9].try_into().expect("4 bytes")));
    let file_salt = raw[9..25].to_vec();
    let segment_size = i64::from(u32::from_be_bytes(raw[25..29].try_into().expect("4 bytes")));
    let nonce_prefix = raw[29..36].to_vec();
    if !(MIN_SEGMENT_SIZE..=MAX_SEGMENT_SIZE).contains(&segment_size) {
        return Err(integrity_error("blob"));
    }
    Ok(Header {
        raw: raw.to_vec(),
        epoch,
        file_salt,
        segment_size,
        nonce_prefix,
    })
}

fn check_header_digest(header: &Header, expected: Option<&str>) -> Result<(), DomainError> {
    if let Some(expected) = expected {
        if !bytes_eq(blob_header_digest(&header.raw).as_bytes(), expected.as_bytes()) {
            return Err(integrity_error("blob_header"));
        }
    }
    Ok(())
}

fn layout(ciphertext_size: i64, segment_size: i64) -> Result<Layout, DomainError> {
    let body = ciphertext_size - HEADER_SIZE as i64;
    let tag = TAG_BYTES as i64;
    if body < tag {
        return Err(integrity_error("blob"));
    }
    let stride = segment_size + tag;
    let count = (body + stride - 1) / stride;
    let last = body - (count - 1) * stride;
    if last < tag || (count > 1 && last == tag) || count - 1 > U32_MAX {
        return Err(integrity_error("blob"));
    }
    Ok(Layout {
        segment_count: count,
        last_segment_bytes: last,
        plaintext_size: body - count * tag,
    })
}

fn decrypt_aead(keyring: &VaultKeyring, header: &Header) -> Result<Aes256Gcm, DomainError> {
    // The header is only authenticated by the segment tags, so an unknown epoch fails closed.
    if !keyring.keys.contains_key(&header.epoch) {
        return Err(integrity_error("blob_epoch"));
    }
    let key = Zeroizing::new(blob_file_key(keyring, header.epoch, &header.file_salt)?);
    Aes256Gcm::new_from_slice(&key).map_err(|_| integrity_error("blob"))
}

fn segment_nonce(prefix: &[u8], index: i64, last: bool) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[..NONCE_PREFIX_BYTES].copy_from_slice(prefix);
    nonce[7..11].copy_from_slice(&(index as u32).to_be_bytes());
    nonce[11] = u8::from(last);
    nonce
}

fn open_segment(
    aead: &Aes256Gcm,
    header: &Header,
    index: i64,
    last: bool,
    ciphertext: &[u8],
) -> Result<Vec<u8>, DomainError> {
    let nonce = segment_nonce(&header.nonce_prefix, index, last);
    aead.decrypt(
        (&nonce).into(),
        Payload {
            msg: ciphertext,
            aad: &header.raw,
        },
    )
    .map_err(|_| integrity_error("blob"))
}

/// Write to a private temporary sibling and move it into place only on success.
fn atomic_output<F>(destination: &Path, body: F) -> Result<(), DomainError>
where
    F: FnOnce(&mut BufWriter<File>) -> Result<(), DomainError>,
{
    let parent = match destination.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent).map_err(|error| io_failure(&error))?;
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (file, temporary) =
        create_temporary(&parent, &format!(".{name}."), ".partial").map_err(|error| io_failure(&error))?;
    let mut writer = BufWriter::new(file);
    let result = body(&mut writer).and_then(|()| {
        writer.flush().map_err(|error| io_failure(&error))?;
        drop(writer);
        std::fs::rename(&temporary, destination).map_err(|error| io_failure(&error))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[async_trait::async_trait]
impl bento_ports::security::BlobCipherPort for StreamingBlobCipher {
    fn new_params(&self, keyring: &VaultKeyring) -> Result<BlobCipherParams, DomainError> {
        Ok(StreamingBlobCipher::new_params(self, keyring))
    }

    /// The port is infallible here; invalid inputs (a caller bug) fall back to the bare formula.
    fn ciphertext_size(&self, plaintext_size: i64, segment_size: i64) -> i64 {
        StreamingBlobCipher::ciphertext_size(self, plaintext_size, segment_size).unwrap_or_else(|_| {
            let segment_size = segment_size.max(1);
            HEADER_SIZE as i64
                + plaintext_size.max(0)
                + TAG_BYTES as i64 * blob_segment_count(plaintext_size.max(0), segment_size)
        })
    }

    async fn encrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        params: &BlobCipherParams,
    ) -> Result<BlobCipherResult, DomainError> {
        StreamingBlobCipher::encrypt_file(self, source, destination, keyring, params).await
    }

    /// The port is infallible here; params that cannot be encoded (never produced by `new_params`) give `""`,
    /// which matches no header.
    fn header_digest(&self, params: &BlobCipherParams) -> String {
        StreamingBlobCipher::header_digest(self, params).unwrap_or_default()
    }

    async fn read_header_digest(&self, source: &Path) -> Result<Option<String>, DomainError> {
        StreamingBlobCipher::read_header_digest(self, source).await
    }

    async fn decrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<String, DomainError> {
        StreamingBlobCipher::decrypt_file(self, source, destination, keyring, expected_header_sha256).await
    }

    async fn decrypt_range(
        &self,
        read: bento_ports::security::ReadCiphertext,
        ciphertext_size: i64,
        start: i64,
        length: i64,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<Vec<u8>, DomainError> {
        let reader = move |offset: i64, size: i64| read(offset, size);
        StreamingBlobCipher::decrypt_range(
            self,
            reader,
            ciphertext_size,
            start,
            length,
            keyring,
            expected_header_sha256,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::aes_gcm::LocalAesGcmEncryptionAdapter;
    use crate::security::primitives::new_keyring;
    use crate::security::test_support::{deterministic_random, flip_bit, load, pattern, sha256_hex, unhex};
    use serde_json::Value;

    const SEGMENT: i64 = 4096;

    fn keyring() -> VaultKeyring {
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![0x11; 32]);
        keys.insert(2, vec![0x22; 32]);
        new_keyring("vlt_test".to_owned(), 1, keys).unwrap()
    }

    fn params(segment_size: i64, epoch: i64) -> BlobCipherParams {
        BlobCipherParams {
            epoch,
            file_salt: (0u8..16).collect(),
            nonce_prefix: vec![0xa0; 7],
            segment_size,
        }
    }

    fn cipher() -> StreamingBlobCipher {
        StreamingBlobCipher::default()
    }

    fn keyring_from_json(value: &Value) -> VaultKeyring {
        let keys = value["keys"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(epoch, key)| (epoch.parse::<i64>().unwrap(), unhex(key)))
            .collect();
        new_keyring(
            value["vault_id"].as_str().unwrap().to_owned(),
            value["current_epoch"].as_i64().unwrap(),
            keys,
        )
        .unwrap()
    }

    async fn encrypt_bytes(directory: &Path, plaintext: &[u8], params: &BlobCipherParams, name: &str) -> Vec<u8> {
        let source = directory.join(format!("{name}.plain"));
        std::fs::write(&source, plaintext).unwrap();
        let destination = directory.join(format!("{name}.bnt2"));
        let result = cipher()
            .encrypt_file(&source, &destination, &keyring(), params)
            .await
            .unwrap();
        let ciphertext = std::fs::read(&destination).unwrap();
        assert_eq!(result.ciphertext_size as usize, ciphertext.len());
        ciphertext
    }

    async fn range(ciphertext: &[u8], start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let data = ciphertext.to_vec();
        let read = |offset: i64, size: i64| {
            let data = data.clone();
            async move {
                let from = (offset as usize).min(data.len());
                let to = ((offset + size) as usize).min(data.len());
                Ok(data[from..to].to_vec())
            }
        };
        cipher()
            .decrypt_range(read, ciphertext.len() as i64, start, length, &keyring(), None)
            .await
    }

    fn partials(directory: &Path) -> usize {
        std::fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".partial"))
            .count()
    }

    #[tokio::test]
    async fn blobs_match_reference_vectors() {
        let vectors = load("stream_aead.json");
        let keyring = keyring_from_json(&vectors["keyring"]);
        let p = &vectors["params"];
        let params = BlobCipherParams {
            epoch: p["epoch"].as_i64().unwrap(),
            file_salt: unhex(&p["file_salt"]),
            nonce_prefix: unhex(&p["nonce_prefix"]),
            segment_size: p["segment_size"].as_i64().unwrap(),
        };
        let header = encode_blob_header(&params).unwrap();
        assert_eq!(hex::encode(&header), vectors["header"].as_str().unwrap());
        assert_eq!(blob_header_digest(&header), vectors["header_digest"].as_str().unwrap());
        for (epoch, key) in vectors["file_keys"].as_object().unwrap() {
            let derived = blob_file_key(&keyring, epoch.parse().unwrap(), &params.file_salt).unwrap();
            assert_eq!(hex::encode(derived), key.as_str().unwrap());
        }

        let cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            segment_size: 4096,
            ..Default::default()
        })
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        for case in vectors["blobs"].as_array().unwrap() {
            let size = case["plaintext_size"].as_u64().unwrap() as usize;
            let source = directory.path().join(format!("plain-{size}"));
            let destination = directory.path().join(format!("blob-{size}"));
            std::fs::write(&source, pattern(size)).unwrap();
            let result = cipher
                .encrypt_file(&source, &destination, &keyring, &params)
                .await
                .unwrap();
            let ciphertext = std::fs::read(&destination).unwrap();
            assert_eq!(result.plaintext_size, case["plaintext_size"].as_i64().unwrap());
            assert_eq!(result.ciphertext_size, case["ciphertext_size"].as_i64().unwrap());
            assert_eq!(result.plaintext_sha256, case["plaintext_sha256"].as_str().unwrap());
            assert_eq!(sha256_hex(&ciphertext), case["ciphertext_sha256"].as_str().unwrap());
            if let Some(expected) = case.get("ciphertext") {
                assert_eq!(hex::encode(&ciphertext), expected.as_str().unwrap());
            }
            let out = directory.path().join(format!("out-{size}"));
            let digest = cipher
                .decrypt_file(&destination, &out, &keyring, Some(blob_header_digest(&header).as_str()))
                .await;
            assert_eq!(digest.unwrap(), case["plaintext_sha256"].as_str().unwrap());
        }

        let big = std::fs::read(directory.path().join("blob-9000")).unwrap();
        for case in vectors["ranges"].as_array().unwrap() {
            let data = big.clone();
            let read = |offset: i64, size: i64| {
                let data = data.clone();
                async move { Ok(data[offset as usize..(offset + size) as usize].to_vec()) }
            };
            let output = cipher
                .decrypt_range(
                    read,
                    big.len() as i64,
                    case["start"].as_i64().unwrap(),
                    case["length"].as_i64().unwrap(),
                    &keyring,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(sha256_hex(&output), case["sha256"].as_str().unwrap());
        }

        let new_params = &vectors["new_params"];
        let seeded = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            random_bytes: Some(deterministic_random(new_params["seed"].as_str().unwrap().as_bytes())),
            ..Default::default()
        })
        .unwrap();
        let generated = seeded.new_params(&keyring);
        assert_eq!(generated.epoch, new_params["epoch"].as_i64().unwrap());
        assert_eq!(
            hex::encode(&generated.file_salt),
            new_params["file_salt"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(&generated.nonce_prefix),
            new_params["nonce_prefix"].as_str().unwrap()
        );
        assert_eq!(generated.segment_size, new_params["segment_size"].as_i64().unwrap());

        for case in vectors["ciphertext_sizes"].as_array().unwrap() {
            let size = cipher
                .ciphertext_size(
                    case["plaintext_size"].as_i64().unwrap(),
                    case["segment_size"].as_i64().unwrap(),
                )
                .unwrap();
            assert_eq!(size, case["ciphertext_size"].as_i64().unwrap());
        }

        let legacy = &vectors["legacy_v1"];
        let mut legacy_keys = BTreeMap::new();
        legacy_keys.insert(legacy["key_id"].as_str().unwrap().to_owned(), unhex(&legacy["key"]));
        let legacy_cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            legacy_keys,
            ..Default::default()
        })
        .unwrap();
        let legacy_path = directory.path().join("legacy.bento");
        std::fs::write(&legacy_path, unhex(&legacy["ciphertext"])).unwrap();
        let out = directory.path().join("legacy.out");
        let digest = legacy_cipher
            .decrypt_file(&legacy_path, &out, &keyring, None)
            .await
            .unwrap();
        assert_eq!(digest, legacy["plaintext_sha256"].as_str().unwrap());
        assert_eq!(
            std::fs::read(&out).unwrap(),
            pattern(legacy["plaintext_size"].as_u64().unwrap() as usize)
        );
    }

    #[tokio::test]
    async fn round_trip_for_many_sizes() {
        let cases = [
            (0, SEGMENT),
            (1, SEGMENT),
            (SEGMENT - 1, SEGMENT),
            (SEGMENT, SEGMENT),
            (SEGMENT + 1, SEGMENT),
            (3 * SEGMENT, SEGMENT),
            (5 * SEGMENT + 123, SEGMENT),
            (0, 1024 * 1024),
            (1024 * 1024, 1024 * 1024),
            (3 * 1024 * 1024 + 4321, 1024 * 1024),
        ];
        for (size, segment_size) in cases {
            let directory = tempfile::tempdir().unwrap();
            let plaintext = (os_random())(size as usize);
            let source = directory.path().join("plain");
            std::fs::write(&source, &plaintext).unwrap();
            let cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
                segment_size,
                ..Default::default()
            })
            .unwrap();
            let keyring = keyring();
            let params = cipher.new_params(&keyring);
            let enc = directory.path().join("enc");
            let out = directory.path().join("out");
            let result = cipher.encrypt_file(&source, &enc, &keyring, &params).await.unwrap();
            let ciphertext = std::fs::read(&enc).unwrap();
            let digest = cipher.decrypt_file(&enc, &out, &keyring, None).await.unwrap();
            assert_eq!(std::fs::read(&out).unwrap(), plaintext);
            assert_eq!(digest, sha256_hex(&plaintext));
            assert_eq!(digest, result.plaintext_sha256);
            assert_eq!(result.plaintext_size, size);
            assert_eq!(result.params, params);
            assert_eq!(ciphertext.len() as i64, result.ciphertext_size);
            assert_eq!(
                result.ciphertext_size,
                cipher.ciphertext_size(size, segment_size).unwrap()
            );
            let segments = std::cmp::max(1, (size + segment_size - 1) / segment_size);
            assert_eq!(ciphertext.len() as i64, HEADER_SIZE as i64 + size + 16 * segments);
            assert_eq!(partials(directory.path()), 0);
        }
    }

    #[tokio::test]
    async fn header_layout_matches_spec() {
        let directory = tempfile::tempdir().unwrap();
        let params = BlobCipherParams {
            epoch: 2,
            file_salt: vec![b'S'; 16],
            nonce_prefix: vec![b'N'; 7],
            segment_size: 8192,
        };
        let ciphertext = encrypt_bytes(directory.path(), b"hello", &params, "blob").await;
        assert_eq!(&ciphertext[..4], b"BNT2");
        assert_eq!(ciphertext[4], 2);
        assert_eq!(&ciphertext[5..9], &2u32.to_be_bytes());
        assert_eq!(&ciphertext[9..25], &[b'S'; 16]);
        assert_eq!(&ciphertext[25..29], &8192u32.to_be_bytes());
        assert_eq!(&ciphertext[29..36], &[b'N'; 7]);
        assert_eq!(ciphertext.len(), 36 + 5 + 16);
    }

    #[tokio::test]
    async fn encryption_is_deterministic_for_identical_params() {
        let directory = tempfile::tempdir().unwrap();
        let plaintext = (os_random())((3 * SEGMENT + 77) as usize);
        let first = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "a").await;
        let second = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "b").await;
        let mut other_salt = params(SEGMENT, 1);
        other_salt.file_salt = vec![1; 16];
        let third = encrypt_bytes(directory.path(), &plaintext, &other_salt, "c").await;
        assert_eq!(first, second);
        assert_ne!(third, first);
    }

    #[test]
    fn new_params_are_random_and_use_current_epoch() {
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![0x11; 32]);
        keys.insert(3, vec![0x33; 32]);
        let keyring = new_keyring("vlt_test".to_owned(), 3, keys).unwrap();
        let cipher = cipher();
        let (first, second) = (cipher.new_params(&keyring), cipher.new_params(&keyring));
        assert_eq!(first.epoch, 3);
        assert_eq!(second.epoch, 3);
        assert_ne!(first.file_salt, second.file_salt);
        assert_ne!(first.nonce_prefix, second.nonce_prefix);
        assert_eq!(first.segment_size, 1024 * 1024);
    }

    #[tokio::test]
    async fn every_single_bit_flip_fails() {
        let directory = tempfile::tempdir().unwrap();
        let plaintext = (os_random())((SEGMENT + 10) as usize);
        let ciphertext = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "blob").await;
        for bit in 0..ciphertext.len() * 8 {
            let mutated = flip_bit(&ciphertext, bit);
            let error = range(&mutated, 0, plaintext.len() as i64).await.unwrap_err();
            assert_eq!(error.code, "integrity_failed", "bit {bit}");
        }
    }

    #[tokio::test]
    async fn bit_flips_fail_full_file_decryption_and_leave_no_output() {
        let directory = tempfile::tempdir().unwrap();
        let ciphertext = encrypt_bytes(
            directory.path(),
            &(os_random())((SEGMENT + 3) as usize),
            &params(SEGMENT, 1),
            "blob",
        )
        .await;
        let tampered = directory.path().join("tampered.bnt2");
        let output = directory.path().join("out");
        for position in 0..ciphertext.len() {
            std::fs::write(&tampered, flip_bit(&ciphertext, position * 8 + position % 8)).unwrap();
            let error = cipher()
                .decrypt_file(&tampered, &output, &keyring(), None)
                .await
                .unwrap_err();
            assert_eq!(error.code, "integrity_failed");
            assert!(!output.exists());
        }
        assert_eq!(partials(directory.path()), 0);
    }

    #[tokio::test]
    async fn truncation_extension_and_segment_swaps_fail() {
        let directory = tempfile::tempdir().unwrap();
        let plaintext = (os_random())((3 * SEGMENT) as usize);
        let ciphertext = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "blob").await;
        let stride = (SEGMENT + 16) as usize;
        let segments: Vec<&[u8]> = (0..3)
            .map(|index| &ciphertext[36 + index * stride..36 + (index + 1) * stride])
            .collect();
        let header = &ciphertext[..36];
        let mut foreign = params(SEGMENT, 1);
        foreign.file_salt = vec![9; 16];
        let other = encrypt_bytes(directory.path(), &plaintext, &foreign, "other").await;

        let mut candidates: Vec<(String, Vec<u8>)> = vec![
            (
                "truncate_last_segment".into(),
                ciphertext[..ciphertext.len() - stride].to_vec(),
            ),
            ("truncate_one_byte".into(), ciphertext[..ciphertext.len() - 1].to_vec()),
            ("truncate_tag".into(), ciphertext[..ciphertext.len() - 16].to_vec()),
            ("header_only".into(), header.to_vec()),
            ("partial_header".into(), ciphertext[..20].to_vec()),
            ("empty".into(), Vec::new()),
            ("extend_one_byte".into(), [ciphertext.as_slice(), &[0]].concat()),
            ("extend_tag_sized".into(), [ciphertext.as_slice(), &[0; 16]].concat()),
            (
                "extend_duplicate_segment".into(),
                [ciphertext.as_slice(), segments[2]].concat(),
            ),
            (
                "swap_first_two".into(),
                [header, segments[1], segments[0], segments[2]].concat(),
            ),
            (
                "swap_last_two".into(),
                [header, segments[0], segments[2], segments[1]].concat(),
            ),
            (
                "duplicate_first".into(),
                [header, segments[0], segments[0], segments[2]].concat(),
            ),
            (
                "foreign_header".into(),
                [&other[..36], segments[0], segments[1], segments[2]].concat(),
            ),
            (
                "foreign_segment".into(),
                [header, &other[36..36 + stride], segments[1], segments[2]].concat(),
            ),
        ];
        for length in (0..40).chain((40..ciphertext.len()).step_by(97)) {
            candidates.push((format!("truncate_{length}"), ciphertext[..length].to_vec()));
        }
        let path = directory.path().join("candidate");
        let out = directory.path().join("out");
        for (name, candidate) in candidates {
            std::fs::write(&path, &candidate).unwrap();
            let error = cipher().decrypt_file(&path, &out, &keyring(), None).await.unwrap_err();
            assert_eq!(error.code, "integrity_failed", "{name}");
            assert!(!out.exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn empty_blob_truncated_to_header_or_extended_fails() {
        let directory = tempfile::tempdir().unwrap();
        let ciphertext = encrypt_bytes(directory.path(), b"", &params(SEGMENT, 1), "blob").await;
        assert_eq!(ciphertext.len(), 52);
        let path = directory.path().join("c");
        for candidate in [
            ciphertext[..36].to_vec(),
            ciphertext[..ciphertext.len() - 1].to_vec(),
            [ciphertext.as_slice(), &ciphertext[36..]].concat(),
        ] {
            std::fs::write(&path, candidate).unwrap();
            let error = cipher()
                .decrypt_file(&path, &directory.path().join("out"), &keyring(), None)
                .await;
            assert_eq!(error.unwrap_err().code, "integrity_failed");
        }
    }

    #[tokio::test]
    async fn unknown_epoch_and_wrong_vault_fail_closed() {
        let directory = tempfile::tempdir().unwrap();
        let ciphertext = encrypt_bytes(directory.path(), b"secret", &params(SEGMENT, 2), "blob").await;
        let path = directory.path().join("c");
        std::fs::write(&path, ciphertext).unwrap();
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![0x11; 32]);
        let only_epoch_one = new_keyring("vlt_test".to_owned(), 1, keys).unwrap();
        let mut both = BTreeMap::new();
        both.insert(1, vec![0x11; 32]);
        both.insert(2, vec![0x22; 32]);
        let other_vault = new_keyring("vlt_other".to_owned(), 1, both).unwrap();
        let out = directory.path().join("out");
        let unknown = cipher()
            .decrypt_file(&path, &out, &only_epoch_one, None)
            .await
            .unwrap_err();
        assert_eq!(unknown.details["what"], Value::from("blob_epoch"));
        assert_eq!(
            cipher()
                .decrypt_file(&path, &out, &other_vault, None)
                .await
                .unwrap_err()
                .code,
            "integrity_failed"
        );
    }

    #[tokio::test]
    async fn range_decryption_equals_plaintext_slice() {
        let directory = tempfile::tempdir().unwrap();
        let plaintext = (os_random())((5 * SEGMENT + 123) as usize);
        let ciphertext = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "blob").await;
        for (start, length) in [
            (0, 0),
            (0, 1),
            (SEGMENT - 5, 10),
            (SEGMENT - 1, 2),
            (SEGMENT, SEGMENT),
            (SEGMENT - 1, SEGMENT + 2),
            (2 * SEGMENT + 7, 3 * SEGMENT),
            (5 * SEGMENT, 123),
            (5 * SEGMENT + 122, 1),
            (0, 5 * SEGMENT + 123),
        ] {
            let output = range(&ciphertext, start, length).await.unwrap();
            assert_eq!(output, plaintext[start as usize..(start + length) as usize]);
        }
    }

    #[tokio::test]
    async fn range_decryption_reads_only_needed_segments() {
        let directory = tempfile::tempdir().unwrap();
        let plaintext = (os_random())((6 * SEGMENT + 50) as usize);
        let ciphertext = encrypt_bytes(directory.path(), &plaintext, &params(SEGMENT, 1), "blob").await;
        let reads = std::sync::Mutex::new(Vec::new());
        let read = |offset: i64, size: i64| {
            reads.lock().unwrap().push((offset, size));
            let chunk = ciphertext[offset as usize..(offset + size) as usize].to_vec();
            async move { Ok(chunk) }
        };
        let (start, length) = (2 * SEGMENT + 10, SEGMENT);
        let result = cipher()
            .decrypt_range(&read, ciphertext.len() as i64, start, length, &keyring(), None)
            .await;
        let stride = SEGMENT + 16;
        assert_eq!(result.unwrap(), plaintext[start as usize..(start + length) as usize]);
        assert_eq!(
            *reads.lock().unwrap(),
            vec![(0, 36), (36 + 2 * stride, stride), (36 + 3 * stride, stride)]
        );
        reads.lock().unwrap().clear();
        let tail = cipher()
            .decrypt_range(&read, ciphertext.len() as i64, 6 * SEGMENT + 40, 10, &keyring(), None)
            .await;
        assert_eq!(tail.unwrap(), plaintext[plaintext.len() - 10..]);
        assert_eq!(*reads.lock().unwrap(), vec![(0, 36), (36 + 6 * stride, 50 + 16)]);
    }

    #[tokio::test]
    async fn range_validation_and_short_reads() {
        let directory = tempfile::tempdir().unwrap();
        let ciphertext = encrypt_bytes(
            directory.path(),
            &(os_random())((SEGMENT + 1) as usize),
            &params(SEGMENT, 1),
            "blob",
        )
        .await;
        for (start, length) in [(-1, 1), (0, -1), (SEGMENT, 2), (SEGMENT + 2, 0)] {
            assert_eq!(
                range(&ciphertext, start, length).await.unwrap_err().code,
                "validation_failed"
            );
        }
        let data = ciphertext.clone();
        let read = |offset: i64, size: i64| {
            let data = data.clone();
            async move {
                let from = (offset as usize).min(data.len());
                let to = ((offset + size) as usize).min(data.len());
                Ok(data[from..to].to_vec())
            }
        };
        let error = cipher()
            .decrypt_range(read, ciphertext.len() as i64 + 16, SEGMENT, 1, &keyring(), None)
            .await;
        assert_eq!(error.unwrap_err().code, "integrity_failed");

        let two = encrypt_bytes(
            directory.path(),
            &(os_random())((2 * SEGMENT) as usize),
            &params(SEGMENT, 1),
            "two",
        )
        .await;
        let short_read = |offset: i64, size: i64| {
            let chunk = if offset > 0 {
                two[offset as usize..(offset + (size - 1).max(0)) as usize].to_vec()
            } else {
                two[..size as usize].to_vec()
            };
            async move { Ok(chunk) }
        };
        let error = cipher()
            .decrypt_range(short_read, two.len() as i64, 0, 10, &keyring(), None)
            .await;
        assert_eq!(error.unwrap_err().code, "integrity_failed");
    }

    #[tokio::test]
    async fn legacy_v1_files_stay_decryptable() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("legacy.txt");
        let content = (os_random())(2 * 1024 * 1024 + 9);
        std::fs::write(&source, &content).unwrap();
        let legacy =
            LocalAesGcmEncryptionAdapter::new(&[b'k'; 32], "primary", directory.path().join("legacy")).unwrap();
        let (encrypted, _metadata) = legacy.encrypt(source.to_str().unwrap()).await.unwrap();
        let encrypted = PathBuf::from(encrypted);
        let mut legacy_keys = BTreeMap::new();
        legacy_keys.insert("primary".to_owned(), vec![b'k'; 32]);
        let cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            legacy_keys,
            ..Default::default()
        })
        .unwrap();

        let out = directory.path().join("out");
        let digest = cipher.decrypt_file(&encrypted, &out, &keyring(), None).await.unwrap();
        assert_eq!(digest, sha256_hex(&content));
        assert_eq!(cipher.read_header_digest(&encrypted).await.unwrap(), None);
        assert_eq!(std::fs::read(&out).unwrap(), content);

        let missing = super::StreamingBlobCipher::default()
            .decrypt_file(&encrypted, &directory.path().join("out2"), &keyring(), None)
            .await
            .unwrap_err();
        assert!(missing.message.contains("key is not available"));

        let mut payload = std::fs::read(&encrypted).unwrap();
        let middle = payload.len() / 2;
        payload[middle] ^= 1;
        let tampered = directory.path().join("tampered.bento");
        std::fs::write(&tampered, &payload).unwrap();
        let out3 = directory.path().join("out3");
        assert_eq!(
            cipher
                .decrypt_file(&tampered, &out3, &keyring(), None)
                .await
                .unwrap_err()
                .code,
            "integrity_failed"
        );
        assert!(!out3.exists());

        std::fs::write(&tampered, &std::fs::read(&encrypted).unwrap()[..15]).unwrap();
        let error = cipher
            .decrypt_file(&tampered, &directory.path().join("out4"), &keyring(), None)
            .await;
        assert_eq!(error.unwrap_err().code, "integrity_failed");

        let data = std::fs::read(&encrypted).unwrap();
        let read = |offset: i64, size: i64| {
            let chunk = data[offset as usize..(offset + size) as usize].to_vec();
            async move { Ok(chunk) }
        };
        let error = cipher
            .decrypt_range(read, data.len() as i64, 0, 1, &keyring(), None)
            .await
            .unwrap_err();
        assert!(error.message.contains("format v2"));
    }

    #[tokio::test]
    async fn existing_destination_is_untouched_on_failure() {
        let directory = tempfile::tempdir().unwrap();
        let ciphertext = encrypt_bytes(directory.path(), b"payload", &params(SEGMENT, 1), "blob").await;
        let bad = directory.path().join("bad");
        std::fs::write(&bad, flip_bit(&ciphertext, 400)).unwrap();
        let destination = directory.path().join("dest");
        std::fs::write(&destination, b"previous").unwrap();
        assert!(
            cipher()
                .decrypt_file(&bad, &destination, &keyring(), None)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"previous");
    }

    #[test]
    fn parameter_validation() {
        let cipher = cipher();
        assert!(cipher.ciphertext_size(-1, DEFAULT_SEGMENT_SIZE).is_err());
        assert!(cipher.ciphertext_size(10, 1024).is_err());
        assert!(
            StreamingBlobCipher::new(StreamingBlobCipherOptions {
                segment_size: 1024,
                ..Default::default()
            })
            .is_err()
        );
        let mut legacy_keys = BTreeMap::new();
        legacy_keys.insert("primary".to_owned(), b"short".to_vec());
        assert!(
            StreamingBlobCipher::new(StreamingBlobCipherOptions {
                legacy_keys,
                ..Default::default()
            })
            .is_err()
        );
        assert_eq!(cipher.ciphertext_size(0, DEFAULT_SEGMENT_SIZE).unwrap(), 52);
        assert_eq!(
            cipher.ciphertext_size(1024 * 1024, DEFAULT_SEGMENT_SIZE).unwrap(),
            36 + 1024 * 1024 + 16
        );
        assert_eq!(
            cipher.ciphertext_size(1024 * 1024 + 1, DEFAULT_SEGMENT_SIZE).unwrap(),
            36 + 1024 * 1024 + 1 + 32
        );
    }

    #[tokio::test]
    async fn unknown_params_epoch_is_rejected_on_encrypt() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("p");
        std::fs::write(&source, b"x").unwrap();
        let destination = directory.path().join("c");
        let error = cipher()
            .encrypt_file(&source, &destination, &keyring(), &params(SEGMENT, 9))
            .await
            .unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(!destination.exists());
    }

    #[test]
    fn debug_hides_legacy_keys() {
        let mut legacy_keys = BTreeMap::new();
        legacy_keys.insert("primary".to_owned(), vec![b'K'; 32]);
        let cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            legacy_keys,
            ..Default::default()
        })
        .unwrap();
        let text = format!("{cipher:?}");
        assert!(!text.contains("KKKK"));
        assert!(text.contains("primary"));
    }

    #[tokio::test]
    async fn expected_header_digest_is_checked_before_any_segment() {
        let directory = tempfile::tempdir().unwrap();
        let cipher = StreamingBlobCipher::new(StreamingBlobCipherOptions {
            segment_size: 4096,
            ..Default::default()
        })
        .unwrap();
        let keyring = keyring();
        let source = directory.path().join("plain.bin");
        std::fs::write(&source, vec![b'x'; 10_000]).unwrap();
        let params = cipher.new_params(&keyring);
        let ciphertext = directory.path().join("cipher.bin");
        cipher
            .encrypt_file(&source, &ciphertext, &keyring, &params)
            .await
            .unwrap();
        let data = std::fs::read(&ciphertext).unwrap();
        let digest = cipher.header_digest(&params).unwrap();
        assert_eq!(digest, b64url_encode(&Sha256::digest(&data[..HEADER_SIZE])));
        assert_eq!(
            cipher.read_header_digest(&ciphertext).await.unwrap().as_deref(),
            Some(digest.as_str())
        );
        let read = |offset: i64, length: i64| {
            let chunk = data[offset as usize..(offset + length) as usize].to_vec();
            async move { Ok(chunk) }
        };
        let ok = cipher
            .decrypt_range(&read, data.len() as i64, 5, 5, &keyring, Some(digest.as_str()))
            .await
            .unwrap();
        assert_eq!(ok, b"xxxxx");
        let out = directory.path().join("out.bin");
        for wrong in ["A".repeat(43), "ñ".to_owned()] {
            let error = cipher
                .decrypt_range(&read, data.len() as i64, 5, 5, &keyring, Some(wrong.as_str()))
                .await
                .unwrap_err();
            assert_eq!(error.code, "integrity_failed");
            let error = cipher
                .decrypt_file(&ciphertext, &out, &keyring, Some(wrong.as_str()))
                .await
                .unwrap_err();
            assert_eq!(error.code, "integrity_failed");
        }
        assert!(
            !cipher
                .decrypt_file(&ciphertext, &out, &keyring, Some(digest.as_str()))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn streams_a_large_sparse_file_round_trip() {
        let size: u64 = 64 * 1024 * 1024 + 17;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("sparse.bin");
        File::create(&source).unwrap().set_len(size).unwrap();
        let cipher = cipher();
        let keyring = keyring();
        let result = cipher
            .encrypt_file(
                &source,
                &directory.path().join("sparse.bnt2"),
                &keyring,
                &cipher.new_params(&keyring),
            )
            .await
            .unwrap();
        let digest = cipher
            .decrypt_file(
                &directory.path().join("sparse.bnt2"),
                &directory.path().join("sparse.out"),
                &keyring,
                None,
            )
            .await
            .unwrap();
        let mut expected = Sha256::new();
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..64 {
            expected.update(&chunk);
        }
        expected.update([0u8; 17]);
        let expected = hex::encode(expected.finalize());
        assert_eq!(result.plaintext_sha256, expected);
        assert_eq!(digest, expected);
        assert_eq!(
            std::fs::metadata(directory.path().join("sparse.out")).unwrap().len(),
            size
        );
    }
}
