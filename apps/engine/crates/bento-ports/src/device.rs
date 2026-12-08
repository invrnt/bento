//! Port of `bento/ports/device.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Host-device capabilities: conditions, semantic notifications, and content imports (`api/android-endpoints.md`).
//!
//! Desktop/headless hosts use the permissive and no-op adapters in `adapters/device.rs`; Android uses the bridge
//! adapters in `adapters/android/`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::device::DeviceConditions;

/// Called (from any thread) whenever device conditions change.
pub type DeviceConditionsCallback = Arc<dyn Fn(DeviceConditions) + Send + Sync>;

/// Returned by `subscribe`; calling it removes the subscription (idempotent).
pub type Unsubscribe = Box<dyn Fn() + Send + Sync>;

pub trait DeviceConditionsPort: Send + Sync {
    fn snapshot(&self) -> DeviceConditions;

    /// Call `callback` (from any thread) whenever conditions change; returns an unsubscribe function.
    fn subscribe(&self, callback: DeviceConditionsCallback) -> Unsubscribe;
}

/// A semantic event (`transfer_progress`, `transfer_finished`, `attention`, `pairing_request`, `new_device`).
///
/// Payloads carry ids and numbers only, never user-facing strings: the host owns text and channels.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NotifierEvent {
    pub name: String,
    pub payload: Map<String, Value>,
}

impl NotifierEvent {
    pub fn new(name: impl Into<String>, payload: Map<String, Value>) -> Self {
        Self {
            name: name.into(),
            payload,
        }
    }
}

fn payload(entries: Vec<(&str, Value)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// Keyword arguments of [`transfer_progress`] that have defaults in Python (`0`, `0`, `False`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferProgressOptions {
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub paused: bool,
}

pub fn transfer_progress(kind: &str, done: i64, total: i64, options: TransferProgressOptions) -> NotifierEvent {
    NotifierEvent::new(
        "transfer_progress",
        payload(vec![
            ("kind", Value::from(kind)),
            ("done", Value::from(done)),
            ("total", Value::from(total)),
            ("bytes_done", Value::from(options.bytes_done)),
            ("bytes_total", Value::from(options.bytes_total)),
            ("paused", Value::from(options.paused)),
        ]),
    )
}

pub fn transfer_finished(kind: &str, count: i64, failed: i64) -> NotifierEvent {
    NotifierEvent::new(
        "transfer_finished",
        payload(vec![
            ("kind", Value::from(kind)),
            ("count", Value::from(count)),
            ("failed", Value::from(failed)),
        ]),
    )
}

pub fn attention(code: &str, count: i64) -> NotifierEvent {
    NotifierEvent::new(
        "attention",
        payload(vec![("code", Value::from(code)), ("count", Value::from(count))]),
    )
}

pub fn pairing_request(request_id: &str, device_name: &str, platform: &str) -> NotifierEvent {
    NotifierEvent::new(
        "pairing_request",
        payload(vec![
            ("request_id", Value::from(request_id)),
            ("device_name", Value::from(device_name)),
            ("platform", Value::from(platform)),
        ]),
    )
}

pub fn new_device(device_id: &str, name: &str) -> NotifierEvent {
    NotifierEvent::new(
        "new_device",
        payload(vec![("device_id", Value::from(device_id)), ("name", Value::from(name))]),
    )
}

pub trait NotifierPort: Send + Sync {
    /// Never blocks and never fails: notifications are best effort.
    fn emit(&self, event: NotifierEvent);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentDescription {
    pub display_name: String,
    pub mime_type: String,
    /// Python default: `None`.
    pub size_bytes: Option<i64>,
}

/// The handle is unknown, already adopted, or the host could not open its content.
///
/// Python `ContentHandleError(LookupError)`; the message is the bridge code (`io`, …) or a description.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ContentHandleError {
    pub message: String,
}

impl ContentHandleError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub trait ContentImportsPort: Send + Sync {
    /// Metadata of a registered content handle. Fails with `ContentHandleError` for unknown/consumed handles.
    fn describe(&self, handle: i64) -> Result<ContentDescription, ContentHandleError>;

    /// The detached file descriptor behind `handle` (one-time); the caller owns and closes it
    /// (raw fd as in Python; wrap it with `OwnedFd::from_raw_fd` on unix).
    fn adopt(&self, handle: i64) -> Result<i64, ContentHandleError>;
}

pub trait TimeZonePort: Send + Sync {
    /// The host's IANA zone id (`America/Bogota`), or None when it cannot be known.
    fn current_zone(&self) -> Option<String>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transfer_progress_payload_matches_python() {
        let event = transfer_progress(
            "upload",
            1,
            3,
            TransferProgressOptions {
                bytes_done: 10,
                bytes_total: 30,
                paused: false,
            },
        );
        assert_eq!(event.name, "transfer_progress");
        assert_eq!(
            Value::Object(event.payload),
            json!({"kind": "upload", "done": 1, "total": 3, "bytes_done": 10, "bytes_total": 30, "paused": false})
        );
    }

    #[test]
    fn other_events() {
        assert_eq!(
            Value::Object(transfer_finished("backup", 2, 1).payload),
            json!({"kind": "backup", "count": 2, "failed": 1})
        );
        assert_eq!(
            Value::Object(attention("x", 4).payload),
            json!({"code": "x", "count": 4})
        );
        assert_eq!(
            Value::Object(pairing_request("r", "Phone", "android").payload),
            json!({"request_id": "r", "device_name": "Phone", "platform": "android"})
        );
        let event = new_device("dev_1", "Laptop");
        assert_eq!(event.name, "new_device");
        assert_eq!(
            Value::Object(event.payload),
            json!({"device_id": "dev_1", "name": "Laptop"})
        );
    }
}
