//! Usage statistics: counting on the device, the daily and weekly batches, delivery and the person's controls.
//!
//! Nothing is collected, created or sent while the level is off. The rules (levels, events, buckets) live in
//! `bento_domain::telemetry`.

use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::telemetry::{
    Feature, LevelSource, PendingBatch, RETRY_HOURS, SNAPSHOT_INTERVAL_DAYS, SentBatch, SpaceLimit, TelemetryBatch,
    TelemetryContext, TelemetryEnvironment, TelemetryEvent, TelemetryLevel, TelemetryState, TelemetryStatus,
    age_bucket, resolve_status,
};
use bento_ports::repositories::ClockPort;
use bento_ports::telemetry::{TelemetrySnapshotPort, TelemetryStatePort, TelemetryTransportPort};
use chrono::{DateTime, NaiveDate, Utc};
use parking_lot::Mutex;

const LOGGER: &str = "bento.telemetry";

pub struct TelemetryDeps {
    pub state: Arc<dyn TelemetryStatePort>,
    pub transport: Arc<dyn TelemetryTransportPort>,
    pub snapshot: Arc<dyn TelemetrySnapshotPort>,
    pub clock: Arc<dyn ClockPort>,
    pub context: TelemetryContext,
    pub environment: TelemetryEnvironment,
    /// `false` for development builds, which never send.
    pub release_build: bool,
    /// The device's region, for [`bento_domain::telemetry::default_level`]; not sent.
    pub region: Option<String>,
}

/// What Settings shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryView {
    pub status: TelemetryStatus,
    /// The current pseudonym's hash, when there is one.
    pub install: Option<String>,
    /// Batches sent in the last 30 days, newest first.
    pub sent: Vec<SentBatch>,
    /// Batches waiting for delivery.
    pub pending: Vec<TelemetryBatch>,
}

struct Inner {
    state: TelemetryState,
    status: TelemetryStatus,
    /// The state file could not be read: statistics stay off and the file is left alone.
    unreadable: bool,
}

pub struct TelemetryService {
    deps: TelemetryDeps,
    inner: Mutex<Inner>,
    /// One delivery or deletion at a time.
    delivery: tokio::sync::Mutex<()>,
}

impl TelemetryService {
    pub fn new(deps: TelemetryDeps) -> Self {
        let (state, unreadable) = match deps.state.load() {
            Ok(state) => (state, false),
            Err(error) => {
                tracing::warn!(target: LOGGER, "Statistics state unreadable, statistics stay off: {}", error.code);
                (TelemetryState::default(), true)
            }
        };
        let status = Self::resolve(&deps, &state, unreadable);
        Self {
            deps,
            inner: Mutex::new(Inner {
                state,
                status,
                unreadable,
            }),
            delivery: tokio::sync::Mutex::new(()),
        }
    }

    fn resolve(deps: &TelemetryDeps, state: &TelemetryState, unreadable: bool) -> TelemetryStatus {
        let saved = if unreadable {
            Some(TelemetryLevel::Off)
        } else {
            state.saved_level
        };
        resolve_status(&deps.environment, saved, deps.release_build, deps.region.as_deref())
    }

    pub fn status(&self) -> TelemetryStatus {
        self.inner.lock().status
    }

    pub fn view(&self) -> TelemetryView {
        let inner = self.inner.lock();
        let mut sent = inner.state.history.clone();
        sent.sort_by_key(|batch| std::cmp::Reverse(batch.sent_at));
        TelemetryView {
            status: inner.status,
            install: inner
                .state
                .known_installs
                .first()
                .cloned()
                .filter(|_| inner.state.install_id.is_some()),
            sent,
            pending: inner
                .state
                .pending
                .iter()
                .map(|pending| pending.batch.clone())
                .collect(),
        }
    }

    fn today(&self) -> NaiveDate {
        self.deps.clock.now().date_naive()
    }

    /// Counts one use of a feature today. Does nothing while statistics are off.
    pub fn record(&self, feature: Feature) {
        self.with_collecting(|state| state.count(feature));
    }

    /// Counts an action a shared-space limit stopped.
    pub fn record_limit(&self, limit: SpaceLimit) {
        self.with_collecting(|state| state.count_limit(limit));
    }

    /// A screen or a command used Bento today (not only background sync).
    pub fn mark_foreground(&self) {
        self.with_collecting(|state| state.foreground = true);
    }

    fn with_collecting(&self, change: impl FnOnce(&mut TelemetryState)) {
        let today = self.today();
        let context = &self.deps.context;
        let mut inner = self.inner.lock();
        if inner.status.level == TelemetryLevel::Off {
            return;
        }
        roll_day(&mut inner.state, today, context, self.deps.clock.now());
        change(&mut inner.state);
    }

    /// The person's choice in Settings or `bento telemetry`. Turning statistics off forgets the pseudonym and
    /// everything not yet sent, and sends nothing.
    pub fn set_level(&self, level: TelemetryLevel) -> Result<TelemetryStatus, DomainError> {
        let mut inner = self.inner.lock();
        if inner.status.source.locked() {
            return Err(DomainError::simple(
                "telemetry_locked",
                "Statistics are set by DO_NOT_TRACK, BENTO_TELEMETRY or an automated environment",
            ));
        }
        inner.state.saved_level = Some(level);
        inner.state.saved_at = Some(self.deps.clock.now());
        if level == TelemetryLevel::Off {
            inner.state.drop_collection();
        }
        inner.unreadable = false;
        self.deps.state.save(&inner.state)?;
        inner.status = Self::resolve(&self.deps, &inner.state, false);
        Ok(inner.status)
    }

    /// A new pseudonym on the next delivery; what was sent stays under the old one, unlinked.
    pub fn reset(&self) -> Result<(), DomainError> {
        let mut inner = self.inner.lock();
        if inner.unreadable {
            return Ok(());
        }
        let before = inner.state.clone();
        inner.state.drop_collection();
        self.save_if_changed(&before, &inner.state)
    }

    /// Asks the server to delete everything sent under this and the recent pseudonyms (works while off too), then
    /// starts again with a new pseudonym.
    pub async fn forget(&self) -> Result<(), DomainError> {
        let _delivery = self.delivery.lock().await;
        let installs = self.inner.lock().state.known_installs.clone();
        for install in &installs {
            self.deps.transport.forget(install).await?;
        }
        let mut inner = self.inner.lock();
        if inner.unreadable {
            return Ok(());
        }
        let before = inner.state.clone();
        inner.state.known_installs.clear();
        inner.state.history.clear();
        inner.state.drop_collection();
        self.save_if_changed(&before, &inner.state)
    }

    fn save_if_changed(&self, before: &TelemetryState, after: &TelemetryState) -> Result<(), DomainError> {
        if before == after {
            return Ok(());
        }
        self.deps.state.save(after)
    }

    /// Runs every few minutes: closes finished days, takes the weekly snapshot, delivers what is due and saves.
    pub async fn tick(&self) {
        let _delivery = self.delivery.lock().await;
        let now = self.deps.clock.now();
        let today = now.date_naive();
        let snapshot_due = {
            let mut inner = self.inner.lock();
            if inner.unreadable {
                return;
            }
            if inner.status.level == TelemetryLevel::Off {
                if inner.state.install_id.is_some() || !inner.state.pending.is_empty() {
                    inner.state.drop_collection();
                    self.save(&inner.state);
                }
                return;
            }
            roll_day(&mut inner.state, today, &self.deps.context, now);
            // Weekly, and right after an update so `update.result` reports it the same day.
            let updated = inner.state.last_version.as_deref() != Some(self.deps.context.app_version.as_str());
            updated
                || inner
                    .state
                    .last_snapshot
                    .is_none_or(|last| (today - last).num_days() >= SNAPSHOT_INTERVAL_DAYS as i64)
        };
        if snapshot_due {
            match self.deps.snapshot.snapshot().await {
                Ok(snapshot) => {
                    let mut inner = self.inner.lock();
                    if inner.status.level != TelemetryLevel::Off {
                        let install = inner.state.ensure_install(today, new_install_id);
                        let age = inner
                            .state
                            .install_created
                            .map_or(0, |created| (today - created).num_days());
                        let mut events = snapshot.weekly_events();
                        for step in snapshot.reached_steps() {
                            if inner.state.steps_sent.insert(step) {
                                events.push(TelemetryEvent::OnboardingStep {
                                    step,
                                    install_age: age_bucket(age).to_string(),
                                });
                            }
                        }
                        let version = &self.deps.context.app_version;
                        if let Some(previous) = inner.state.last_version.clone().filter(|previous| previous != version)
                        {
                            events.push(TelemetryEvent::UpdateResult {
                                from_version: previous,
                                to_version: version.clone(),
                                result: "ok".to_string(),
                            });
                        }
                        inner.state.last_version = Some(version.clone());
                        inner.state.last_snapshot = Some(today);
                        let batch = self.deps.context.batch(&install, today, events);
                        inner.state.pending.push(PendingBatch {
                            batch,
                            attempts: 0,
                            next_attempt_at: now,
                        });
                    }
                }
                Err(error) => tracing::debug!(target: LOGGER, "Statistics snapshot skipped: {}", error.code),
            }
        }
        self.deliver(now).await;
        let mut inner = self.inner.lock();
        inner.state.prune(now);
        self.save(&inner.state);
    }

    async fn deliver(&self, now: DateTime<Utc>) {
        let due: Vec<(usize, TelemetryBatch)> = {
            let inner = self.inner.lock();
            inner
                .state
                .pending
                .iter()
                .enumerate()
                .filter(|(_, pending)| pending.next_attempt_at <= now)
                .map(|(index, pending)| (index, pending.batch.clone()))
                .collect()
        };
        let mut outcomes = Vec::with_capacity(due.len());
        for (index, batch) in due {
            let outcome = self.deps.transport.send(&batch).await;
            if let Err(error) = &outcome {
                tracing::debug!(target: LOGGER, "Statistics not delivered: {}", error.code);
            }
            outcomes.push((index, batch, outcome.is_ok()));
        }
        let mut inner = self.inner.lock();
        if inner.status.level == TelemetryLevel::Off {
            return;
        }
        let mut delivered = Vec::new();
        for (index, batch, ok) in outcomes {
            let Some(pending) = inner
                .state
                .pending
                .get_mut(index)
                .filter(|pending| pending.batch == batch)
            else {
                continue;
            };
            if ok {
                delivered.push(index);
                inner.state.history.push(SentBatch { sent_at: now, batch });
            } else {
                pending.attempts += 1;
                pending.next_attempt_at = now + chrono::Duration::hours(RETRY_HOURS);
            }
        }
        for index in delivered.into_iter().rev() {
            inner.state.pending.remove(index);
        }
    }

    fn save(&self, state: &TelemetryState) {
        if let Err(error) = self.deps.state.save(state) {
            tracing::debug!(target: LOGGER, "Statistics state not saved: {}", error.code);
        }
    }
}

fn new_install_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Starts counting `today`, queueing the events of an earlier day first.
fn roll_day(state: &mut TelemetryState, today: NaiveDate, context: &TelemetryContext, now: DateTime<Utc>) {
    match state.day {
        Some(day) if day == today => {}
        Some(day) => {
            let events = state.take_day_events();
            if !events.is_empty() {
                let install = state.ensure_install(today, new_install_id);
                state.pending.push(PendingBatch {
                    batch: context.batch(&install, day, events),
                    attempts: 0,
                    next_attempt_at: now,
                });
            }
            state.day = Some(today);
        }
        None => state.day = Some(today),
    }
}

/// `LevelSource` as the API spells it.
pub fn source_name(source: LevelSource) -> &'static str {
    match source {
        LevelSource::DoNotTrack => "do_not_track",
        LevelSource::Environment => "environment",
        LevelSource::Automation => "automation",
        LevelSource::Saved => "saved",
        LevelSource::Default => "default",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use bento_domain::telemetry::TelemetrySnapshot;

    #[derive(Default)]
    struct MemoryState(Mutex<Option<TelemetryState>>, bool);

    impl TelemetryStatePort for MemoryState {
        fn load(&self) -> Result<TelemetryState, DomainError> {
            if self.1 {
                return Err(DomainError::simple("unreadable", "unreadable"));
            }
            Ok(self.0.lock().clone().unwrap_or_default())
        }
        fn save(&self, state: &TelemetryState) -> Result<(), DomainError> {
            *self.0.lock() = Some(state.clone());
            Ok(())
        }
    }

    #[derive(Default)]
    struct Transport {
        sent: Mutex<Vec<TelemetryBatch>>,
        forgotten: Mutex<Vec<String>>,
        fail: Mutex<bool>,
    }

    #[async_trait]
    impl TelemetryTransportPort for Transport {
        async fn send(&self, batch: &TelemetryBatch) -> Result<(), DomainError> {
            if *self.fail.lock() {
                return Err(DomainError::simple("offline", "offline"));
            }
            self.sent.lock().push(batch.clone());
            Ok(())
        }
        async fn forget(&self, install: &str) -> Result<(), DomainError> {
            self.forgotten.lock().push(install.to_string());
            Ok(())
        }
    }

    struct Snapshot;

    #[async_trait]
    impl TelemetrySnapshotPort for Snapshot {
        async fn snapshot(&self) -> Result<TelemetrySnapshot, DomainError> {
            Ok(TelemetrySnapshot {
                items: 10,
                devices: 1,
                spaces: vec![(true, 9)],
                ..TelemetrySnapshot::default()
            })
        }
    }

    struct Clock(Mutex<DateTime<Utc>>);

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock()
        }
    }

    struct Fixture {
        service: TelemetryService,
        transport: Arc<Transport>,
        state: Arc<MemoryState>,
        clock: Arc<Clock>,
    }

    fn fixture(environment: TelemetryEnvironment, unreadable: bool) -> Fixture {
        let transport = Arc::new(Transport::default());
        let state = Arc::new(MemoryState(Mutex::new(None), unreadable));
        let clock = Arc::new(Clock(Mutex::new("2026-12-27T10:00:00Z".parse().unwrap())));
        let service = TelemetryService::new(TelemetryDeps {
            state: state.clone(),
            transport: transport.clone(),
            snapshot: Arc::new(Snapshot),
            clock: clock.clone(),
            context: TelemetryContext {
                app_version: "0.6.0".into(),
                platform: "linux".into(),
                runtime: "desktop".into(),
                os_major: "6".into(),
                arch: "x64".into(),
            },
            environment,
            release_build: true,
            region: None,
        });
        Fixture {
            service,
            transport,
            state,
            clock,
        }
    }

    fn names(batch: &TelemetryBatch) -> Vec<String> {
        batch
            .events
            .iter()
            .map(|event| {
                serde_json::to_value(event).unwrap()["name"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    #[tokio::test]
    async fn the_first_tick_sends_the_snapshot_at_once_and_days_follow() {
        let f = fixture(TelemetryEnvironment::default(), false);
        f.service.mark_foreground();
        f.service.record(Feature::SearchQueries);
        f.service.tick().await;
        let sent = f.transport.sent.lock().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            names(&sent[0]),
            [
                "settings.weekly",
                "library.weekly",
                "spaces.weekly",
                "onboarding.step",
                "onboarding.step",
                "onboarding.step"
            ]
        );
        assert_eq!(sent[0].install.len(), 64);

        *f.clock.0.lock() = "2026-12-28T09:00:00Z".parse().unwrap();
        f.service.tick().await;
        let sent = f.transport.sent.lock().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].day.to_string(), "2026-12-27");
        assert_eq!(names(&sent[1]), ["app.active", "usage.daily"]);
        assert_eq!(sent[1].install, sent[0].install);
        assert_eq!(f.service.view().sent.len(), 2);
    }

    #[tokio::test]
    async fn off_creates_nothing_and_sends_nothing() {
        let f = fixture(TelemetryEnvironment::default(), false);
        f.service.set_level(TelemetryLevel::Off).unwrap();
        f.service.record(Feature::FilesUploaded);
        f.service.tick().await;
        assert!(f.transport.sent.lock().is_empty());
        let saved = f.state.0.lock().clone().unwrap();
        assert!(saved.install_id.is_none());
        assert!(saved.counts.is_empty());
    }

    #[tokio::test]
    async fn do_not_track_locks_the_switch() {
        let environment = TelemetryEnvironment {
            do_not_track: true,
            ..TelemetryEnvironment::default()
        };
        let f = fixture(environment, false);
        assert_eq!(f.service.status().level, TelemetryLevel::Off);
        assert!(f.service.set_level(TelemetryLevel::Minimal).is_err());
        f.service.tick().await;
        assert!(f.transport.sent.lock().is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_state_means_off() {
        let f = fixture(TelemetryEnvironment::default(), true);
        assert_eq!(f.service.status().level, TelemetryLevel::Off);
        f.service.tick().await;
        assert!(f.transport.sent.lock().is_empty());
    }

    #[tokio::test]
    async fn failed_deliveries_wait_and_forget_reaches_old_pseudonyms() {
        let f = fixture(TelemetryEnvironment::default(), false);
        *f.transport.fail.lock() = true;
        f.service.tick().await;
        assert_eq!(f.service.view().pending.len(), 1);
        *f.transport.fail.lock() = false;
        f.service.tick().await;
        assert!(f.transport.sent.lock().is_empty(), "retries wait {RETRY_HOURS} hours");
        let first = f.service.view().install.unwrap();
        f.service.reset().unwrap();
        f.service.set_level(TelemetryLevel::Off).unwrap();
        f.service.forget().await.unwrap();
        assert_eq!(f.transport.forgotten.lock().clone(), vec![first]);
        assert!(f.state.0.lock().clone().unwrap().known_installs.is_empty());
    }

    #[tokio::test]
    async fn a_new_version_reports_the_update() {
        let f = fixture(TelemetryEnvironment::default(), false);
        f.service.tick().await;
        {
            let mut inner = f.service.inner.lock();
            inner.state.last_version = Some("0.5.0".into());
            inner.state.last_snapshot = None;
        }
        f.service.tick().await;
        let sent = f.transport.sent.lock().clone();
        assert!(names(&sent[1]).contains(&"update.result".to_string()));
        assert!(!names(&sent[1]).contains(&"onboarding.step".to_string()));
    }
}
