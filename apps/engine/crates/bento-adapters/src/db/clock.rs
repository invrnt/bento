//! Port of `bento/adapters/db/clock.py`.

use chrono::{DateTime, Utc};

use bento_ports::repositories::ClockPort;

/// The wall clock in UTC.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl SystemClock {
    pub fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

impl ClockPort for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
