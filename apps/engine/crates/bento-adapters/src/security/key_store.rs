//! Device key store (architecture/telegram-first.md § Key Store).
//!
//! Each secret is `<directory>/<name>.bin`:
//!
//! ```txt
//! "BKEY" | version u8 = 1 | nonce 12B | AES-256-GCM(device_wrapping_key, value, aad = name_ascii) -> ct || tag
//! ```
//!
//! Files are written `0600` through a temporary sibling, fsync and rename, so readers in other
//! processes see either the old or the new value.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use parking_lot::Mutex;
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_ports::key_store::KeyStorePort;

use crate::process_secrets;
use crate::security::key_passphrase;
use crate::security::primitives::{
    KEY_BYTES, NONCE_BYTES, RandomBytes, TAG_BYTES, aes_gcm_decrypt, aes_gcm_encrypt, b64url_decode, b64url_encode,
    create_temporary, fsync_directory, integrity_error, io_failure, os_random, run_blocking, validation_failed,
};

/// Valid key names: `[a-z0-9._-]{1,64}` (full match).
pub const KEY_NAME_PATTERN: &str = "^[a-z0-9._-]{1,64}$";
pub const WRAPPING_KEY_ENV: &str = "BENTO_DEVICE_WRAPPING_KEY";
/// Relative to the data directory.
pub const WRAPPING_KEY_FILE: &str = "secure/wrapping.key";
pub const KEY_FILE_MAGIC: &[u8; 4] = b"BKEY";
pub const KEY_FILE_VERSION: u8 = 1;

const KEY_FILE_PREFIX_SIZE: usize = 4 + 1 + NONCE_BYTES;

/// Device wrapping key plus where it came from; a plain `file_based` key should raise a doctor warning.
#[derive(Clone, PartialEq, Eq)]
pub struct WrappingKey {
    pub key: Zeroizing<Vec<u8>>,
    pub file_based: bool,
    /// Kept in the data folder only sealed with a passphrase ([`key_passphrase`](super::key_passphrase)).
    pub sealed: bool,
    pub path: Option<PathBuf>,
}

impl std::fmt::Debug for WrappingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WrappingKey")
            .field("file_based", &self.file_based)
            .field("sealed", &self.sealed)
            .field("path", &self.path)
            .finish()
    }
}

/// `KeyStorePort` persisting AES-256-GCM wrapped secrets in a private directory.
#[derive(Clone)]
pub struct WrappedFileKeyStore {
    directory: PathBuf,
    wrapping_key: Zeroizing<Vec<u8>>,
    random: RandomBytes,
}

impl std::fmt::Debug for WrappedFileKeyStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "WrappedFileKeyStore(directory={:?})",
            self.directory.display().to_string()
        )
    }
}

impl WrappedFileKeyStore {
    pub fn new(directory: impl Into<PathBuf>, wrapping_key: &[u8]) -> Result<Self, DomainError> {
        if wrapping_key.len() != KEY_BYTES {
            return Err(validation_failed("Device wrapping key must be 32 bytes"));
        }
        Ok(Self {
            directory: directory.into(),
            wrapping_key: Zeroizing::new(wrapping_key.to_vec()),
            random: os_random(),
        })
    }

    /// Inject the nonce source (known-answer tests only).
    pub fn with_random_bytes(mut self, random_bytes: RandomBytes) -> Self {
        self.random = random_bytes;
        self
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        let path = self.path(name)?;
        let (name, key) = (name.to_owned(), self.wrapping_key.clone());
        run_blocking(move || get_sync(&key, &name, &path)).await
    }

    pub async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        let path = self.path(name)?;
        let nonce = (self.random)(NONCE_BYTES);
        let sealed = Zeroizing::new(value.to_vec());
        let (name, key, directory) = (name.to_owned(), self.wrapping_key.clone(), self.directory.clone());
        run_blocking(move || {
            let mut payload = Vec::with_capacity(KEY_FILE_PREFIX_SIZE + sealed.len() + TAG_BYTES);
            payload.extend_from_slice(KEY_FILE_MAGIC);
            payload.push(KEY_FILE_VERSION);
            payload.extend_from_slice(&nonce);
            payload.extend_from_slice(&aes_gcm_encrypt(&key, &nonce, &sealed, name.as_bytes())?);
            ensure_private_directory(&directory).map_err(|error| io_failure(&error))?;
            atomic_write(&path, &payload).map_err(|error| io_failure(&error))
        })
        .await
    }

    pub async fn delete(&self, name: &str) -> Result<(), DomainError> {
        let path = self.path(name)?;
        run_blocking(move || match fs::remove_file(&path) {
            Ok(()) => {
                if let Some(parent) = path.parent() {
                    fsync_directory(parent);
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_failure(&error)),
        })
        .await
    }

    fn path(&self, name: &str) -> Result<PathBuf, DomainError> {
        Ok(self.directory.join(format!("{}.bin", validate_key_name(name)?)))
    }
}

fn get_sync(key: &[u8], name: &str, path: &Path) -> Result<Option<Vec<u8>>, DomainError> {
    let payload = match fs::read(path) {
        Ok(payload) => payload,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_failure(&error)),
    };
    if payload.len() < KEY_FILE_PREFIX_SIZE + TAG_BYTES {
        return Err(integrity_error("key_store"));
    }
    if &payload[..4] != KEY_FILE_MAGIC || payload[4] != KEY_FILE_VERSION {
        return Err(integrity_error("key_store"));
    }
    aes_gcm_decrypt(
        key,
        &payload[5..KEY_FILE_PREFIX_SIZE],
        &payload[KEY_FILE_PREFIX_SIZE..],
        name.as_bytes(),
    )
    .map(Some)
    .ok_or_else(|| integrity_error("key_store"))
}

#[async_trait]
impl KeyStorePort for WrappedFileKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        WrappedFileKeyStore::get(self, name).await
    }

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        WrappedFileKeyStore::put(self, name, value).await
    }

    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        WrappedFileKeyStore::delete(self, name).await
    }
}

/// `KeyStorePort` for tests and ephemeral runs; same name rules as the file store.
#[derive(Default)]
pub struct InMemoryKeyStore {
    values: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl std::fmt::Debug for InMemoryKeyStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "InMemoryKeyStore(names={:?})", self.names())
    }
}

impl InMemoryKeyStore {
    pub fn new<I, K, V>(initial: I) -> Result<Self, DomainError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<[u8]>,
    {
        let mut values = BTreeMap::new();
        for (name, value) in initial {
            values.insert(validate_key_name(name.as_ref())?.to_owned(), value.as_ref().to_vec());
        }
        Ok(Self {
            values: Mutex::new(values),
        })
    }

    /// Stored names, sorted.
    pub fn names(&self) -> Vec<String> {
        self.values.lock().keys().cloned().collect()
    }

    pub fn get_sync(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(self.values.lock().get(validate_key_name(name)?).cloned())
    }

    pub fn put_sync(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        self.values
            .lock()
            .insert(validate_key_name(name)?.to_owned(), value.to_vec());
        Ok(())
    }

    pub fn delete_sync(&self, name: &str) -> Result<(), DomainError> {
        self.values.lock().remove(validate_key_name(name)?);
        Ok(())
    }
}

#[async_trait]
impl KeyStorePort for InMemoryKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        self.get_sync(name)
    }

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        self.put_sync(name, value)
    }

    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        self.delete_sync(name)
    }
}

/// `name` when it fully matches [`KEY_NAME_PATTERN`], else `validation_failed`.
pub fn validate_key_name(name: &str) -> Result<&str, DomainError> {
    let valid = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if valid {
        Ok(name)
    } else {
        Err(validation_failed("Invalid key store name"))
    }
}

/// Return `BENTO_DEVICE_WRAPPING_KEY` (base64url, 32 bytes); else, when the key is sealed with a passphrase, open
/// `<data_dir>/secure/wrapping.key.sealed` with the configured passphrase (`key_locked` without one); else read/create
/// `<data_dir>/secure/wrapping.key` (`0600`, base64url text). A present but invalid key fails closed.
///
/// The key the desktop host provided (moved out of the environment by the sidecar launcher) wins over
/// `settings_env`; once provided, the key file is never consulted or created.
pub fn load_wrapping_key(settings_env: &HashMap<String, String>, data_dir: &Path) -> Result<WrappingKey, DomainError> {
    if let Some(provided) = process_secrets::get(WRAPPING_KEY_ENV) {
        let key = decode_wrapping_key(&provided, WRAPPING_KEY_ENV)?;
        return Ok(WrappingKey {
            key,
            file_based: false,
            sealed: false,
            path: None,
        });
    }
    if let Some(raw) = settings_env.get(WRAPPING_KEY_ENV).filter(|raw| !raw.trim().is_empty()) {
        let key = decode_wrapping_key(raw, WRAPPING_KEY_ENV)?;
        return Ok(WrappingKey {
            key,
            file_based: false,
            sealed: false,
            path: None,
        });
    }
    if key_passphrase::is_sealed(data_dir) {
        let passphrase = key_passphrase::configured_passphrase(settings_env)?.ok_or_else(key_passphrase::locked)?;
        let key = key_passphrase::unseal_wrapping_key(data_dir, &passphrase)?;
        return Ok(WrappingKey {
            key,
            file_based: true,
            sealed: true,
            path: Some(data_dir.join(key_passphrase::WRAPPING_KEY_SEALED_FILE)),
        });
    }
    let path = data_dir.join(WRAPPING_KEY_FILE);
    let key = read_or_create_wrapping_key(&path)?;
    Ok(WrappingKey {
        key,
        file_based: true,
        sealed: false,
        path: Some(path),
    })
}

fn decode_wrapping_key(text: &str, source: &str) -> Result<Zeroizing<Vec<u8>>, DomainError> {
    let invalid = || validation_failed(&format!("{source} must be a base64url-encoded 32-byte key"));
    let key = Zeroizing::new(b64url_decode(text.trim()).map_err(|_| invalid())?);
    if key.len() != KEY_BYTES {
        return Err(invalid());
    }
    Ok(key)
}

enum KeyFileError {
    Io(io::Error),
    Domain(DomainError),
}

impl KeyFileError {
    fn into_domain(self) -> DomainError {
        match self {
            Self::Io(error) => io_failure(&error),
            Self::Domain(error) => error,
        }
    }
}

pub(crate) fn read_or_create_wrapping_key(path: &Path) -> Result<Zeroizing<Vec<u8>>, DomainError> {
    match read_wrapping_key_file(path) {
        Err(KeyFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        other => return other.map_err(KeyFileError::into_domain),
    }
    let directory = path.parent().expect("wrapping key path has a parent");
    ensure_private_directory(directory).map_err(|error| io_failure(&error))?;
    let key = Zeroizing::new(os_random()(KEY_BYTES));
    let content = Zeroizing::new(format!("{}\n", b64url_encode(&key)).into_bytes());
    let (mut handle, temporary) =
        create_temporary(directory, ".tmp-", ".partial").map_err(|error| io_failure(&error))?;
    let result = (|| {
        handle
            .write_all(&content)
            .and_then(|()| handle.flush())
            .and_then(|()| handle.sync_all())
            .map_err(KeyFileError::Io)?;
        drop(handle);
        // Create-if-absent with complete content, so concurrent first starts agree on one key.
        match fs::hard_link(&temporary, path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return read_wrapping_key_file(path),
            Err(_) => {
                if !create_exclusive(path, &content).map_err(KeyFileError::Io)? {
                    return read_wrapping_key_file(path);
                }
            }
        }
        fsync_directory(directory);
        Ok(key)
    })();
    let _ = fs::remove_file(&temporary);
    result.map_err(KeyFileError::into_domain)
}

pub(crate) fn read_wrapping_key_file_domain(path: &Path) -> Result<Zeroizing<Vec<u8>>, DomainError> {
    read_wrapping_key_file(path).map_err(KeyFileError::into_domain)
}

fn read_wrapping_key_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, KeyFileError> {
    let content = Zeroizing::new(fs::read(path).map_err(KeyFileError::Io)?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path)
            && metadata.permissions().mode() & 0o077 != 0
        {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
    let corrupt = || KeyFileError::Domain(validation_failed("The device wrapping key file is corrupt"));
    if !content.is_ascii() {
        return Err(corrupt());
    }
    let text = std::str::from_utf8(&content).map_err(|_| corrupt())?;
    decode_wrapping_key(text, "The device wrapping key file").map_err(|_| corrupt())
}

/// `O_CREAT | O_EXCL` write; `false` when the file already exists.
pub(crate) fn create_exclusive(path: &Path, content: &[u8]) -> io::Result<bool> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut handle = match options.open(path) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    handle.write_all(content)?;
    handle.flush()?;
    handle.sync_all()?;
    Ok(true)
}

pub(crate) fn ensure_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(directory)?;
        if let Ok(metadata) = fs::metadata(directory)
            && metadata.permissions().mode() & 0o777 != 0o700
        {
            let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        builder.create(directory)
    }
}

pub(crate) fn atomic_write(path: &Path, payload: &[u8]) -> io::Result<()> {
    let directory = path.parent().expect("key file path has a parent");
    let (mut handle, temporary) = create_temporary(directory, ".tmp-", ".partial")?;
    let result = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            handle.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        handle.write_all(payload)?;
        handle.flush()?;
        handle.sync_all()?;
        drop(handle);
        replace(&temporary, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    fsync_directory(directory);
    Ok(())
}

/// Rename over `target`, retried briefly on Windows where a concurrent reader or writer can hold the target.
fn replace(source: &Path, target: &Path) -> io::Result<()> {
    let attempts = if cfg!(unix) { 1 } else { 20 };
    let mut attempt = 0;
    loop {
        match fs::rename(source, target) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt + 1 < attempts => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(10 * attempt));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::test_support::{deterministic_random, load, unhex};
    use bento_ports::key_store::{DEVICE_IDENTITY, TELEGRAM_SESSION, VAULT_KEYRING};

    const WRAPPING_KEY: [u8; 32] = [0x42; 32];

    /// `process_secrets` is process-global; every test that reads or writes it holds this lock.
    static PROCESS_SECRETS: Mutex<()> = Mutex::new(());

    fn store(root: &Path) -> WrappedFileKeyStore {
        WrappedFileKeyStore::new(root.join("secure"), &WRAPPING_KEY).unwrap()
    }

    fn entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn env(value: &str) -> HashMap<String, String> {
        HashMap::from([(WRAPPING_KEY_ENV.to_owned(), value.to_owned())])
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn key_files_match_reference_vectors() {
        let vectors = load("key_store.json");
        let key = unhex(&vectors["wrapping_key"]);
        let root = tempfile::tempdir().unwrap();
        for entry in vectors["entries"].as_array().unwrap() {
            let name = entry["name"].as_str().unwrap();
            let seeded = WrappedFileKeyStore::new(root.path().join("secure"), &key)
                .unwrap()
                .with_random_bytes(deterministic_random(entry["seed"].as_str().unwrap().as_bytes()));
            seeded.put(name, &unhex(&entry["value"])).await.unwrap();
            let path = root.path().join("secure").join(format!("{name}.bin"));
            assert_eq!(hex::encode(fs::read(&path).unwrap()), entry["file"].as_str().unwrap());
            fs::write(&path, unhex(&entry["file"])).unwrap();
            assert_eq!(seeded.get(name).await.unwrap().unwrap(), unhex(&entry["value"]));
            #[cfg(unix)]
            {
                assert_eq!(format!("{:04o}", mode(&path)), vectors["file_mode"].as_str().unwrap());
                assert_eq!(
                    format!("{:04o}", mode(&root.path().join("secure"))),
                    vectors["directory_mode"].as_str().unwrap()
                );
            }
        }
        for name in vectors["valid_names"].as_array().unwrap() {
            assert!(validate_key_name(name.as_str().unwrap()).is_ok());
        }
        for name in vectors["invalid_names"].as_array().unwrap() {
            assert_eq!(
                validate_key_name(name.as_str().unwrap()).unwrap_err().code,
                "validation_failed"
            );
        }

        let _guard = PROCESS_SECRETS.lock();
        let data = tempfile::tempdir().unwrap();
        fs::create_dir_all(data.path().join("secure")).unwrap();
        fs::write(
            data.path().join(WRAPPING_KEY_FILE),
            vectors["wrapping_key_file"].as_str().unwrap(),
        )
        .unwrap();
        let loaded = load_wrapping_key(&HashMap::new(), data.path()).unwrap();
        assert_eq!(loaded.key.as_slice(), key.as_slice());
        assert!(loaded.file_based);
    }

    #[tokio::test]
    async fn put_get_delete_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        assert_eq!(store.get(VAULT_KEYRING).await.unwrap(), None);
        store.put(VAULT_KEYRING, b"keyring secret").await.unwrap();
        store.put(TELEGRAM_SESSION, b"session string").await.unwrap();
        store.put(DEVICE_IDENTITY, b"").await.unwrap();
        assert_eq!(store.get(VAULT_KEYRING).await.unwrap().unwrap(), b"keyring secret");
        assert_eq!(store.get(TELEGRAM_SESSION).await.unwrap().unwrap(), b"session string");
        assert_eq!(store.get(DEVICE_IDENTITY).await.unwrap().unwrap(), b"");
        store.delete(VAULT_KEYRING).await.unwrap();
        store.delete(VAULT_KEYRING).await.unwrap();
        assert_eq!(store.get(VAULT_KEYRING).await.unwrap(), None);
        assert_eq!(
            entries(&root.path().join("secure")),
            ["device.identity.bin", "telegram.session.bin"]
        );
    }

    #[tokio::test]
    async fn files_are_encrypted_and_layout_is_stable() {
        let root = tempfile::tempdir().unwrap();
        store(root.path())
            .put("vault.keyring", b"plaintext secret value")
            .await
            .unwrap();
        let payload = fs::read(root.path().join("secure/vault.keyring.bin")).unwrap();
        assert_eq!(&payload[..4], b"BKEY");
        assert_eq!(payload[4], 1);
        assert_eq!(payload.len(), 4 + 1 + 12 + b"plaintext secret value".len() + 16);
        assert!(!payload.windows(22).any(|window| window == b"plaintext secret value"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_and_directory_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let (directory, file) = (root.path().join("secure"), root.path().join("secure/vault.keyring.bin"));
        store(root.path()).put("vault.keyring", b"secret").await.unwrap();
        assert_eq!((mode(&directory), mode(&file)), (0o700, 0o600));
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        store(root.path()).put("vault.keyring", b"secret 2").await.unwrap();
        assert_eq!((mode(&directory), mode(&file)), (0o700, 0o600));
    }

    #[tokio::test]
    async fn wrong_wrapping_key_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        store(root.path()).put("vault.keyring", b"secret").await.unwrap();
        let other = WrappedFileKeyStore::new(root.path().join("secure"), &[0x43; 32]).unwrap();
        assert_eq!(other.get("vault.keyring").await.unwrap_err().code, "integrity_failed");
    }

    #[tokio::test]
    async fn tampered_or_swapped_files_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        store.put("vault.keyring", b"keyring").await.unwrap();
        store.put("telegram.session", b"session").await.unwrap();
        let path = root.path().join("secure/vault.keyring.bin");
        let original = fs::read(&path).unwrap();
        for index in 0..original.len() {
            let mut mutated = original.clone();
            mutated[index] ^= 0x01;
            fs::write(&path, &mutated).unwrap();
            let error = store.get("vault.keyring").await.unwrap_err();
            assert_eq!(error.code, "integrity_failed");
            assert_eq!(error.details["what"], "key_store");
        }
        for candidate in [
            Vec::new(),
            original[..20].to_vec(),
            [original.as_slice(), &[0]].concat(),
        ] {
            fs::write(&path, candidate).unwrap();
            assert_eq!(store.get("vault.keyring").await.unwrap_err().code, "integrity_failed");
        }
        fs::copy(root.path().join("secure/telegram.session.bin"), &path).unwrap();
        assert_eq!(store.get("vault.keyring").await.unwrap_err().code, "integrity_failed");
    }

    #[tokio::test]
    async fn atomic_overwrite_and_failed_write_keeps_previous_value() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        store.put("vault.keyring", b"first").await.unwrap();
        store.put("vault.keyring", b"second").await.unwrap();
        assert_eq!(store.get("vault.keyring").await.unwrap().unwrap(), b"second");
        // A directory in the way of the rename makes the replace fail.
        let blocked = root.path().join("secure/telegram.session.bin");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("keep"), b"x").unwrap();
        assert_eq!(
            store.put("telegram.session", b"third").await.unwrap_err().code,
            "internal_error"
        );
        assert_eq!(store.get("vault.keyring").await.unwrap().unwrap(), b"second");
        assert_eq!(
            entries(&root.path().join("secure")),
            ["telegram.session.bin", "vault.keyring.bin"]
        );
    }

    #[tokio::test]
    async fn concurrent_writers_leave_one_complete_value() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let values: Vec<Vec<u8>> = (0..16u8).map(|index| vec![index; 4096]).collect();
        futures::future::try_join_all(values.iter().map(|value| store.put("telegram.session", value)))
            .await
            .unwrap();
        assert!(values.contains(&store.get("telegram.session").await.unwrap().unwrap()));
        assert_eq!(entries(&root.path().join("secure")), ["telegram.session.bin"]);
    }

    #[tokio::test]
    async fn invalid_names_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let memory = InMemoryKeyStore::default();
        let long = "a".repeat(65);
        for name in [
            "",
            "Vault",
            "a/b",
            "../escape",
            "a\\b",
            "abc\n",
            long.as_str(),
            "name with space",
            "ñ",
            "a:b",
        ] {
            let targets: [&dyn KeyStorePort; 2] = [&store, &memory];
            for target in targets {
                assert_eq!(target.get(name).await.unwrap_err().code, "validation_failed");
                assert_eq!(target.put(name, b"x").await.unwrap_err().code, "validation_failed");
                assert_eq!(target.delete(name).await.unwrap_err().code, "validation_failed");
            }
        }
        assert!(!root.path().join("secure").exists());
    }

    #[tokio::test]
    async fn valid_name_edge_cases() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let long = "a".repeat(64);
        for name in ["a", long.as_str(), "pairing.pending", "x-y_z.9"] {
            store.put(name, name.as_bytes()).await.unwrap();
            assert_eq!(store.get(name).await.unwrap().unwrap(), name.as_bytes());
        }
    }

    #[test]
    fn wrapping_key_must_be_32_bytes() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            WrappedFileKeyStore::new(root.path(), b"short").unwrap_err().code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn in_memory_key_store() {
        let store = InMemoryKeyStore::new([("vault.keyring", b"initial".as_slice())]).unwrap();
        assert_eq!(
            KeyStorePort::get(&store, "vault.keyring").await.unwrap().unwrap(),
            b"initial"
        );
        KeyStorePort::put(&store, "telegram.session", b"session").await.unwrap();
        assert_eq!(
            KeyStorePort::get(&store, "telegram.session").await.unwrap().unwrap(),
            b"session"
        );
        KeyStorePort::delete(&store, "vault.keyring").await.unwrap();
        KeyStorePort::delete(&store, "missing").await.unwrap();
        assert_eq!(store.names(), ["telegram.session"]);
        assert!(!format!("{store:?}").replace("telegram.session", "").contains("session"));
        assert!(InMemoryKeyStore::new([("Bad", b"x".as_slice())]).is_err());
    }

    #[test]
    fn debug_output_hides_wrapping_key() {
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        assert!(!format!("{store:?}").contains("66, 66"));
        let encoded = b64url_encode(&WRAPPING_KEY);
        let loaded = load_wrapping_key(&env(&encoded), root.path()).unwrap();
        assert!(!format!("{loaded:?}").contains(&encoded));
        assert!(!format!("{loaded:?}").contains("66"));
    }

    #[test]
    fn wrapping_key_from_environment() {
        use base64::Engine as _;
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        let unpadded = b64url_encode(&WRAPPING_KEY);
        let padded = base64::engine::general_purpose::URL_SAFE.encode(WRAPPING_KEY);
        for value in [unpadded.clone(), padded, format!("  {unpadded}\n")] {
            let loaded = load_wrapping_key(&env(&value), root.path()).unwrap();
            assert_eq!(loaded.key.as_slice(), WRAPPING_KEY);
            assert!(!loaded.file_based);
            assert_eq!(loaded.path, None);
        }
        assert!(!root.path().join("secure").exists());
    }

    #[test]
    fn invalid_environment_wrapping_key_fails_closed() {
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        for value in [
            "not-base64!".to_owned(),
            b64url_encode(&[b'x'; 31]),
            b64url_encode(&[b'x'; 33]),
            "Zq9".to_owned(),
        ] {
            let error = load_wrapping_key(&env(&value), root.path()).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert!(!error.message.contains(&value));
            assert!(!serde_json::to_string(&error.details).unwrap().contains(&value));
            assert!(!root.path().join("secure").exists());
        }
    }

    #[test]
    fn wrapping_key_file_is_created_once_and_reused() {
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        let first = load_wrapping_key(&HashMap::new(), root.path()).unwrap();
        let second = load_wrapping_key(&env("   "), root.path()).unwrap();
        let path = root.path().join("secure").join("wrapping.key");
        assert!(first.file_based);
        assert_eq!(first.path.as_deref(), Some(path.as_path()));
        assert_eq!(first.key.len(), 32);
        assert_eq!(second.key, first.key);
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), b64url_encode(&first.key));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            load_wrapping_key(&HashMap::new(), root.path()).unwrap();
            assert_eq!(mode(&path), 0o600);
        }
        assert_eq!(entries(path.parent().unwrap()), ["wrapping.key"]);
    }

    #[test]
    fn corrupt_wrapping_key_file_fails_closed() {
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("secure").join("wrapping.key");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let short = b64url_encode(&[b'x'; 16]).into_bytes();
        for content in [b"".as_slice(), b"short", b"\xff\xfe", short.as_slice()] {
            fs::write(&path, content).unwrap();
            assert_eq!(
                load_wrapping_key(&HashMap::new(), root.path()).unwrap_err().code,
                "validation_failed"
            );
            assert_eq!(fs::read(&path).unwrap(), content);
        }
    }

    #[test]
    fn concurrent_first_start_agrees_on_one_key() {
        let _guard = PROCESS_SECRETS.lock();
        let root = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(8);
        let keys: Vec<Vec<u8>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        load_wrapping_key(&HashMap::new(), root.path()).unwrap().key.to_vec()
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join().unwrap()).collect()
        });
        assert!(keys.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(entries(&root.path().join("secure")), ["wrapping.key"]);
    }

    #[tokio::test]
    async fn wrapped_store_works_with_file_based_key() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = {
            let _guard = PROCESS_SECRETS.lock();
            (
                load_wrapping_key(&HashMap::new(), root.path()).unwrap(),
                load_wrapping_key(&HashMap::new(), root.path()).unwrap(),
            )
        };
        let store = WrappedFileKeyStore::new(root.path().join("secure"), &first.key).unwrap();
        store.put("device.identity", b"identity").await.unwrap();
        let reopened = WrappedFileKeyStore::new(root.path().join("secure"), &second.key).unwrap();
        assert_eq!(reopened.get("device.identity").await.unwrap().unwrap(), b"identity");
    }

    #[test]
    fn a_sealed_key_needs_its_passphrase_and_never_recreates_the_plain_file() {
        let _guard = PROCESS_SECRETS.lock();
        process_secrets::clear();
        let root = tempfile::tempdir().unwrap();
        let original = load_wrapping_key(&HashMap::new(), root.path()).unwrap().key;
        key_passphrase::seal_wrapping_key(root.path(), None, "long enough").unwrap();

        assert_eq!(
            load_wrapping_key(&HashMap::new(), root.path()).unwrap_err().code,
            key_passphrase::KEY_LOCKED
        );
        assert!(!root.path().join(WRAPPING_KEY_FILE).exists());
        let wrong = HashMap::from([(key_passphrase::KEY_PASSPHRASE_ENV.to_owned(), "not the one".to_owned())]);
        assert_eq!(
            load_wrapping_key(&wrong, root.path()).unwrap_err().code,
            key_passphrase::KEY_PASSPHRASE_INVALID
        );
        process_secrets::put(key_passphrase::KEY_PASSPHRASE_ENV, "long enough");
        let loaded = load_wrapping_key(&HashMap::new(), root.path());
        process_secrets::clear();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.key, original);
        assert!(loaded.file_based && loaded.sealed);
        assert!(!root.path().join(WRAPPING_KEY_FILE).exists());
    }

    #[test]
    fn desktop_provided_key_wins_and_never_touches_the_key_file() {
        let _guard = PROCESS_SECRETS.lock();
        process_secrets::clear();
        let root = tempfile::tempdir().unwrap();
        let file_key = load_wrapping_key(&HashMap::new(), root.path()).unwrap().key;
        process_secrets::put(WRAPPING_KEY_ENV, &b64url_encode(&WRAPPING_KEY));
        let loaded = load_wrapping_key(&env(&b64url_encode(&[7; 32])), root.path());
        process_secrets::clear();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.key.as_slice(), WRAPPING_KEY);
        assert_ne!(loaded.key, file_key);
        assert!(!loaded.file_based);
        assert_eq!(loaded.path, None);
    }

    #[test]
    fn invalid_desktop_provided_key_fails_closed_without_creating_a_key_file() {
        let _guard = PROCESS_SECRETS.lock();
        process_secrets::clear();
        let root = tempfile::tempdir().unwrap();
        process_secrets::put(WRAPPING_KEY_ENV, "not-a-valid-key");
        let result = load_wrapping_key(&HashMap::new(), root.path());
        process_secrets::clear();
        let error = result.unwrap_err();
        assert!(!error.message.contains("not-a-valid-key"));
        assert!(!root.path().join("secure").exists());
    }
}
