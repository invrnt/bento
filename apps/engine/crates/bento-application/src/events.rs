//! Port of `bento/application/events.py`.
//!
//! Library change events for `GET /events` (Server-Sent Events), so clients stop polling every few seconds.
//!
//! The service compares cheap per-topic change signatures (counts and latest timestamps read from SQLite) once per
//! `interval`: that catches changes made by any part of the engine (API, worker, sync applying peers' ops) without a
//! message bus. Events say *what* changed (topics), never the data; clients refetch the affected endpoints.
//!
//! [`LibraryEventsService::stream`] is the Python async generator as a `Stream`; [`LibraryEventsService::subscribe`]
//! runs the same stream in a task and hands the events over a bounded `tokio::sync::mpsc` channel (dropping the
//! receiver ends the task), which is what the SSE route consumes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use futures::stream::{self, Stream, StreamExt};
use tokio::sync::mpsc;

use bento_domain::errors::DomainError;
use bento_domain::events::ChangeTopic;

use crate::work_budget::{MonotonicFn, SleepFn, default_monotonic, default_sleep};

pub use bento_ports::events::ChangeSignaturesPort;

pub const READY: &str = "ready";
pub const CHANGE: &str = "change";
pub const HEARTBEAT: &str = "heartbeat";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEvent {
    /// `ready` (first event: subscribed), `change`, or `heartbeat` (keeps proxies and the client's timeout happy).
    pub kind: String,
    pub topics: Vec<ChangeTopic>,
}

impl ChangeEvent {
    pub fn new(kind: &str, topics: Vec<ChangeTopic>) -> Self {
        Self {
            kind: kind.to_string(),
            topics,
        }
    }
}

pub const DEFAULT_INTERVAL_SECONDS: f64 = 1.0;
pub const HEARTBEAT_SECONDS: f64 = 15.0;
pub const MAX_STREAM_SECONDS: f64 = 3600.0;

/// Says whether the client went away; checked after every interval.
pub type DisconnectedFn = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// Keyword arguments of `stream` (Python defaults: `max_seconds = MAX_STREAM_SECONDS`, `disconnected = None`).
#[derive(Clone)]
pub struct StreamOptions {
    pub max_seconds: f64,
    pub disconnected: Option<DisconnectedFn>,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            max_seconds: MAX_STREAM_SECONDS,
            disconnected: None,
        }
    }
}

/// Keyword arguments of the constructor with Python defaults.
#[derive(Clone)]
pub struct LibraryEventsOptions {
    pub interval: f64,
    pub heartbeat: f64,
    pub sleep: SleepFn,
    pub monotonic: MonotonicFn,
}

impl Default for LibraryEventsOptions {
    fn default() -> Self {
        Self {
            interval: DEFAULT_INTERVAL_SECONDS,
            heartbeat: HEARTBEAT_SECONDS,
            sleep: default_sleep(),
            monotonic: default_monotonic(),
        }
    }
}

pub struct LibraryEventsService {
    signatures: Arc<dyn ChangeSignaturesPort>,
    interval: f64,
    heartbeat: f64,
    sleep: SleepFn,
    monotonic: MonotonicFn,
}

enum Phase {
    Start,
    Watching {
        started: f64,
        last_sent: f64,
        previous: HashMap<ChangeTopic, String>,
    },
    Done,
}

fn sorted_topics<'a>(topics: impl IntoIterator<Item = &'a ChangeTopic>) -> Vec<ChangeTopic> {
    let mut sorted: Vec<ChangeTopic> = topics.into_iter().cloned().collect();
    // Python sorts StrEnum members by their string value.
    sorted.sort_by(|left, right| left.as_str().cmp(right.as_str()));
    sorted
}

impl LibraryEventsService {
    pub fn new(signatures: Arc<dyn ChangeSignaturesPort>, options: LibraryEventsOptions) -> Self {
        Self {
            signatures,
            interval: options.interval,
            heartbeat: options.heartbeat,
            sleep: options.sleep,
            monotonic: options.monotonic,
        }
    }

    /// `ready`, then `change` whenever a watched topic's signature moves, `heartbeat` when idle; ends after
    /// `max_seconds` (clients reconnect) or once `disconnected()` says so. A failing signature read is yielded as
    /// the last item.
    pub fn stream(
        &self,
        topics: Option<Vec<ChangeTopic>>,
        options: StreamOptions,
    ) -> impl Stream<Item = Result<ChangeEvent, DomainError>> + Send + '_ {
        let watched: HashSet<ChangeTopic> = match topics {
            Some(list) if !list.is_empty() => list.into_iter().collect(),
            _ => ChangeTopic::ALL.iter().copied().collect(),
        };
        let watched = Arc::new(watched);
        let options = Arc::new(options);
        stream::unfold(Phase::Start, move |phase| {
            let watched = watched.clone();
            let options = options.clone();
            async move { self.step(phase, &watched, &options).await }
        })
    }

    async fn step(
        &self,
        phase: Phase,
        watched: &HashSet<ChangeTopic>,
        options: &StreamOptions,
    ) -> Option<(Result<ChangeEvent, DomainError>, Phase)> {
        let (started, mut last_sent, mut previous) = match phase {
            Phase::Done => return None,
            Phase::Start => {
                let started = (self.monotonic)();
                return match self.signatures.signatures(watched).await {
                    Ok(previous) => Some((
                        Ok(ChangeEvent::new(READY, sorted_topics(watched.iter()))),
                        Phase::Watching {
                            started,
                            last_sent: started,
                            previous,
                        },
                    )),
                    Err(error) => Some((Err(error), Phase::Done)),
                };
            }
            Phase::Watching {
                started,
                last_sent,
                previous,
            } => (started, last_sent, previous),
        };
        while (self.monotonic)() - started < options.max_seconds {
            (self.sleep)(self.interval).await;
            if let Some(disconnected) = &options.disconnected {
                if disconnected().await {
                    return None;
                }
            }
            let current = match self.signatures.signatures(watched).await {
                Ok(current) => current,
                Err(error) => return Some((Err(error), Phase::Done)),
            };
            let changed = sorted_topics(
                watched
                    .iter()
                    .filter(|topic| current.get(*topic) != previous.get(*topic)),
            );
            previous = current;
            let now = (self.monotonic)();
            if !changed.is_empty() {
                last_sent = now;
                return Some((
                    Ok(ChangeEvent::new(CHANGE, changed)),
                    Phase::Watching {
                        started,
                        last_sent,
                        previous,
                    },
                ));
            }
            if now - last_sent >= self.heartbeat {
                last_sent = now;
                return Some((
                    Ok(ChangeEvent::new(HEARTBEAT, Vec::new())),
                    Phase::Watching {
                        started,
                        last_sent,
                        previous,
                    },
                ));
            }
        }
        None
    }

    /// Runs [`Self::stream`] in a task and delivers its items through a bounded channel. The task ends with the
    /// stream, or as soon as the receiver is dropped (the client went away).
    pub fn subscribe(
        self: &Arc<Self>,
        topics: Option<Vec<ChangeTopic>>,
        options: StreamOptions,
    ) -> mpsc::Receiver<Result<ChangeEvent, DomainError>> {
        let (sender, receiver) = mpsc::channel(16);
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let events = service.stream(topics, options);
            futures::pin_mut!(events);
            loop {
                tokio::select! {
                    _ = sender.closed() => break,
                    item = events.next() => match item {
                        Some(item) => {
                            if sender.send(item).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                }
            }
        });
        receiver
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    struct Signatures {
        script: Vec<HashMap<ChangeTopic, String>>,
        calls: Mutex<usize>,
    }

    impl Signatures {
        fn new(script: Vec<Vec<(ChangeTopic, &str)>>) -> Arc<Self> {
            let script = script
                .into_iter()
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|(topic, value)| (topic, value.to_string()))
                        .collect()
                })
                .collect();
            Arc::new(Self {
                script,
                calls: Mutex::new(0),
            })
        }
    }

    #[async_trait]
    impl ChangeSignaturesPort for Signatures {
        async fn signatures(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DomainError> {
            let mut calls = self.calls.lock();
            let value = &self.script[(*calls).min(self.script.len() - 1)];
            *calls += 1;
            Ok(topics
                .iter()
                .map(|topic| (topic.clone(), value.get(topic).cloned().unwrap_or_default()))
                .collect())
        }
    }

    #[derive(Clone)]
    struct Clock(Arc<Mutex<f64>>);

    impl Clock {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(0.0)))
        }

        fn options(&self, interval: f64, heartbeat: f64) -> LibraryEventsOptions {
            let now = self.0.clone();
            let sleeper = self.0.clone();
            LibraryEventsOptions {
                interval,
                heartbeat,
                monotonic: Arc::new(move || *now.lock()),
                sleep: Arc::new(move |seconds| {
                    let sleeper = sleeper.clone();
                    Box::pin(async move {
                        *sleeper.lock() += seconds;
                    })
                }),
            }
        }
    }

    async fn collect(
        service: &LibraryEventsService,
        topics: Option<Vec<ChangeTopic>>,
        options: StreamOptions,
    ) -> Vec<ChangeEvent> {
        service
            .stream(topics, options)
            .map(|item| item.unwrap())
            .collect()
            .await
    }

    #[tokio::test]
    async fn ready_then_changes_for_watched_topics_and_heartbeats_when_idle() {
        let clock = Clock::new();
        let (library, jobs) = (ChangeTopic::Library, ChangeTopic::Jobs);
        let signatures = Signatures::new(vec![
            vec![(library.clone(), "a"), (jobs.clone(), "1")],
            vec![(library.clone(), "a"), (jobs.clone(), "1")],
            vec![(library.clone(), "b"), (jobs.clone(), "1")],
            vec![(library.clone(), "b"), (jobs.clone(), "2")],
            vec![(library.clone(), "b"), (jobs.clone(), "2")],
        ]);
        let service = LibraryEventsService::new(signatures, clock.options(1.0, 3.0));
        let events = collect(
            &service,
            Some(vec![library.clone(), jobs.clone()]),
            StreamOptions {
                max_seconds: 8.0,
                disconnected: None,
            },
        )
        .await;
        let seen: Vec<(String, Vec<ChangeTopic>)> =
            events.into_iter().map(|event| (event.kind, event.topics)).collect();
        assert_eq!(
            seen,
            vec![
                (READY.to_string(), vec![jobs.clone(), library.clone()]),
                (CHANGE.to_string(), vec![library.clone()]),
                (CHANGE.to_string(), vec![jobs.clone()]),
                (HEARTBEAT.to_string(), vec![]),
            ]
        );
    }

    #[tokio::test]
    async fn unwatched_topics_never_fire_and_a_disconnect_ends_the_stream() {
        let clock = Clock::new();
        let signatures = Signatures::new(vec![
            vec![(ChangeTopic::Library, "a"), (ChangeTopic::Jobs, "1")],
            vec![(ChangeTopic::Library, "a"), (ChangeTopic::Jobs, "2")],
        ]);
        let service = LibraryEventsService::new(signatures, clock.options(1.0, HEARTBEAT_SECONDS));
        let kinds: Vec<String> = collect(
            &service,
            Some(vec![ChangeTopic::Library]),
            StreamOptions {
                max_seconds: 5.0,
                disconnected: None,
            },
        )
        .await
        .into_iter()
        .map(|event| event.kind)
        .collect();
        assert_eq!(kinds, vec![READY.to_string()]);

        let calls = Arc::new(Mutex::new(0));
        let counter = calls.clone();
        let disconnected: DisconnectedFn = Arc::new(move || {
            let counter = counter.clone();
            Box::pin(async move {
                let mut calls = counter.lock();
                *calls += 1;
                *calls >= 2
            })
        });
        let events = collect(
            &service,
            None,
            StreamOptions {
                max_seconds: 100.0,
                disconnected: Some(disconnected),
            },
        )
        .await;
        assert_eq!(events[0].kind, READY);
        assert!(events.len() <= 2);
    }

    #[tokio::test]
    async fn subscribers_get_the_stream_over_a_channel() {
        let clock = Clock::new();
        let signatures = Signatures::new(vec![vec![(ChangeTopic::Sync, "a")], vec![(ChangeTopic::Sync, "b")]]);
        let service = Arc::new(LibraryEventsService::new(
            signatures,
            clock.options(1.0, HEARTBEAT_SECONDS),
        ));
        let mut receiver = service.subscribe(
            Some(vec![ChangeTopic::Sync]),
            StreamOptions {
                max_seconds: 2.5,
                disconnected: None,
            },
        );
        let mut kinds = Vec::new();
        while let Some(item) = receiver.recv().await {
            kinds.push(item.unwrap().kind);
        }
        assert_eq!(kinds, vec![READY.to_string(), CHANGE.to_string()]);
    }
}
