//! Port of `bento/application/sync/status.py`.
//!
//! `SyncStatusProviderPort`: what the API reports from the state the worker's sync loop persisted.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::sync::{BootstrapProgress, MAX_CLOCK_SKEW_MS, SyncState, SyncStatus};
use bento_domain::sync_state::{
    BOOTSTRAP, CAPTURE, CLOCK_SKEW, DEVICE_REMOVED, LAST_PULL_AT, LAST_PUSH_AT, LOOP, SYNC_REQUESTED_AT,
};
use bento_ports::repositories::ClockPort;
use bento_ports::sync::SyncStatusProviderPort;

use crate::sync::ports::{SyncOutboxStorePort, SyncStateStorePort};
use crate::sync::state::{SyncStateValues, parse_timestamp};

pub const DEVICE_REMOVED_CODE: &str = "device_removed";
pub const CLOCK_SKEW_CODE: &str = "clock_skew";

/// Reads local state only (no Telegram calls), so the UI can poll it cheaply from the API.
pub struct SyncStatusService {
    enabled: bool,
    state: Arc<dyn SyncStateStorePort>,
    values: SyncStateValues,
    outbox: Arc<dyn SyncOutboxStorePort>,
    clock: Arc<dyn ClockPort>,
}

impl SyncStatusService {
    pub fn new(
        enabled: bool,
        state: Arc<dyn SyncStateStorePort>,
        outbox: Arc<dyn SyncOutboxStorePort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            enabled,
            values: SyncStateValues::new(state.clone()),
            state,
            outbox,
            clock,
        }
    }

    pub async fn status(&self) -> Result<SyncStatus, DomainError> {
        if !self.enabled {
            return Ok(disabled_status());
        }
        let loop_value = match self.values.get_json(LOOP).await? {
            Some(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        let attached = self.state.get_value(CAPTURE).await?.is_some();
        let mut state = loop_state(
            loop_value.get("state"),
            if attached { SyncState::Idle } else { SyncState::Disabled },
        );
        let bootstrap = bootstrap(self.values.get_json(BOOTSTRAP).await?.as_ref());
        if bootstrap.is_some() && matches!(state, SyncState::Idle | SyncState::Syncing) {
            state = SyncState::Bootstrapping;
        }
        let waiting_until = if state == SyncState::Waiting {
            parse_timestamp(loop_value.get("waiting_until").and_then(Value::as_str))
        } else {
            None
        };
        let error = loop_value.get("error").and_then(Value::as_object);
        if self.state.get_value(DEVICE_REMOVED).await?.is_some() {
            // Another device rotated the vault keys without this one: nothing syncs until it joins again.
            return Ok(SyncStatus {
                state: SyncState::Paused,
                pending_ops: self.outbox.backlog(0).await?.count,
                last_push_at: self.values.get_datetime(LAST_PUSH_AT).await?,
                last_pull_at: self.values.get_datetime(LAST_PULL_AT).await?,
                bootstrap: None,
                waiting_until: None,
                error_code: Some(DEVICE_REMOVED_CODE.to_string()),
                clock_skew_ms: None,
            });
        }
        let skew = clock_skew(self.values.get_json(CLOCK_SKEW).await?.as_ref());
        let code = error.and_then(|error| error.get("code")).and_then(python_truthy_str);
        Ok(SyncStatus {
            state,
            pending_ops: self.outbox.backlog(0).await?.count,
            last_push_at: self.values.get_datetime(LAST_PUSH_AT).await?,
            last_pull_at: self.values.get_datetime(LAST_PULL_AT).await?,
            bootstrap,
            waiting_until,
            // Sync keeps running with a skewed clock; a failure of the loop itself is reported first.
            error_code: code.or_else(|| skew.map(|_| CLOCK_SKEW_CODE.to_string())),
            clock_skew_ms: skew,
        })
    }

    pub async fn request_sync(&self) -> Result<(), DomainError> {
        if self.enabled {
            self.values.set_datetime(SYNC_REQUESTED_AT, self.clock.now()).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl SyncStatusProviderPort for SyncStatusService {
    async fn status(&self) -> Result<SyncStatus, DomainError> {
        SyncStatusService::status(self).await
    }

    async fn request_sync(&self) -> Result<(), DomainError> {
        SyncStatusService::request_sync(self).await
    }
}

fn disabled_status() -> SyncStatus {
    SyncStatus {
        state: SyncState::Disabled,
        pending_ops: 0,
        last_push_at: None,
        last_pull_at: None,
        bootstrap: None,
        waiting_until: None,
        error_code: None,
        clock_skew_ms: None,
    }
}

/// `str(value)` of a truthy JSON value (Python `str(error["code"]) if error.get("code")`).
fn python_truthy_str(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) if number.as_f64() == Some(0.0) => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(map) if map.is_empty() => None,
        Value::Bool(true) => Some("True".to_string()),
        other => Some(other.to_string()),
    }
}

fn loop_state(value: Option<&Value>, default: SyncState) -> SyncState {
    match value {
        None | Some(Value::Null) => default,
        Some(Value::String(text)) => text.parse().unwrap_or(default),
        Some(_) => default,
    }
}

fn clock_skew(value: Option<&Value>) -> Option<i64> {
    let skew = value?.as_object()?.get("skew_ms")?;
    // JSON booleans are not ints here (Python excludes `bool` explicitly), and floats are not ints.
    let skew = skew.as_i64()?;
    if skew.abs() <= MAX_CLOCK_SKEW_MS {
        return None;
    }
    Some(skew)
}

/// Python `int(value)` for JSON values: ints, floats (truncated), numeric strings, booleans.
pub(crate) fn json_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(text) => crate::sync::state::parse_python_int(text),
        _ => None,
    }
}

fn bootstrap(value: Option<&Value>) -> Option<BootstrapProgress> {
    let map = value?.as_object()?;
    let done = json_int(map.get("done")?)?;
    let total = json_int(map.get("total")?)?;
    Some(BootstrapProgress {
        done: done.max(0),
        total: total.max(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::{FixedClock, MemoryOutbox, MemorySyncState, at, json_text};
    use chrono::TimeZone;
    use chrono::Utc;
    use serde_json::json;

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 5, 1, 9, 0, 0).unwrap()
    }

    async fn status_of(state: &Arc<MemorySyncState>, enabled: bool, pending: i64) -> SyncStatus {
        let outbox = MemoryOutbox::with_count(pending);
        SyncStatusService::new(enabled, state.clone(), outbox, Arc::new(FixedClock(now())))
            .status()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn status_is_disabled_for_local_storage_and_idle_once_attached() {
        let state = MemorySyncState::new();
        assert_eq!(status_of(&state, false, 0).await.state, SyncState::Disabled);
        // The worker never attached a vault.
        assert_eq!(status_of(&state, true, 0).await.state, SyncState::Disabled);
        state.put(
            "capture",
            &json_text(&json!({"vault_id": "vlt_1", "device_id": "dev_a"})),
        );
        assert_eq!(status_of(&state, true, 3).await.state, SyncState::Idle);
        assert_eq!(status_of(&state, true, 3).await.pending_ops, 3);
    }

    #[tokio::test]
    async fn status_reports_bootstrap_progress_waiting_and_errors() {
        let state = MemorySyncState::new();
        state.put(
            "capture",
            &json_text(&json!({"vault_id": "vlt_1", "device_id": "dev_a"})),
        );
        state.put(
            "loop",
            &json_text(&json!({"state": "syncing", "waiting_until": null, "error": null})),
        );
        state.put("bootstrap", &json_text(&json!({"done": 40, "total": 100})));
        state.put("last_pull_at", "2026-05-01T09:00:00+00:00");
        let status = status_of(&state, true, 0).await;
        assert_eq!(status.state, SyncState::Bootstrapping);
        assert_eq!(status.bootstrap, Some(BootstrapProgress { done: 40, total: 100 }));
        assert_eq!(status.last_pull_at, Some(now()));

        state.put(
            "loop",
            &json_text(&json!({
                "state": "waiting",
                "waiting_until": "2026-05-01T09:05:00+00:00",
                "error": {"code": "telegram_flood_wait", "message": "x"},
            })),
        );
        let status = status_of(&state, true, 0).await;
        assert_eq!(status.state, SyncState::Waiting);
        assert_eq!(status.waiting_until, Some(at(2026, 5, 1, 9, 5, 0)));
        assert_eq!(status.error_code.as_deref(), Some("telegram_flood_wait"));
    }

    #[tokio::test]
    async fn request_sync_writes_the_cross_process_marker_only_when_enabled() {
        let state = MemorySyncState::new();
        let clock = Arc::new(FixedClock(now()));
        SyncStatusService::new(false, state.clone(), MemoryOutbox::with_count(0), clock.clone())
            .request_sync()
            .await
            .unwrap();
        assert_eq!(state.value("sync_requested_at"), None);
        SyncStatusService::new(true, state.clone(), MemoryOutbox::with_count(0), clock)
            .request_sync()
            .await
            .unwrap();
        assert_eq!(
            state.value("sync_requested_at").as_deref(),
            Some("2026-05-01T09:00:00+00:00")
        );
    }

    #[tokio::test]
    async fn status_reports_a_skewed_clock_after_any_loop_failure() {
        let state = MemorySyncState::new();
        state.put(
            "capture",
            &json_text(&json!({"vault_id": "vlt_1", "device_id": "dev_a"})),
        );
        state.put(
            "clock_skew",
            &json_text(&json!({"skew_ms": 3_600_000, "message_id": 9, "at": "2026-05-01T09:00:00+00:00"})),
        );
        let status = status_of(&state, true, 0).await;
        assert_eq!(status.state, SyncState::Idle, "sync keeps running with a skewed clock");
        assert_eq!(status.error_code.as_deref(), Some("clock_skew"));
        assert_eq!(status.clock_skew_ms, Some(3_600_000));

        state.put(
            "loop",
            &json_text(&json!({
                "state": "offline", "waiting_until": null, "error": {"code": "telegram_network", "message": "x"}
            })),
        );
        let status = status_of(&state, true, 0).await;
        assert_eq!(status.error_code.as_deref(), Some("telegram_network"));
        assert_eq!(status.clock_skew_ms, Some(3_600_000));

        state.remove("loop");
        for stored in [
            json!({"skew_ms": 120_000}),
            json!({"skew_ms": "soon"}),
            json!({"skew_ms": true}),
            json!([]),
        ] {
            state.put("clock_skew", &json_text(&stored));
            let status = status_of(&state, true, 0).await;
            assert_eq!(status.error_code, None);
            assert_eq!(status.clock_skew_ms, None);
        }
    }

    #[tokio::test]
    async fn a_removed_device_is_paused() {
        let state = MemorySyncState::new();
        state.put(
            "capture",
            &json_text(&json!({"vault_id": "vlt_1", "device_id": "dev_a"})),
        );
        state.put("device_removed", &json_text(&json!({"device_id": "dev_a"})));
        let status = status_of(&state, true, 2).await;
        assert_eq!(status.state, SyncState::Paused);
        assert_eq!(status.error_code.as_deref(), Some(DEVICE_REMOVED_CODE));
        assert_eq!(status.pending_ops, 2);
    }
}
