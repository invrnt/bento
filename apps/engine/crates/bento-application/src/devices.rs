//! Devices of the vault: listing, renaming, and removal with key rotation.
//!
//! Removal (`docs/architecture/telegram-first.md` § Devices, Removal, Key Rotation):
//!
//! 1. mark the device `removed_at` (a synced `device` op);
//! 2. close its Telegram session, matched by authorization hash or by `device_model = "Bento (<id suffix>)"`;
//!    a "session too new" refusal is reported as `telegram_session_closed = false` and removal continues;
//! 3. rotate keys: new epoch, a `.bkeys` Sync message (v2, sender-authenticated, listing every removed device)
//!    with grants for every remaining active device, the local keyring update, and a new header wrapped with a
//!    **new recovery code** returned once.
//!
//! The registry decides who gets the new keys, and any device holding the vault keys can add rows to it through
//! sync. `removal_preview` lists the devices that would receive them, and `remove(..., exclude_device_ids)`
//! leaves unknown ones out: excluded devices are marked removed and listed in `removed_device_ids` too (their
//! Telegram sessions are not closed: a forged row may carry another device's session hash or model).
//!
//! With shared spaces on, a [`DeviceRemovedPort`] then hears of every removed device, so this person's keys in those
//! spaces change too.
//!
//! Removing an already removed device runs steps 2 and 3 again, so a failed rotation can be retried.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use bento_domain::account::TelegramAuthorization;
use bento_domain::devices::{Device, DeviceRemoval, DeviceRemovalProgress, DeviceRemovalStep};
use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::sync::SyncMessageKind;
use bento_domain::vault::VaultHeader;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::telegram::{TelegramAccountPort, VaultTransportPort};
use bento_ports::vault::{VaultContext, VaultSessionPort};

use crate::pairing::{decode_public_key, normalize_device_name};
use crate::sync::keys::{build_keys_message, is_device_id};

const LOG_TARGET: &str = "bento.devices";

pub const TELEGRAM_DEVICE_MODEL_PREFIX: &str = "Bento";
pub const DEVICE_ID_SUFFIX_CHARS: usize = 6;

pub const DEVICE_IS_CURRENT: &str = "device_is_current";
pub const DEVICE_REMOVED: &str = "device_removed";
pub const DEVICE_EXCLUSION_INVALID: &str = "device_exclusion_invalid";
pub const DEVICE_ROTATION_INCOMPLETE: &str = "device_rotation_incomplete";

/// `device_model` every Bento client announces to Telegram, e.g. `Bento (a1b2c3)`.
pub fn telegram_device_model(device_id: &str) -> String {
    let chars: Vec<char> = device_id.chars().collect();
    let suffix: String = chars[chars.len().saturating_sub(DEVICE_ID_SUFFIX_CHARS)..]
        .iter()
        .collect();
    format!("{TELEGRAM_DEVICE_MODEL_PREFIX} ({suffix})")
}

/// Other sessions that belong to `device`: its recorded hash and every session announcing its `device_model`.
///
/// The current session (reported with hash 0) is never a match.
pub fn match_authorizations(device: &Device, authorizations: &[TelegramAuthorization]) -> Vec<TelegramAuthorization> {
    let model = telegram_device_model(&device.id);
    authorizations
        .iter()
        .filter(|item| {
            !item.current
                && item.hash != 0
                && (device
                    .telegram_auth_hash
                    .is_some_and(|hash| hash != 0 && item.hash == hash)
                    || item.device_model == model)
        })
        .cloned()
        .collect()
}

fn device_details(device_id: &str) -> Map<String, Value> {
    let mut details = Map::new();
    details.insert("device_id".to_owned(), Value::from(device_id));
    details
}

/// `DeviceIsCurrentError`.
pub fn device_is_current_error(device_id: &str) -> DomainError {
    DomainError {
        code: DEVICE_IS_CURRENT.to_owned(),
        message: "This device cannot remove itself".to_owned(),
        details: device_details(device_id),
    }
}

/// `DeviceRemovedError`.
pub fn device_removed_error(device_id: &str) -> DomainError {
    DomainError {
        code: DEVICE_REMOVED.to_owned(),
        message: "This device was removed".to_owned(),
        details: device_details(device_id),
    }
}

/// `DeviceExclusionInvalidError`.
pub fn device_exclusion_invalid_error(device_id: &str) -> DomainError {
    DomainError {
        code: DEVICE_EXCLUSION_INVALID.to_owned(),
        message: "Only other registered devices can be left out of the new keys".to_owned(),
        details: device_details(device_id),
    }
}

/// `DeviceRotationIncompleteError`: keys were rotated but the new header could not be published; retry the removal.
pub fn device_rotation_incomplete_error(device_id: &str, cause: &str) -> DomainError {
    let mut details = device_details(device_id);
    details.insert("cause".to_owned(), Value::from(cause));
    DomainError {
        code: DEVICE_ROTATION_INCOMPLETE.to_owned(),
        message: "The device was removed but the new recovery code could not be saved; try again".to_owned(),
        details,
    }
}

fn device_not_found_error(device_id: &str) -> DomainError {
    DomainError {
        code: "device_not_found".to_owned(),
        message: "Device not found".to_owned(),
        details: device_details(device_id),
    }
}

/// Hears of the devices this one removed.
#[async_trait]
pub trait DeviceRemovedPort: Send + Sync {
    /// Record what follows from the removal; it must survive a restart. May be called again for the same device.
    async fn device_removed(&self, device_id: &str) -> Result<(), DomainError>;

    /// The vault keys changed with nobody removed (a new recovery kit): what a removal does for the secrets kept under
    /// them, such as this person's keys in shared spaces. `reason` is a stable id for this change (one per epoch).
    async fn vault_keys_rotated(&self, reason: &str) -> Result<(), DomainError> {
        self.device_removed(reason).await
    }
}

/// `RecoveryRotationIncompleteError`: keys were rotated for a new kit but its header could not be published; retry.
pub fn recovery_rotation_incomplete_error(cause: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("cause".to_owned(), Value::from(cause));
    DomainError::new(
        "recovery_rotation_incomplete",
        "The vault keys changed but the new recovery kit could not be saved; try again",
        details,
    )
}

pub type DeviceClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Who gets the new keys.
#[derive(Debug, Clone, PartialEq)]
struct GrantPlan {
    recipients: Vec<Device>,
    keys: BTreeMap<String, Vec<u8>>,
    removed: BTreeSet<String>,
}

pub struct DeviceService {
    devices: Arc<dyn DeviceRepositoryPort>,
    vault: Arc<dyn VaultSessionPort>,
    account: Arc<dyn TelegramAccountPort>,
    transport: Arc<dyn VaultTransportPort>,
    crypto: Arc<dyn VaultCryptoPort>,
    clock: DeviceClock,
    removed_hook: Option<Arc<dyn DeviceRemovedPort>>,
    removal_lock: tokio::sync::Mutex<()>,
    progress: parking_lot::Mutex<Option<DeviceRemovalProgress>>,
}

impl std::fmt::Debug for DeviceService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceService()")
    }
}

impl DeviceService {
    pub fn new(
        devices: Arc<dyn DeviceRepositoryPort>,
        vault: Arc<dyn VaultSessionPort>,
        account: Arc<dyn TelegramAccountPort>,
        transport: Arc<dyn VaultTransportPort>,
        crypto: Arc<dyn VaultCryptoPort>,
        clock: Option<DeviceClock>,
    ) -> Self {
        Self {
            devices,
            vault,
            account,
            transport,
            crypto,
            clock: clock.unwrap_or_else(|| Arc::new(Utc::now)),
            removed_hook: None,
            removal_lock: tokio::sync::Mutex::new(()),
            progress: parking_lot::Mutex::new(None),
        }
    }

    /// Tell `hook` about every device a removal took out (shared spaces).
    pub fn with_removed_hook(mut self, hook: Arc<dyn DeviceRemovedPort>) -> Self {
        self.removed_hook = Some(hook);
        self
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// Devices ordered by `added_at`; this device's `last_seen_at` is now.
    pub async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
        let now = self.now();
        Ok(self
            .devices
            .list(include_removed)
            .await?
            .into_iter()
            .map(|device| {
                if device.current {
                    Device {
                        last_seen_at: Some(now),
                        ..device
                    }
                } else {
                    device
                }
            })
            .collect())
    }

    pub async fn rename(&self, device_id: &str, name: &str) -> Result<Device, DomainError> {
        let normalized = normalize_device_name(name)?;
        let device = self.require(device_id).await?;
        if !device.active() {
            return Err(device_removed_error(device_id));
        }
        let renamed = Device {
            name: normalized,
            ..device
        };
        self.devices.save(&renamed).await?;
        Ok(if renamed.current {
            Device {
                last_seen_at: Some(self.now()),
                ..renamed
            }
        } else {
            renamed
        })
    }

    /// The person reviewed a device this one first saw through sync (Activity's new-device item).
    pub async fn acknowledge(&self, device_id: &str) -> Result<Device, DomainError> {
        let mut device = self.require(device_id).await?;
        if device.reviewed_at.is_none() {
            device = Device {
                reviewed_at: Some(self.now()),
                ..device
            };
            self.devices.save(&device).await?;
        }
        Ok(if device.current {
            Device {
                last_seen_at: Some(self.now()),
                ..device
            }
        } else {
            device
        })
    }

    /// Active devices that would receive the new keys if `device_id` were removed now (this device first).
    pub async fn removal_preview(&self, device_id: &str) -> Result<Vec<Device>, DomainError> {
        let device = self.require(device_id).await?;
        let context = self.vault.require().await?;
        if device.current || context.device.device_id == device_id {
            return Err(device_is_current_error(device_id));
        }
        let removed: BTreeSet<String> = BTreeSet::from([device_id.to_owned()]);
        let plan = self.plan_grants(&context, &removed).await?;
        Ok(plan.recipients)
    }

    /// The last removal of this process (`GET /devices/removal`), so a screen can show its steps while it runs.
    pub fn removal_progress(&self) -> Option<DeviceRemovalProgress> {
        self.progress.lock().clone()
    }

    fn mark(&self, step: DeviceRemovalStep) {
        let mut progress = self.progress.lock();
        if let Some(current) = progress.as_ref() {
            *progress = Some(current.at(step));
        }
    }

    pub async fn remove(&self, device_id: &str, exclude_device_ids: &[String]) -> Result<DeviceRemoval, DomainError> {
        let _guard = self.removal_lock.lock().await;
        *self.progress.lock() = Some(DeviceRemovalProgress::started(device_id, self.now()));
        let started = Instant::now();
        let result = self.remove_locked(device_id, exclude_device_ids).await;
        let mut progress = self.progress.lock();
        if let Some(current) = progress.as_ref() {
            *progress = Some(match &result {
                Ok(_) => current.finished(),
                Err(error) => current.failed(error.code.clone()),
            });
        }
        tracing::info!(
            target: LOG_TARGET,
            "device removal of {} {} in {} ms",
            device_id,
            if result.is_ok() { "finished" } else { "failed" },
            started.elapsed().as_millis()
        );
        result
    }

    async fn remove_locked(
        &self,
        device_id: &str,
        exclude_device_ids: &[String],
    ) -> Result<DeviceRemoval, DomainError> {
        let mut device = self.require(device_id).await?;
        if device.current {
            return Err(device_is_current_error(device_id));
        }
        let context = self.vault.require().await?;
        if context.device.device_id == device_id {
            return Err(device_is_current_error(device_id));
        }
        let mut excluded = self.excluded(&context, device_id, exclude_device_ids).await?;
        let now = self.now();
        if device.removed_at.is_none() {
            device = Device {
                removed_at: Some(now),
                ..device
            };
            self.devices.save(&device).await?;
        }
        for other in excluded.iter_mut() {
            if other.removed_at.is_none() {
                other.removed_at = Some(now);
                self.devices.save(other).await?;
            }
        }
        tracing::info!(
            target: LOG_TARGET,
            "removing device {} ({} more left out of the new keys)",
            device_id,
            excluded.len()
        );
        let also_removed: BTreeSet<String> = excluded.iter().map(|other| other.id.clone()).collect();
        let mut removed_ids = also_removed.clone();
        removed_ids.insert(device_id.to_owned());
        // Independent Telegram work: closing the session does not wait for the rotation, nor the other way round.
        let (closed, rotated) = tokio::join!(
            self.close_telegram_session(&device),
            self.rotate(&context, &removed_ids, true, |cause| device_rotation_incomplete_error(
                device_id, cause
            ))
        );
        // Not before the vault keys changed: what the hook starts publishes new secrets under them, and the removed
        // device reads everything sealed with the old ones. A rotation that did not get that far must be retried.
        let keys_changed = rotated.is_ok()
            || matches!(
                self.vault.current().await,
                Ok(Some(current)) if current.keyring.current_epoch > context.keyring.current_epoch
            );
        if keys_changed {
            self.announce_removed(device_id, &also_removed).await;
        }
        let recovery_code = rotated?;
        Ok(DeviceRemoval {
            device,
            telegram_session_closed: closed,
            recovery_code,
            excluded,
        })
    }

    /// Best effort: the removal itself is done.
    async fn announce_removed(&self, device_id: &str, also_removed: &BTreeSet<String>) {
        let Some(hook) = &self.removed_hook else { return };
        for removed_id in std::iter::once(device_id).chain(also_removed.iter().map(String::as_str)) {
            if let Err(error) = hook.device_removed(removed_id).await {
                tracing::warn!(target: LOG_TARGET, "removal of device {} not followed up: {}", removed_id, error.code);
            }
        }
    }

    async fn excluded(
        &self,
        context: &VaultContext,
        device_id: &str,
        device_ids: &[String],
    ) -> Result<Vec<Device>, DomainError> {
        let mut excluded = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for other_id in device_ids {
            if !seen.insert(other_id.as_str()) || other_id == device_id {
                continue;
            }
            let other = self.devices.get(other_id).await?;
            match other {
                Some(other) if !other.current && *other_id != context.device.device_id => excluded.push(other),
                _ => return Err(device_exclusion_invalid_error(other_id)),
            }
        }
        Ok(excluded)
    }

    async fn require(&self, device_id: &str) -> Result<Device, DomainError> {
        self.devices
            .get(device_id)
            .await?
            .ok_or_else(|| device_not_found_error(device_id))
    }

    async fn close_telegram_session(&self, device: &Device) -> bool {
        let result: Result<bool, DomainError> = async {
            let matches = match_authorizations(device, &self.account.list_authorizations().await?);
            if matches.is_empty() {
                tracing::info!(target: LOG_TARGET, "no Telegram session matches device {}", device.id);
                return Ok(false);
            }
            for authorization in &matches {
                self.account.terminate_authorization(authorization.hash).await?;
            }
            Ok(true)
        }
        .await;
        match result {
            Ok(closed) => closed,
            Err(error) => {
                // `telegram_session_too_new`: Telegram only lets sessions older than 24 h close others.
                tracing::info!(
                    target: LOG_TARGET,
                    "Telegram session of device {} was not closed: {}",
                    device.id,
                    error.code
                );
                false
            }
        }
    }

    /// A new recovery kit (#153): a new vault key epoch granted to every active device, a new code wrapping it, and
    /// new member keys in every shared space (through the removed hook), as a removal does but with nobody removed.
    ///
    /// The code is returned only once the new header is published. If that fails, the keys already changed and the
    /// old kit is stale: retrying builds the next kit on top (`recovery_rotation_incomplete`).
    pub async fn rotate_for_new_kit(&self) -> Result<String, DomainError> {
        let _guard = self.removal_lock.lock().await;
        let context = self.vault.require().await?;
        let started = Instant::now();
        if self.vault.read_header().await?.is_none() {
            // The header is a key epoch behind: the last rotation published its grants but not its kit. Those keys
            // were never wrapped by any code, so finishing that kit is enough; rotating again could not build on it.
            tracing::info!(target: LOG_TARGET, "new recovery kit finishes the kit of the last key rotation");
            return self
                .publish_kit(&context.keyring, recovery_rotation_incomplete_error)
                .await;
        }
        let rotated = self
            .rotate(&context, &BTreeSet::new(), false, recovery_rotation_incomplete_error)
            .await;
        let epoch = match self.vault.current().await {
            Ok(Some(current)) if current.keyring.current_epoch > context.keyring.current_epoch => {
                Some(current.keyring.current_epoch)
            }
            _ => None,
        };
        if let (Some(epoch), Some(hook)) = (epoch, &self.removed_hook) {
            // Best effort, like after a removal: the vault keys and the kit are done.
            if let Err(error) = hook.vault_keys_rotated(&format!("kit-e{epoch}")).await {
                tracing::warn!(target: LOG_TARGET, "new kit not followed up in shared spaces: {}", error.code);
            }
        }
        tracing::info!(
            target: LOG_TARGET,
            "new recovery kit {} in {} ms",
            if rotated.is_ok() { "finished" } else { "failed" },
            started.elapsed().as_millis()
        );
        rotated
    }

    /// New keys for every active device not in `removed_device_ids`, then a header with a new recovery code.
    /// `track`: report the steps in the removal progress. `incomplete` builds the error of an unpublished header.
    async fn rotate(
        &self,
        context: &VaultContext,
        removed_device_ids: &BTreeSet<String>,
        track: bool,
        incomplete: impl Fn(&str) -> DomainError,
    ) -> Result<String, DomainError> {
        let mark = |step| {
            if track {
                self.mark(step);
            }
        };
        let step = Instant::now();
        // Verified at the epoch that is still current, so the new header may keep its snapshot pointer.
        self.vault.read_header().await?;
        let keyring = self.crypto.rotate_keyring(&context.keyring)?;
        tracing::info!(target: LOG_TARGET, "rotation step keys took {} ms", step.elapsed().as_millis());
        mark(DeviceRemovalStep::Grants);
        let step = Instant::now();
        self.publish_grants(context, &keyring, removed_device_ids).await?;
        self.vault.update_keyring(&keyring).await?;
        tracing::info!(target: LOG_TARGET, "rotation step grants took {} ms", step.elapsed().as_millis());
        mark(DeviceRemovalStep::RecoveryKit);
        let step = Instant::now();
        let recovery_code = self.publish_kit(&keyring, incomplete).await?;
        tracing::info!(target: LOG_TARGET, "rotation step recovery_kit took {} ms", step.elapsed().as_millis());
        tracing::info!(target: LOG_TARGET, "vault keys rotated to epoch {}", keyring.current_epoch);
        Ok(recovery_code)
    }

    /// A new recovery code wrapping `keyring`, in a header at its current epoch.
    async fn publish_kit(
        &self,
        keyring: &VaultKeyring,
        incomplete: impl Fn(&str) -> DomainError,
    ) -> Result<String, DomainError> {
        let recovery_code = self.crypto.generate_recovery_code();
        let wrap = self.crypto.wrap_for_recovery(keyring, &recovery_code)?;
        let epoch = keyring.current_epoch;
        let new_wrap = wrap.clone();
        let mutate = move |header: VaultHeader| VaultHeader {
            current_epoch: epoch,
            recovery: new_wrap.clone(),
            mac: None,
            ..header
        };
        if let Err(error) = self.vault.update_header(&mutate).await {
            tracing::warn!(target: LOG_TARGET, "key rotation left the header unchanged: {}", error.code);
            return Err(incomplete(&error.code));
        }
        if let Some(recorder) = self.vault.as_recovery_kit_recorder() {
            recorder.remember_recovery_kit(&recovery_code, &wrap).await?;
        }
        Ok(recovery_code)
    }

    /// Who gets the new keys: this device and every other active, keyed device not being removed.
    ///
    /// Every device this registry knows as removed is listed too, so peers that missed an earlier
    /// removal still refuse grants from it.
    async fn plan_grants(
        &self,
        context: &VaultContext,
        removed_ids: &BTreeSet<String>,
    ) -> Result<GrantPlan, DomainError> {
        let mut keys: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        keys.insert(context.device.device_id.clone(), context.device.public_key.clone());
        let mut recipients: Vec<Device> = Vec::new();
        let mut removed = removed_ids.clone();
        for device in self.devices.list(true).await? {
            if removed_ids.contains(&device.id) {
                continue;
            }
            if device.id == context.device.device_id {
                recipients.insert(0, device);
                continue;
            }
            if !is_device_id(&device.id) {
                tracing::warn!(target: LOG_TARGET, "device {} has an invalid id; it is left out of the key grants", device.id);
                continue;
            }
            if !device.active() {
                removed.insert(device.id.clone());
                continue;
            }
            match decode_public_key(&device.public_key) {
                Ok(key) => {
                    keys.insert(device.id.clone(), key);
                }
                Err(_) => {
                    tracing::warn!(target: LOG_TARGET, "device {} has no usable public key; it gets no key grant", device.id);
                    continue;
                }
            }
            recipients.push(device);
        }
        Ok(GrantPlan {
            recipients,
            keys,
            removed,
        })
    }

    /// Grants for every remaining active device, authenticated with this device's identity.
    async fn publish_grants(
        &self,
        context: &VaultContext,
        keyring: &VaultKeyring,
        removed_ids: &BTreeSet<String>,
    ) -> Result<(), DomainError> {
        let plan = self.plan_grants(context, removed_ids).await?;
        let removed: Vec<String> = plan.removed.iter().cloned().collect();
        let document = build_keys_message(self.crypto.as_ref(), &context.device, keyring, &plan.keys, &removed)?;
        self.transport
            .post_sync_document(&context.layout, SyncMessageKind::Keys, &document)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::test_support::{
        FakeVaultCrypto, LAYOUT_VAULT_ID, MemoryDevices, MemoryTransport, MemoryVault, StubAccount, layout,
    };
    use bento_domain::account::TelegramAuthorization;
    use bento_domain::devices::{DevicePlatform, DeviceRemovalState};
    use bento_domain::sync_codec::b64url_encode;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap()
    }

    fn device() -> Device {
        Device::new(
            "dev_0123456789abcdef0123456789abcdef",
            "Portátil",
            DevicePlatform::Linux,
            "",
            now(),
        )
    }

    fn authorization(hash: i64, model: &str, current: bool) -> TelegramAuthorization {
        TelegramAuthorization {
            hash,
            device_model: model.to_owned(),
            platform: "linux".to_owned(),
            app_name: "Bento".to_owned(),
            created_at: Some(now()),
            last_active_at: Some(now()),
            current,
        }
    }

    fn with_hash(value: i64) -> Device {
        Device {
            telegram_auth_hash: Some(value),
            ..device()
        }
    }

    #[test]
    fn device_model_uses_the_last_six_characters_of_the_device_id() {
        assert_eq!(telegram_device_model(&device().id), "Bento (abcdef)");
        assert_eq!(telegram_device_model("dev"), "Bento (dev)");
    }

    #[test]
    fn match_authorizations_by_hash_or_device_model() {
        let others = vec![
            authorization(0, "Bento (abcdef)", true),
            authorization(11, "Pixel 8", false),
            authorization(22, "Bento (abcdef)", false),
            authorization(33, "Bento (123456)", false),
        ];
        let hashes = |device: &Device, items: &[TelegramAuthorization]| -> Vec<i64> {
            match_authorizations(device, items)
                .iter()
                .map(|item| item.hash)
                .collect()
        };
        assert_eq!(hashes(&device(), &others), vec![22]);
        assert_eq!(hashes(&with_hash(11), &others), vec![11, 22]);
        assert!(hashes(&with_hash(0), &[authorization(0, "Bento (abcdef)", true)]).is_empty());
        assert!(hashes(&device(), &[authorization(44, "Bento (abcdef) extra", false)]).is_empty());
    }

    fn service(
        vault: Arc<MemoryVault>,
        account: Arc<StubAccount>,
        devices: Arc<MemoryDevices>,
        transport: Arc<MemoryTransport>,
    ) -> DeviceService {
        DeviceService::new(
            devices,
            vault,
            account,
            transport,
            Arc::new(FakeVaultCrypto),
            Some(Arc::new(now) as DeviceClock),
        )
    }

    #[tokio::test]
    async fn rotation_reports_an_incomplete_header_update_and_can_be_retried() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.fail_header_update(true);
        let other = crypto.generate_device_identity();
        let devices = Arc::new(MemoryDevices::default());
        devices
            .save(&Device::new(
                other.device_id.clone(),
                "Otro",
                DevicePlatform::Macos,
                b64url_encode(&other.public_key),
                now(),
            ))
            .await
            .unwrap();
        devices
            .save(&Device::new(
                "dev_broken",
                "Sin clave",
                DevicePlatform::Other,
                "??",
                now(),
            ))
            .await
            .unwrap();
        let account = Arc::new(StubAccount::new(true));
        account.set_authorizations(vec![authorization(55, &telegram_device_model(&other.device_id), false)]);
        let transport = Arc::new(MemoryTransport::default());
        let devices_service = service(
            Arc::clone(&vault),
            Arc::clone(&account),
            Arc::clone(&devices),
            Arc::clone(&transport),
        );

        assert_eq!(devices_service.removal_progress(), None);
        let incomplete = devices_service.remove(&other.device_id, &[]).await.unwrap_err();
        assert_eq!(incomplete.code, DEVICE_ROTATION_INCOMPLETE);
        let failed = devices_service.removal_progress().unwrap();
        assert_eq!(failed.device_id, other.device_id);
        assert_eq!(failed.state, DeviceRemovalState::Failed);
        assert_eq!(failed.step, DeviceRemovalStep::RecoveryKit, "it stopped at the header");
        assert_eq!(failed.error_code.as_deref(), Some(DEVICE_ROTATION_INCOMPLETE));
        assert_eq!(account.terminated(), vec![55]);
        assert_eq!(devices.item(&other.device_id).unwrap().removed_at, Some(now()));
        assert_eq!(vault.keyring().unwrap().current_epoch, 2);
        let keys_documents = transport.documents_of(SyncMessageKind::Keys);
        assert_eq!(keys_documents.len(), 1);
        let keys: Value = serde_json::from_slice(&keys_documents[0]).unwrap();
        let grants: Vec<&String> = keys["grants"].as_object().unwrap().keys().collect();
        assert_eq!(
            grants,
            vec![&vault.identity().device_id],
            "no grant for the removed or keyless device"
        );

        vault.fail_header_update(false);
        let retry = devices_service.remove(&other.device_id, &[]).await.unwrap();
        assert_eq!(retry.device.removed_at, Some(now()));
        assert!(!retry.recovery_code.is_empty());
        let done = devices_service.removal_progress().unwrap();
        assert_eq!((done.state, done.error_code), (DeviceRemovalState::Done, None));
        let header = vault.last_header().unwrap();
        assert_eq!(header.current_epoch, 3);
        assert!(header.mac.is_none());
    }

    /// Remembers what it was told, with the vault epoch at that moment, and always fails.
    struct FailingHook {
        vault: Arc<MemoryVault>,
        heard: parking_lot::Mutex<Vec<(String, i64)>>,
    }

    #[async_trait]
    impl DeviceRemovedPort for FailingHook {
        async fn device_removed(&self, device_id: &str) -> Result<(), DomainError> {
            let epoch = self.vault.keyring().unwrap().current_epoch;
            self.heard.lock().push((device_id.to_owned(), epoch));
            Err(DomainError::simple("internal_error", "database is locked"))
        }
    }

    #[tokio::test]
    async fn the_removed_hook_hears_of_every_device_after_the_keys_changed_and_cannot_fail_the_removal() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.fail_header_update(true);
        let (first, second) = (crypto.generate_device_identity(), crypto.generate_device_identity());
        let devices = Arc::new(MemoryDevices::default());
        for identity in [&first, &second] {
            let row = Device::new(
                identity.device_id.clone(),
                "Equipo",
                DevicePlatform::Linux,
                b64url_encode(&identity.public_key),
                now(),
            );
            devices.save(&row).await.unwrap();
        }
        let hook = Arc::new(FailingHook {
            vault: Arc::clone(&vault),
            heard: parking_lot::Mutex::new(Vec::new()),
        });
        let service = service(
            Arc::clone(&vault),
            Arc::new(StubAccount::new(true)),
            devices,
            Arc::new(MemoryTransport::default()),
        )
        .with_removed_hook(hook.clone());

        let incomplete = service.remove(&first.device_id, &[]).await.unwrap_err();
        assert_eq!(incomplete.code, DEVICE_ROTATION_INCOMPLETE);
        assert_eq!(*hook.heard.lock(), vec![(first.device_id.clone(), 2)]);

        vault.fail_header_update(false);
        service
            .remove(&first.device_id, std::slice::from_ref(&second.device_id))
            .await
            .expect("a failing hook does not fail the removal");
        assert_eq!(
            hook.heard.lock()[1..],
            [(first.device_id.clone(), 3), (second.device_id.clone(), 3)]
        );
    }

    async fn kit_service(
        vault: &Arc<MemoryVault>,
        other: &bento_domain::security::DeviceIdentity,
    ) -> (DeviceService, Arc<MemoryTransport>, Arc<FailingHook>) {
        let devices = Arc::new(MemoryDevices::default());
        let row = Device::new(
            other.device_id.clone(),
            "Equipo",
            DevicePlatform::Linux,
            b64url_encode(&other.public_key),
            now(),
        );
        devices.save(&row).await.unwrap();
        let transport = Arc::new(MemoryTransport::default());
        let hook = Arc::new(FailingHook {
            vault: Arc::clone(vault),
            heard: parking_lot::Mutex::new(Vec::new()),
        });
        let service = service(
            Arc::clone(vault),
            Arc::new(StubAccount::new(true)),
            devices,
            Arc::clone(&transport),
        )
        .with_removed_hook(hook.clone());
        (service, transport, hook)
    }

    #[tokio::test]
    async fn a_new_kit_rotates_the_vault_keys_for_every_device_and_rekeys_the_shared_spaces() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.pin_header();
        let before = vault.keyring().unwrap().current_epoch;
        let other = crypto.generate_device_identity();
        let (service, transport, hook) = kit_service(&vault, &other).await;

        let code = service
            .rotate_for_new_kit()
            .await
            .expect("a failing hook does not fail the kit");

        let keyring = vault.keyring().unwrap();
        assert_eq!(keyring.current_epoch, before + 1);
        let header = vault.last_header().unwrap();
        assert_eq!(header.current_epoch, keyring.current_epoch);
        let opened = crypto
            .unwrap_with_recovery(&header.recovery, &code, LAYOUT_VAULT_ID)
            .unwrap();
        assert_eq!(opened.current_epoch, keyring.current_epoch);
        let message: Value = serde_json::from_slice(&transport.documents_of(SyncMessageKind::Keys)[0]).unwrap();
        let mut grants: Vec<String> = message["grants"].as_object().unwrap().keys().cloned().collect();
        grants.sort();
        let mut expected = vec![vault.identity().device_id, other.device_id.clone()];
        expected.sort();
        assert_eq!(grants, expected, "every active device keeps access");
        assert!(
            message["removed_device_ids"]
                .as_array()
                .is_none_or(|items| items.is_empty())
        );
        let reason = format!("kit-e{}", keyring.current_epoch);
        assert_eq!(*hook.heard.lock(), vec![(reason, keyring.current_epoch)]);
        assert!(service.removal_progress().is_none(), "a new kit is not a removal");
    }

    #[tokio::test]
    async fn an_unpublished_kit_is_finished_by_the_next_one_without_rotating_again() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.pin_header();
        let before = vault.keyring().unwrap().current_epoch;
        let (service, transport, hook) = kit_service(&vault, &crypto.generate_device_identity()).await;
        vault.fail_header_update(true);

        let error = service.rotate_for_new_kit().await.unwrap_err();
        assert_eq!(error.code, "recovery_rotation_incomplete");
        assert_eq!(vault.keyring().unwrap().current_epoch, before + 1);
        assert_eq!(
            hook.heard.lock().len(),
            1,
            "the spaces follow keys that already changed"
        );

        vault.fail_header_update(false);
        let code = service.rotate_for_new_kit().await.unwrap();
        let keyring = vault.keyring().unwrap();
        assert_eq!(
            keyring.current_epoch,
            before + 1,
            "the keys of the unfinished kit are kept"
        );
        assert_eq!(transport.documents_of(SyncMessageKind::Keys).len(), 1);
        assert_eq!(hook.heard.lock().len(), 1);
        let header = vault.last_header().unwrap();
        assert_eq!(header.current_epoch, keyring.current_epoch);
        let opened = crypto
            .unwrap_with_recovery(&header.recovery, &code, LAYOUT_VAULT_ID)
            .unwrap();
        assert_eq!(opened.current_epoch, keyring.current_epoch);

        let next = service.rotate_for_new_kit().await.unwrap();
        assert_ne!(next, code);
        assert_eq!(vault.keyring().unwrap().current_epoch, before + 2);
    }

    #[tokio::test]
    async fn telegram_errors_do_not_block_removal_until_rotation() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.fail_header_update(true);
        let devices = Arc::new(MemoryDevices::default());
        devices.save(&device()).await.unwrap();
        let account = Arc::new(StubAccount::new(true));
        account.set_authorizations(vec![authorization(66, "Bento (abcdef)", false)]);
        account.fail_terminate("telegram_session_too_new");
        let error = service(
            vault,
            account,
            Arc::clone(&devices),
            Arc::new(MemoryTransport::default()),
        )
        .remove(&device().id, &[])
        .await
        .unwrap_err();
        assert_eq!(error.code, DEVICE_ROTATION_INCOMPLETE);
        assert_eq!(devices.item(&device().id).unwrap().removed_at, Some(now()));
    }

    #[tokio::test]
    async fn rotation_grants_list_every_removed_device() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        vault.fail_header_update(true);
        let (kept, removed, earlier) = (
            crypto.generate_device_identity(),
            crypto.generate_device_identity(),
            crypto.generate_device_identity(),
        );
        let devices = Arc::new(MemoryDevices::default());
        for (identity, removed_at) in [(&kept, None), (&removed, None), (&earlier, Some(now()))] {
            let row = Device {
                removed_at,
                ..Device::new(
                    identity.device_id.clone(),
                    "Equipo",
                    DevicePlatform::Linux,
                    b64url_encode(&identity.public_key),
                    now(),
                )
            };
            devices.save(&row).await.unwrap();
        }
        let transport = Arc::new(MemoryTransport::default());
        let error = service(
            Arc::clone(&vault),
            Arc::new(StubAccount::new(true)),
            devices,
            Arc::clone(&transport),
        )
        .remove(&removed.device_id, &[])
        .await
        .unwrap_err();
        assert_eq!(error.code, DEVICE_ROTATION_INCOMPLETE);
        let documents = transport.documents_of(SyncMessageKind::Keys);
        let message: Value = serde_json::from_slice(&documents[0]).unwrap();
        let mut grants: Vec<String> = message["grants"].as_object().unwrap().keys().cloned().collect();
        grants.sort();
        let mut expected = vec![vault.identity().device_id, kept.device_id.clone()];
        expected.sort();
        assert_eq!(grants, expected);
        let mut listed: Vec<String> = message["removed_device_ids"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        listed.sort();
        let mut removed_ids = vec![removed.device_id.clone(), earlier.device_id.clone()];
        removed_ids.sort();
        assert_eq!(listed, removed_ids);
    }

    #[tokio::test]
    async fn exclusions_must_be_other_registered_devices() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        let devices = Arc::new(MemoryDevices::default());
        devices.save(&device()).await.unwrap();
        let error = service(
            vault,
            Arc::new(StubAccount::new(true)),
            devices,
            Arc::new(MemoryTransport::default()),
        )
        .remove(&device().id, &["dev_unknown".to_owned()])
        .await
        .unwrap_err();
        assert_eq!(error.code, DEVICE_EXCLUSION_INVALID);
    }

    #[tokio::test]
    async fn rename_validates_and_refuses_removed_devices() {
        let crypto = FakeVaultCrypto;
        let vault = Arc::new(MemoryVault::new(Some(
            crypto.generate_keyring(LAYOUT_VAULT_ID).unwrap(),
        )));
        let devices = Arc::new(MemoryDevices::default());
        devices.save(&device()).await.unwrap();
        devices
            .save(&Device {
                removed_at: Some(now()),
                ..Device::new("dev_gone", "Viejo", DevicePlatform::Linux, "", now())
            })
            .await
            .unwrap();
        let devices_service = service(
            vault,
            Arc::new(StubAccount::new(true)),
            Arc::clone(&devices),
            Arc::new(MemoryTransport::default()),
        );
        let renamed = devices_service.rename(&device().id, "  Nuevo   nombre ").await.unwrap();
        assert_eq!(renamed.name, "Nuevo nombre");
        assert_eq!(
            devices_service.rename("dev_gone", "x").await.unwrap_err().code,
            DEVICE_REMOVED
        );
        assert_eq!(
            devices_service.rename("dev_missing", "x").await.unwrap_err().code,
            "device_not_found"
        );
        assert_eq!(
            devices_service.rename(&device().id, "").await.unwrap_err().code,
            "validation_failed"
        );
    }
}
