//! Notices a Telegram connection that died without a word.
//!
//! After the computer sleeps, or changes network, the old TCP connection can stay "established" while nothing gets
//! through. grammers sends keepalive pings but never checks that they are answered, so every request on that
//! connection waits until the system gives up on it (about 15 minutes on Linux). [`Traffic`] records which datacenters
//! owe an answer, and [`overslept`] tells that the computer was asleep; the client's watchdog acts on both.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tokio::time::Instant;

/// A wait that took this much longer than asked means the computer was asleep.
const SLEEP_SLACK: Duration = Duration::from_secs(20);
/// A ping gets at most `ping × 2^MAX_DOUBLINGS`, so a slow link that is only busy is not dropped again and again.
const MAX_DOUBLINGS: u32 = 3;

#[derive(Clone, Copy, Debug)]
pub(super) struct Timing {
    /// How often the watchdog looks.
    pub tick: Duration,
    /// How long a datacenter may owe an answer before it is pinged.
    pub quiet: Duration,
    /// How long the ping may take, the first time.
    pub ping: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            quiet: Duration::from_secs(15),
            ping: Duration::from_secs(30),
        }
    }
}

impl Timing {
    /// The ping's limit after `drops` connections in a row were dropped without an answer in between.
    pub fn ping_limit(&self, drops: u32) -> Duration {
        self.ping * 2u32.pow(drops.min(MAX_DOUBLINGS))
    }
}

/// Whether a wait of `expected` that began at `started` (wall clock) spans a sleep of the computer. The wall clock is
/// what every system keeps counting while it sleeps.
pub(super) fn overslept(started: SystemTime, now: SystemTime, expected: Duration) -> bool {
    now.duration_since(started)
        .is_ok_and(|elapsed| elapsed > expected + SLEEP_SLACK)
}

#[derive(Default)]
struct DcTraffic {
    in_flight: usize,
    /// When the datacenter began to owe an answer. A request that was given up on does not clear it.
    waiting_since: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Traffic(parking_lot::Mutex<HashMap<i32, DcTraffic>>);

impl Traffic {
    pub fn start(self: &Arc<Self>, dc_id: i32) -> InFlight {
        let mut dcs = self.0.lock();
        let dc = dcs.entry(dc_id).or_default();
        dc.in_flight += 1;
        dc.waiting_since.get_or_insert_with(Instant::now);
        InFlight {
            traffic: Arc::clone(self),
            dc_id,
        }
    }

    /// The datacenter answered something: what is still in flight waits from now.
    pub fn answered(&self, dc_id: i32) {
        if let Some(dc) = self.0.lock().get_mut(&dc_id) {
            dc.waiting_since = (dc.in_flight > 0).then(Instant::now);
        }
    }

    /// The connections are gone; nobody owes an answer on them.
    pub fn forget(&self) {
        for dc in self.0.lock().values_mut() {
            dc.waiting_since = None;
        }
    }

    /// The datacenter that has owed an answer the longest, if that is at least `quiet`.
    pub fn quiet_for(&self, quiet: Duration) -> Option<(i32, Instant)> {
        self.0
            .lock()
            .iter()
            .filter_map(|(dc_id, dc)| dc.waiting_since.map(|since| (*dc_id, since)))
            .filter(|(_, since)| since.elapsed() >= quiet)
            .min_by_key(|(_, since)| *since)
    }

    /// Whether the datacenter has answered nothing since `since`.
    pub fn still_waiting(&self, dc_id: i32, since: Instant) -> bool {
        self.0.lock().get(&dc_id).and_then(|dc| dc.waiting_since) == Some(since)
    }
}

/// One request on its way; dropping it (answered, failed or given up on) takes it off the count.
pub(super) struct InFlight {
    traffic: Arc<Traffic>,
    dc_id: i32,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Some(dc) = self.traffic.0.lock().get_mut(&self.dc_id) {
            dc.in_flight = dc.in_flight.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_overrun_is_a_sleep() {
        let started = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let tick = Duration::from_secs(5);
        assert!(!overslept(started, started + Duration::from_secs(5), tick));
        assert!(!overslept(started, started + Duration::from_secs(20), tick));
        assert!(overslept(started, started + Duration::from_secs(600), tick));
        // A clock set back is not a sleep.
        assert!(!overslept(started, started - Duration::from_secs(600), tick));
    }

    #[test]
    fn the_ping_limit_grows_and_stops_growing() {
        let timing = Timing::default();
        assert_eq!(timing.ping_limit(0), Duration::from_secs(30));
        assert_eq!(timing.ping_limit(1), Duration::from_secs(60));
        assert_eq!(timing.ping_limit(3), Duration::from_secs(240));
        assert_eq!(timing.ping_limit(40), Duration::from_secs(240));
    }

    #[tokio::test(start_paused = true)]
    async fn a_datacenter_owes_an_answer_until_it_gives_one() {
        let quiet = Duration::from_secs(15);
        let traffic = Arc::new(Traffic::default());
        assert!(traffic.quiet_for(Duration::ZERO).is_none());

        let first = traffic.start(4);
        let second = traffic.start(4);
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(traffic.quiet_for(quiet).is_none());

        // One answer restarts the wait of the other request.
        traffic.answered(4);
        drop(first);
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(traffic.quiet_for(quiet).is_none());
        tokio::time::advance(Duration::from_secs(10)).await;
        let (dc_id, since) = traffic.quiet_for(quiet).unwrap();
        assert_eq!(dc_id, 4);
        assert!(traffic.still_waiting(4, since));

        // Giving up on the request is not an answer.
        drop(second);
        assert!(traffic.still_waiting(4, since));
        traffic.answered(4);
        assert!(!traffic.still_waiting(4, since));
        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(traffic.quiet_for(quiet).is_none());
    }
}
