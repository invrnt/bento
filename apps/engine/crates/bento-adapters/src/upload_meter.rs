//! Bytes of the remote uploads being sent right now, in this process, and how fast they go.
//!
//! A blob part only shows up in `upload_sessions.completed_parts` once Telegram confirmed all of it, so a 100 MB
//! video would read as 0 % until its last byte. The Telegram adapter feeds this meter as parts go out and the
//! activity source adds it to the confirmed bytes. Only same-process readers see it (Android runs API and worker in
//! one process; the Rust engine runs both everywhere).

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use once_cell::sync::Lazy;
use parking_lot::Mutex;

/// Live speed = bytes handed to Telegram over the last this many seconds.
pub const RATE_WINDOW_SECONDS: f64 = 10.0;
pub const MIN_RATE_SPAN_SECONDS: f64 = 1.0;

static MONOTONIC_START: Lazy<Instant> = Lazy::new(Instant::now);

/// Seconds on a clock that never goes back.
fn monotonic() -> f64 {
    MONOTONIC_START.elapsed().as_secs_f64()
}

#[derive(Debug, Default)]
struct MeterState {
    next_id: i64,
    sending: HashMap<i64, i64>,
    samples: VecDeque<(f64, i64)>,
    active_since: Option<f64>,
    /// Last time an upload started, sent bytes or finished: what "still moving" means for the stall check.
    last_progress: Option<f64>,
    used: bool,
}

impl MeterState {
    fn prune(&mut self, now: f64) {
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| *at < now - RATE_WINDOW_SECONDS)
        {
            self.samples.pop_front();
        }
    }
}

#[derive(Debug, Default)]
pub struct UploadMeter {
    state: Mutex<MeterState>,
}

impl UploadMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an upload; `now` defaults to the monotonic clock. Returns its token.
    pub fn start(&self, now: Option<f64>) -> i64 {
        let at = now.unwrap_or_else(monotonic);
        let mut state = self.state.lock();
        state.prune(at);
        if state.sending.is_empty() && state.samples.is_empty() {
            state.active_since = Some(at); // a fresh burst: do not average it over an idle window
        }
        state.used = true;
        state.last_progress = Some(at);
        state.next_id += 1;
        let token = state.next_id;
        state.sending.insert(token, 0);
        token
    }

    pub fn add(&self, token: i64, size_bytes: i64, now: Option<f64>) {
        let at = now.unwrap_or_else(monotonic);
        let mut state = self.state.lock();
        if size_bytes > 0 {
            if let Some(sent) = state.sending.get_mut(&token) {
                *sent += size_bytes;
                state.samples.push_back((at, size_bytes));
                state.last_progress = Some(at);
                state.prune(at);
            }
        }
    }

    pub fn finish(&self, token: i64) {
        self.finish_at(token, None);
    }

    fn finish_at(&self, token: i64, now: Option<f64>) {
        let mut state = self.state.lock();
        if state.sending.remove(&token).is_some() {
            state.last_progress = Some(now.unwrap_or_else(monotonic));
        }
    }

    pub fn sending_bytes(&self) -> i64 {
        self.state.lock().sending.values().sum()
    }

    /// Bytes per second sent over the last [`RATE_WINDOW_SECONDS`]; `None` when this process never uploaded.
    /// 0 means uploads exist but nothing moved lately.
    pub fn bytes_per_second(&self, now: Option<f64>) -> Option<i64> {
        let at = now.unwrap_or_else(monotonic);
        let mut state = self.state.lock();
        if !state.used {
            return None;
        }
        state.prune(at);
        let sent: i64 = state.samples.iter().map(|(_, size)| size).sum();
        if sent == 0 {
            return Some(0);
        }
        let since = state.active_since.unwrap_or(at - RATE_WINDOW_SECONDS);
        let span = RATE_WINDOW_SECONDS.min(MIN_RATE_SPAN_SECONDS.max(at - since));
        Some((sent as f64 / span) as i64)
    }

    /// Whole seconds since an upload last started, sent bytes or finished; `None` when this process never uploaded.
    /// The UI reads a long value while uploads are pending as "stuck" (encrypting a big file sends nothing for a bit).
    pub fn seconds_since_progress(&self, now: Option<f64>) -> Option<i64> {
        let at = now.unwrap_or_else(monotonic);
        let last = self.state.lock().last_progress?;
        Some((at - last).max(0.0) as i64)
    }
}

static METER: Lazy<UploadMeter> = Lazy::new(UploadMeter::new);

/// The process-wide meter behind the free functions below.
pub fn meter() -> &'static UploadMeter {
    &METER
}

pub fn start() -> i64 {
    METER.start(None)
}

pub fn add(token: i64, size_bytes: i64) {
    METER.add(token, size_bytes, None);
}

pub fn finish(token: i64) {
    METER.finish(token);
}

pub fn sending_bytes() -> i64 {
    METER.sending_bytes()
}

pub fn bytes_per_second() -> Option<i64> {
    METER.bytes_per_second(None)
}

pub fn seconds_since_progress() -> Option<i64> {
    METER.seconds_since_progress(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_sums_uploads_in_flight_and_forgets_finished_ones() {
        // A private meter: the process-wide one is shared with other tests running in parallel.
        let meter = UploadMeter::new();
        let (first, second) = (meter.start(None), meter.start(None));
        meter.add(first, 100, None);
        meter.add(second, 50, None);
        meter.add(second, -5, None); // ignored
        assert_eq!(meter.sending_bytes(), 150);
        meter.finish(first);
        meter.add(first, 999, None); // late progress of a finished upload
        assert_eq!(meter.sending_bytes(), 50);
        meter.finish(second);
        assert_eq!(meter.sending_bytes(), 0);
    }

    #[test]
    fn module_functions_use_one_meter() {
        let token = start();
        add(token, 10);
        assert!(sending_bytes() >= 10);
        assert!(bytes_per_second().is_some());
        finish(token);
    }

    #[test]
    fn speed_is_unknown_until_this_process_uploads() {
        assert_eq!(UploadMeter::new().bytes_per_second(Some(100.0)), None);
    }

    #[test]
    fn speed_averages_a_fresh_burst_over_its_own_age_then_the_window() {
        let meter = UploadMeter::new();
        let token = meter.start(Some(100.0));
        meter.add(token, 1_000_000, Some(100.5));
        meter.add(token, 1_000_000, Some(102.0));
        assert_eq!(meter.bytes_per_second(Some(102.0)), Some(1_000_000)); // 2 MB in the 2 s since the burst began
        for second in 103..113 {
            meter.add(token, 500_000, Some(second as f64));
        }
        // The first two samples fell out of the 10 s window: ten 0.5 MB parts over 10 s.
        assert_eq!(meter.bytes_per_second(Some(112.6)), Some(500_000));
    }

    #[test]
    fn speed_drops_to_zero_when_nothing_moves() {
        let meter = UploadMeter::new();
        let token = meter.start(Some(0.0));
        meter.add(token, 4096, Some(1.0));
        meter.finish(token);
        assert_eq!(meter.bytes_per_second(Some(5.0)), Some(4096 / 5));
        assert_eq!(meter.bytes_per_second(Some(30.0)), Some(0));
        meter.add(token, 999, Some(31.0)); // late progress of a finished upload is not speed
        assert_eq!(meter.bytes_per_second(Some(31.0)), Some(0));
    }

    #[test]
    fn seconds_since_progress_counts_from_the_last_start_byte_or_finish() {
        let meter = UploadMeter::new();
        assert_eq!(meter.seconds_since_progress(Some(10.0)), None);
        let token = meter.start(Some(10.0));
        assert_eq!(meter.seconds_since_progress(Some(15.5)), Some(5));
        meter.add(token, 100, Some(20.0));
        assert_eq!(meter.seconds_since_progress(Some(80.0)), Some(60));
        meter.finish_at(token, Some(90.0));
        assert_eq!(meter.seconds_since_progress(Some(300.0)), Some(210));
        meter.add(token, 100, Some(301.0)); // late progress of a finished upload does not count
        assert_eq!(meter.seconds_since_progress(Some(301.0)), Some(211));
    }
}
