//! Port of `bento/adapters/device.py`.
//!
//! Desktop/headless device adapters: permissive conditions, no-op notifier, no content imports.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use once_cell::sync::Lazy;
use parking_lot::Mutex;

use bento_domain::device::{DeviceConditions, PERMISSIVE_CONDITIONS};
use bento_ports::device::{
    ContentDescription, ContentHandleError, ContentImportsPort, DeviceConditionsCallback, DeviceConditionsPort,
    NotifierEvent, NotifierPort, Unsubscribe,
};

/// Always online, unmetered, and charging: no job is ever deferred.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissiveDeviceConditions;

impl DeviceConditionsPort for PermissiveDeviceConditions {
    fn snapshot(&self) -> DeviceConditions {
        PERMISSIVE_CONDITIONS
    }

    fn subscribe(&self, _callback: DeviceConditionsCallback) -> Unsubscribe {
        Box::new(|| {})
    }
}

/// Nothing listens: callers may skip work done only to notify (`delivers` is false).
#[derive(Debug, Clone, Copy, Default)]
pub struct NullNotifier;

impl NullNotifier {
    /// Python class attribute `NullNotifier.delivers`.
    pub const DELIVERS: bool = false;

    pub fn delivers(&self) -> bool {
        Self::DELIVERS
    }
}

impl NotifierPort for NullNotifier {
    fn emit(&self, _event: NotifierEvent) {}
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableContentImports;

const CONTENT_IMPORTS_UNAVAILABLE: &str = "Content imports are not available on this host";

impl ContentImportsPort for UnavailableContentImports {
    fn describe(&self, _handle: i64) -> Result<ContentDescription, ContentHandleError> {
        Err(ContentHandleError::new(CONTENT_IMPORTS_UNAVAILABLE))
    }

    fn adopt(&self, _handle: i64) -> Result<i64, ContentHandleError> {
        Err(ContentHandleError::new(CONTENT_IMPORTS_UNAVAILABLE))
    }
}

/// Monotonic seconds (Python `time.monotonic`), the default clock of [`RateLimitedNotifier`].
pub type MonotonicClock = Arc<dyn Fn() -> f64 + Send + Sync>;

static MONOTONIC_START: Lazy<Instant> = Lazy::new(Instant::now);

fn monotonic() -> f64 {
    MONOTONIC_START.elapsed().as_secs_f64()
}

#[derive(Default)]
struct RateState {
    last_sent: HashMap<String, f64>,
    /// Pending progress per kind, in insertion order (Python dict order).
    pending: Vec<(String, NotifierEvent)>,
}

impl RateState {
    fn take_pending(&mut self, kind: &str) -> Option<NotifierEvent> {
        let index = self.pending.iter().position(|(pending, _)| pending == kind)?;
        Some(self.pending.remove(index).1)
    }

    fn set_pending(&mut self, kind: String, event: NotifierEvent) {
        match self.pending.iter_mut().find(|(pending, _)| *pending == kind) {
            Some(slot) => slot.1 = event,
            None => self.pending.push((kind, event)),
        }
    }
}

/// Coalesces `transfer_progress` per transfer kind to at most one event per `interval` seconds.
///
/// The latest progress inside a window is kept and sent when the window closes on the next emit or `flush`;
/// every other event (and the closing `transfer_finished`) is delivered immediately, after any pending progress
/// of the same kind. The wrapped notifier is infallible by contract (`NotifierPort::emit` never fails).
pub struct RateLimitedNotifier {
    inner: Arc<dyn NotifierPort>,
    interval: f64,
    clock: MonotonicClock,
    state: Mutex<RateState>,
}

impl RateLimitedNotifier {
    /// Python `RateLimitedNotifier(inner, interval=interval)` with the monotonic clock.
    pub fn new(inner: Arc<dyn NotifierPort>, interval: f64) -> Self {
        Self::with_clock(inner, interval, Arc::new(monotonic))
    }

    pub fn with_clock(inner: Arc<dyn NotifierPort>, interval: f64, clock: MonotonicClock) -> Self {
        Self {
            inner,
            interval,
            clock,
            state: Mutex::new(RateState::default()),
        }
    }

    /// Send pending progress whose window has closed.
    pub fn flush(&self) {
        let to_send = {
            let mut state = self.state.lock();
            let now = (self.clock)();
            let interval = self.interval;
            let ready: Vec<String> = state
                .pending
                .iter()
                .filter(|(kind, _)| state.last_sent.get(kind).is_none_or(|last| now - last >= interval))
                .map(|(kind, _)| kind.clone())
                .collect();
            let mut to_send = Vec::with_capacity(ready.len());
            for kind in ready {
                if let Some(event) = state.take_pending(&kind) {
                    to_send.push(event);
                }
                state.last_sent.insert(kind, now);
            }
            to_send
        };
        self.deliver(to_send);
    }

    fn deliver(&self, events: Vec<NotifierEvent>) {
        for event in events {
            self.inner.emit(event);
        }
    }
}

fn kind_of(event: &NotifierEvent) -> String {
    match event.payload.get("kind") {
        None => String::new(),
        Some(serde_json::Value::String(kind)) => kind.clone(),
        Some(other) => other.to_string(),
    }
}

impl NotifierPort for RateLimitedNotifier {
    fn emit(&self, event: NotifierEvent) {
        let mut to_send = Vec::new();
        {
            let mut state = self.state.lock();
            let now = (self.clock)();
            if event.name == "transfer_progress" {
                let kind = kind_of(&event);
                if let Some(last) = state.last_sent.get(&kind) {
                    if now - last < self.interval {
                        state.set_pending(kind, event);
                        return;
                    }
                }
                state.take_pending(&kind);
                state.last_sent.insert(kind, now);
                to_send.push(event);
            } else {
                let kind = if event.name == "transfer_finished" {
                    kind_of(&event)
                } else {
                    String::new()
                };
                if !kind.is_empty() {
                    if let Some(pending) = state.take_pending(&kind) {
                        to_send.push(pending);
                    }
                    state.last_sent.remove(&kind);
                }
                to_send.push(event);
            }
        }
        self.deliver(to_send);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_ports::device::{TransferProgressOptions, transfer_finished, transfer_progress};

    #[derive(Default)]
    struct Recording(Mutex<Vec<NotifierEvent>>);

    impl NotifierPort for Recording {
        fn emit(&self, event: NotifierEvent) {
            self.0.lock().push(event);
        }
    }

    fn progress(kind: &str, done: i64, total: i64) -> NotifierEvent {
        transfer_progress(kind, done, total, TransferProgressOptions::default())
    }

    #[test]
    fn notifier_rate_limits_progress_to_one_hertz_and_flushes_the_latest() {
        let bridge = Arc::new(Recording::default());
        let now = Arc::new(Mutex::new(0.0_f64));
        let clock_now = now.clone();
        let notifier = RateLimitedNotifier::with_clock(bridge.clone(), 1.0, Arc::new(move || *clock_now.lock()));
        let dones = |events: &[NotifierEvent]| -> Vec<Option<i64>> {
            events
                .iter()
                .map(|event| event.payload.get("done").and_then(|value| value.as_i64()))
                .collect()
        };
        for done in 1..6 {
            notifier.emit(progress("backup", done, 10));
            *now.lock() += 0.1;
        }
        assert_eq!(dones(&bridge.0.lock()), vec![Some(1)]);
        *now.lock() = 1.2;
        notifier.flush();
        assert_eq!(dones(&bridge.0.lock()), vec![Some(1), Some(5)]);
        notifier.emit(progress("upload", 1, 2)); // other kinds are independent
        notifier.emit(progress("backup", 6, 10)); // inside the window: pending
        notifier.emit(transfer_finished("backup", 10, 0)); // flushes pending progress first
        let events = bridge.0.lock();
        let tail: Vec<(String, Option<i64>)> = events[2..]
            .iter()
            .map(|event| {
                (
                    event.name.clone(),
                    event.payload.get("done").and_then(|value| value.as_i64()),
                )
            })
            .collect();
        assert_eq!(
            tail,
            vec![
                ("transfer_progress".to_string(), Some(1)),
                ("transfer_progress".to_string(), Some(6)),
                ("transfer_finished".to_string(), None),
            ]
        );
    }

    #[test]
    fn host_defaults_are_permissive_and_silent() {
        assert_eq!(PermissiveDeviceConditions.snapshot(), PERMISSIVE_CONDITIONS);
        let unsubscribe = PermissiveDeviceConditions.subscribe(Arc::new(|_| {}));
        unsubscribe();
        assert!(!NullNotifier.delivers());
        NullNotifier.emit(transfer_finished("import", 1, 0));
    }

    #[test]
    fn content_imports_are_unavailable() {
        assert!(UnavailableContentImports.describe(1).is_err());
        assert!(UnavailableContentImports.adopt(1).is_err());
    }
}
