use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

crate::str_enum! {
    pub enum DevicePlatform {
        Linux = "linux",
        Macos = "macos",
        Windows = "windows",
        Android = "android",
        Ios = "ios",
        Other = "other",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub public_key: String,
    pub added_at: DateTime<Utc>,
    #[serde(default)]
    pub telegram_auth_hash: Option<i64>,
    #[serde(default)]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub removed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub current: bool,
    /// Device-local: the device whose sync data first introduced this row here; None when added on this device.
    #[serde(default)]
    pub introduced_by: Option<String>,
    #[serde(default)]
    pub first_seen_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub reviewed_at: Option<DateTime<Utc>>,
}

impl Device {
    /// A device with every optional field at its default.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        platform: DevicePlatform,
        public_key: impl Into<String>,
        added_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            platform,
            public_key: public_key.into(),
            added_at,
            telegram_auth_hash: None,
            last_seen_at: None,
            removed_at: None,
            current: false,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        }
    }

    pub fn active(&self) -> bool {
        self.removed_at.is_none()
    }

    /// An active device this device first learned about through sync and the person has not acknowledged.
    pub fn needs_review(&self) -> bool {
        self.active() && !self.current && self.introduced_by.is_some() && self.reviewed_at.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRemoval {
    pub device: Device,
    pub telegram_session_closed: bool,
    pub recovery_code: String,
    /// Devices the person chose to leave out of the new keys; they are removed too.
    #[serde(default)]
    pub excluded: Vec<Device>,
}

crate::str_enum! {
    /// Steps of a device removal, in order. The Telegram session of the removed device is closed alongside them.
    pub enum DeviceRemovalStep {
        /// Verify the current header and derive the next key epoch.
        Keys = "keys",
        /// Post the new keys for every device that keeps access (`.bkeys`).
        Grants = "grants",
        /// Wrap the new keys with a new recovery code and publish the new header.
        RecoveryKit = "recovery_kit",
    }
}

crate::str_enum! {
    pub enum DeviceRemovalState {
        Running = "running",
        Done = "done",
        Failed = "failed",
    }
}

/// The last device removal of this process, step by step (also while it runs). It never carries the recovery code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRemovalProgress {
    pub device_id: String,
    pub state: DeviceRemovalState,
    pub step: DeviceRemovalStep,
    pub started_at: DateTime<Utc>,
    pub error_code: Option<String>,
}

impl DeviceRemovalProgress {
    pub fn started(device_id: impl Into<String>, at: DateTime<Utc>) -> Self {
        Self {
            device_id: device_id.into(),
            state: DeviceRemovalState::Running,
            step: DeviceRemovalStep::Keys,
            started_at: at,
            error_code: None,
        }
    }

    pub fn at(&self, step: DeviceRemovalStep) -> Self {
        Self { step, ..self.clone() }
    }

    pub fn finished(&self) -> Self {
        Self {
            state: DeviceRemovalState::Done,
            ..self.clone()
        }
    }

    pub fn failed(&self, error_code: impl Into<String>) -> Self {
        Self {
            state: DeviceRemovalState::Failed,
            error_code: Some(error_code.into()),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_review_only_for_active_foreign_unreviewed_devices() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).unwrap();
        let mut device = Device::new("d1", "Phone", DevicePlatform::Android, "pk", at);
        assert!(device.active() && !device.needs_review());
        device.introduced_by = Some("d2".into());
        assert!(device.needs_review());
        device.reviewed_at = Some(at);
        assert!(!device.needs_review());
        device.reviewed_at = None;
        device.current = true;
        assert!(!device.needs_review());
        device.current = false;
        device.removed_at = Some(at);
        assert!(!device.active() && !device.needs_review());
    }
}
