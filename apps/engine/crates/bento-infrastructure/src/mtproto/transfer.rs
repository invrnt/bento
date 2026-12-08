//! Port of `bento/infrastructure/mtproto/transfer.py`.
//!
//! Transfer limits: parallel transfers (`telegram_parallel_transfers`) and the upload bandwidth token bucket
//! (`backup_bandwidth_limit_kbps`, read live so the backup policy applies without a restart).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use bento_adapters::telegram_mtproto::session::{TransferLimiter, TransferSlot};

use super::flood::{BoxFuture, Sleep};

pub const MIN_BURST_BYTES: f64 = 64.0 * 1024.0;

pub type LimitKbps = Arc<dyn Fn() -> i64 + Send + Sync>;
/// Seconds of a monotonic clock (Python `time.monotonic`).
pub type Monotonic = Arc<dyn Fn() -> f64 + Send + Sync>;

struct BucketState {
    tokens: f64,
    updated: f64,
}

/// `consume(n)` waits until `n` bytes fit in a budget of `limit_kbps` KiB/s (0 = unlimited).
pub struct TokenBucket {
    limit: LimitKbps,
    clock: Monotonic,
    sleep: Sleep,
    state: AsyncMutex<BucketState>,
}

impl TokenBucket {
    pub fn new(limit_kbps: LimitKbps) -> Self {
        let started = std::time::Instant::now();
        Self::with_clock(
            limit_kbps,
            Arc::new(move || started.elapsed().as_secs_f64()),
            Arc::new(|seconds| -> BoxFuture<'static, ()> {
                Box::pin(tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0))))
            }),
        )
    }

    pub fn with_clock(limit_kbps: LimitKbps, clock: Monotonic, sleep: Sleep) -> Self {
        let updated = clock();
        Self {
            limit: limit_kbps,
            clock,
            sleep,
            state: AsyncMutex::new(BucketState { tokens: 0.0, updated }),
        }
    }

    pub async fn consume(&self, size_bytes: i64) {
        if size_bytes <= 0 {
            return;
        }
        let mut state = self.state.lock().await;
        let mut remaining = size_bytes as f64;
        while remaining > 0.0 {
            let rate = (self.limit)().max(0) as f64 * 1024.0;
            if rate <= 0.0 {
                state.tokens = 0.0;
                return;
            }
            let capacity = rate.max(MIN_BURST_BYTES);
            let now = (self.clock)();
            state.tokens = capacity.min(state.tokens + (now - state.updated) * rate);
            state.updated = now;
            let take = remaining.min(state.tokens);
            state.tokens -= take;
            remaining -= take;
            if remaining > 0.0 {
                (self.sleep)(remaining.min(capacity) / rate).await;
            }
        }
    }
}

/// Separate upload, heavy download, and fast thumbnail semaphores plus the upload bucket.
pub struct TransferLimits {
    uploads: Arc<Semaphore>,
    downloads: Arc<Semaphore>,
    thumbnails: Arc<Semaphore>,
    bucket: Option<TokenBucket>,
}

impl TransferLimits {
    pub fn new(parallel_transfers: i64, upload_bucket: Option<TokenBucket>) -> Self {
        let slots = parallel_transfers.clamp(1, 4) as usize;
        let thumb_slots = slots.max(3).min(4);
        Self {
            uploads: Arc::new(Semaphore::new(slots)),
            downloads: Arc::new(Semaphore::new(slots)),
            thumbnails: Arc::new(Semaphore::new(thumb_slots)),
            bucket: upload_bucket,
        }
    }

    async fn slot(semaphore: &Arc<Semaphore>) -> TransferSlot {
        match Arc::clone(semaphore).acquire_owned().await {
            Ok(permit) => TransferSlot::new(permit),
            // The semaphores are never closed.
            Err(_) => TransferSlot::unlimited(),
        }
    }
}

#[async_trait]
impl TransferLimiter for TransferLimits {
    async fn upload_slot(&self) -> TransferSlot {
        Self::slot(&self.uploads).await
    }

    async fn download_slot(&self) -> TransferSlot {
        Self::slot(&self.downloads).await
    }

    async fn thumbnail_slot(&self) -> TransferSlot {
        Self::slot(&self.thumbnails).await
    }

    async fn consume_upload(&self, size_bytes: i64) {
        if let Some(bucket) = &self.bucket {
            bucket.consume(size_bytes).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    #[tokio::test]
    async fn token_bucket_spreads_uploads_over_the_limit() {
        let now = Arc::new(parking_lot::Mutex::new(0.0f64));
        let sleeps = Arc::new(parking_lot::Mutex::new(Vec::<f64>::new()));
        let limit = Arc::new(AtomicI64::new(100));
        let (clock_now, sleep_now, sleep_log, limit_read) = (
            Arc::clone(&now),
            Arc::clone(&now),
            Arc::clone(&sleeps),
            Arc::clone(&limit),
        );
        let bucket = TokenBucket::with_clock(
            Arc::new(move || limit_read.load(Ordering::SeqCst)),
            Arc::new(move || *clock_now.lock()),
            Arc::new(move |seconds| {
                sleep_log.lock().push(seconds);
                *sleep_now.lock() += seconds;
                Box::pin(async {})
            }),
        );

        bucket.consume(300 * 1024).await;
        let total: f64 = sleeps.lock().iter().sum();
        assert!((total - 3.0).abs() < 1e-9, "slept {total}s");

        limit.store(0, Ordering::SeqCst);
        sleeps.lock().clear();
        bucket.consume(1_000_000_000).await;
        assert!(sleeps.lock().is_empty());
    }

    #[tokio::test]
    async fn transfer_limits_bound_parallel_uploads() {
        let limits = Arc::new(TransferLimits::new(2, None));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let tasks = (0..6).map(|_| {
            let (limits, active, peak) = (Arc::clone(&limits), Arc::clone(&active), Arc::clone(&peak));
            async move {
                let _slot = limits.upload_slot().await;
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(10)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            }
        });
        futures::future::join_all(tasks).await;
        limits.consume_upload(10).await;
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn thumbnail_slots_stay_between_three_and_four() {
        assert_eq!(TransferLimits::new(1, None).thumbnails.available_permits(), 3);
        assert_eq!(TransferLimits::new(9, None).thumbnails.available_permits(), 4);
        assert_eq!(TransferLimits::new(0, None).uploads.available_permits(), 1);
    }
}
