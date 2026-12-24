//! What keeps two operations of this device from interleaving. Nothing global is ever held while Telegram is asked
//! something, so an answer that takes long only delays its own space.
//!
//! In the order they are taken:
//! 1. `passes`: one reconciler pass at a time. Only the pass itself takes it, never an operation.
//! 2. The gate: every operation shares it, and forgetting every key ([`super::SharedSpaces::forget_all`]) has it alone,
//!    so nothing writes a key after they were deleted.
//! 3. The lock of a space: whatever changes it, its invitations or a join of it. Held across Telegram's answers.
//! 4. `ledger`: the places for spaces (`MAX_SHARED_SPACES`) and who takes the next one. Local reads and writes only.
//!
//! The documents every space shares have a lock of their own inside their stores (`StepStore`).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedMutexGuard, OwnedRwLockReadGuard, RwLock, RwLockWriteGuard};

#[derive(Default)]
pub(super) struct Locks {
    gate: Arc<RwLock<()>>,
    spaces: parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub ledger: Mutex<()>,
    pub passes: Mutex<()>,
    /// Spaces somebody asked to look at now, for the next pass.
    pub hurried: parking_lot::Mutex<BTreeSet<String>>,
}

/// One space for one operation. The space is let go before the gate.
pub(super) struct SpaceGuard {
    _space: OwnedMutexGuard<()>,
    _gate: OwnedRwLockReadGuard<()>,
}

impl Locks {
    /// For what no single space owns.
    pub async fn shared(&self) -> OwnedRwLockReadGuard<()> {
        self.gate.clone().read_owned().await
    }

    /// Alone: every operation ended, and none starts meanwhile.
    pub async fn alone(&self) -> RwLockWriteGuard<'_, ()> {
        self.gate.write().await
    }

    pub async fn space(&self, space_id: &str) -> SpaceGuard {
        let gate = self.shared().await;
        SpaceGuard {
            _space: self.lock_of(space_id).lock_owned().await,
            _gate: gate,
        }
    }

    /// `None` while another operation has the space.
    pub async fn try_space(&self, space_id: &str) -> Option<SpaceGuard> {
        let gate = self.shared().await;
        Some(SpaceGuard {
            _space: self.lock_of(space_id).try_lock_owned().ok()?,
            _gate: gate,
        })
    }

    fn lock_of(&self, space_id: &str) -> Arc<Mutex<()>> {
        let mut spaces = self.spaces.lock();
        // Those only this map knows: nobody holds or waits for them.
        spaces.retain(|_, lock| Arc::strong_count(lock) > 1);
        spaces.entry(space_id.to_string()).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[tokio::test]
    async fn a_space_waits_only_for_itself() {
        let locks = Locks::default();
        let held = locks.space("spc_a").await;
        assert!(locks.try_space("spc_a").await.is_none());
        assert!(locks.space("spc_a").now_or_never().is_none());
        assert!(locks.space("spc_b").now_or_never().is_some());
        drop(held);
        assert!(locks.try_space("spc_a").await.is_some());
        let _other = locks.space("spc_c").await;
        assert_eq!(locks.spaces.lock().len(), 1, "locks nobody uses are dropped");
    }

    #[tokio::test]
    async fn forgetting_waits_for_everybody_and_everybody_for_it() {
        let locks = Locks::default();
        let held = locks.space("spc_a").await;
        assert!(locks.alone().now_or_never().is_none());
        drop(held);
        let alone = locks.alone().await;
        assert!(locks.space("spc_a").now_or_never().is_none());
        assert!(locks.shared().now_or_never().is_none());
        drop(alone);
        assert!(locks.space("spc_a").now_or_never().is_some());
    }
}
