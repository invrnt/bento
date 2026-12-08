//! Port of `bento/infrastructure/mtproto/flood.py`.
//!
//! FLOOD_WAIT policy (architecture/telegram-first.md § Rate and size policy).
//!
//! Waits up to `max_sleep_seconds` are slept exactly plus jitter and the request retried; longer waits are recorded
//! (so status can say "Telegram pidió esperar N min") and raised as `telegram_flood_wait` for the caller to
//! reschedule.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tracing::{info, warn};

use bento_adapters::telegram_mtproto::errors::{MtprotoError, flood_wait_seconds, request_name};
use bento_adapters::telegram_mtproto::session::CallPolicy;
use bento_domain::errors::DomainError;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `(seconds, request=<TL request name or None>)`.
pub type LongWaitRecorder =
    Arc<dyn Fn(i64, Option<String>) -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync>;
pub type Sleep = Arc<dyn Fn(f64) -> BoxFuture<'static, ()> + Send + Sync>;
pub type RandomFraction = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Keyword arguments of `FloodWaitPolicy(...)`; `Default` is the Python defaults.
#[derive(Clone)]
pub struct FloodWaitOptions {
    pub max_sleep_seconds: f64,
    pub max_retries: u32,
    pub jitter_seconds: f64,
    pub sleep: Sleep,
    pub random_fraction: RandomFraction,
    pub on_long_wait: Option<LongWaitRecorder>,
}

impl Default for FloodWaitOptions {
    fn default() -> Self {
        Self {
            max_sleep_seconds: 60.0,
            max_retries: 3,
            jitter_seconds: 1.5,
            sleep: Arc::new(|seconds| Box::pin(tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0))))),
            random_fraction: Arc::new(rand::random::<f64>),
            on_long_wait: None,
        }
    }
}

#[derive(Clone)]
pub struct FloodWaitPolicy {
    options: FloodWaitOptions,
}

impl FloodWaitPolicy {
    pub fn new(options: FloodWaitOptions) -> Self {
        Self { options }
    }

    /// Run `operation` until it succeeds, sleeping through short flood waits.
    pub async fn run<T, F, Fut>(&self, operation: F) -> Result<T, MtprotoError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<T, MtprotoError>>,
    {
        let mut attempt = 0u32;
        loop {
            match operation().await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    self.on_error(error, attempt).await?;
                    attempt = attempt.saturating_add(1);
                }
            }
        }
    }
}

#[async_trait]
impl CallPolicy for FloodWaitPolicy {
    async fn on_error(&self, error: MtprotoError, attempt: u32) -> Result<(), MtprotoError> {
        let Some(seconds) = flood_wait_seconds(&error) else {
            return Err(error);
        };
        let request = request_name(&error);
        if seconds as f64 > self.options.max_sleep_seconds || attempt >= self.options.max_retries {
            warn!(
                "Telegram asked to wait {seconds}s after {}",
                request.as_deref().unwrap_or("a request")
            );
            if let Some(record) = &self.options.on_long_wait
                && record(seconds, request).await.is_err()
            {
                // Recording the wait must never hide it.
                warn!("Could not record a Telegram flood wait of {seconds}s");
            }
            return Err(MtprotoError::Domain(DomainError::telegram_flood_wait(seconds)));
        }
        let delay = seconds as f64 + self.options.jitter_seconds * (self.options.random_fraction)();
        info!(
            "Telegram asked to wait {seconds}s ({}); retrying in {delay:.1}s",
            request.as_deref().unwrap_or("None")
        );
        (self.options.sleep)(delay).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_adapters::telegram_mtproto::errors::rpc_error;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn recorded_sleeps() -> (Sleep, Arc<parking_lot::Mutex<Vec<f64>>>) {
        let calls = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = Arc::clone(&calls);
        let sleep: Sleep = Arc::new(move |seconds| {
            sink.lock().push(seconds);
            Box::pin(async {})
        });
        (sleep, calls)
    }

    #[tokio::test]
    async fn flood_waits_are_slept_exactly_plus_jitter_then_retried() {
        let (sleep, calls) = recorded_sleeps();
        let policy = FloodWaitPolicy::new(FloodWaitOptions {
            sleep,
            random_fraction: Arc::new(|| 0.5),
            jitter_seconds: 2.0,
            ..FloodWaitOptions::default()
        });
        let attempts = AtomicU32::new(0);
        let result = policy
            .run(|| {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    if attempt < 3 {
                        Err(rpc_error(420, "FLOOD_WAIT_7", None))
                    } else {
                        Ok("ok")
                    }
                }
            })
            .await
            .unwrap();
        assert_eq!(result, "ok");
        assert_eq!(*calls.lock(), vec![8.0, 8.0]);
    }

    #[tokio::test]
    async fn long_flood_waits_are_recorded_and_raised() {
        let recorded = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = Arc::clone(&recorded);
        let record: LongWaitRecorder = Arc::new(move |seconds, request| {
            sink.lock().push((seconds, request));
            Box::pin(async { Ok(()) })
        });
        let (sleep, calls) = recorded_sleeps();
        let policy = FloodWaitPolicy::new(FloodWaitOptions {
            sleep,
            on_long_wait: Some(record),
            ..FloodWaitOptions::default()
        });
        let error = policy
            .run(|| async { Err::<(), _>(rpc_error(420, "FLOOD_WAIT_420", None)) })
            .await
            .unwrap_err();
        let MtprotoError::Domain(error) = error else {
            panic!("expected a domain error")
        };
        assert_eq!(error.retry_after_seconds(), Some(420));
        assert_eq!(error.details, bento_domain::details! {"retry_after_seconds" => 420});
        assert_eq!(*recorded.lock(), vec![(420, None)]);
        assert!(calls.lock().is_empty());

        let broken: LongWaitRecorder =
            Arc::new(|_, _| Box::pin(async { Err(DomainError::simple("storage_unavailable", "disk full")) }));
        let policy = FloodWaitPolicy::new(FloodWaitOptions {
            on_long_wait: Some(broken),
            ..FloodWaitOptions::default()
        });
        let error = policy
            .run(|| async { Err::<(), _>(rpc_error(420, "FLOOD_WAIT_420", None)) })
            .await
            .unwrap_err();
        assert!(matches!(error, MtprotoError::Domain(ref domain) if domain.code == "telegram_flood_wait"));
    }

    #[tokio::test]
    async fn retries_are_bounded_and_other_errors_pass_through() {
        let (sleep, calls) = recorded_sleeps();
        let policy = FloodWaitPolicy::new(FloodWaitOptions {
            sleep,
            max_retries: 2,
            random_fraction: Arc::new(|| 0.0),
            ..FloodWaitOptions::default()
        });
        let error = policy
            .run(|| async { Err::<(), _>(rpc_error(420, "SLOWMODE_WAIT_1", None)) })
            .await
            .unwrap_err();
        assert!(matches!(error, MtprotoError::Domain(ref domain) if domain.code == "telegram_flood_wait"));
        assert_eq!(*calls.lock(), vec![1.0, 1.0]);

        let error = policy
            .run(|| async { Err::<(), _>(rpc_error(400, "MESSAGE_ID_INVALID", None)) })
            .await
            .unwrap_err();
        assert!(error.is("MESSAGE_ID_INVALID"));
    }
}
