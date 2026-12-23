//! The multi-step operations of shared spaces under way on this device (`sync_state::SPACE_STEPS`, personal space).
//!
//! An operation writes its step before its first effect and removes it after the last one. Whatever happens in between
//! (a crash, a lost reply, no network), the reconciler finds the step and carries on; every effect may be repeated.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use bento_domain::errors::DomainError;
use bento_domain::sync_state::SPACE_STEPS;
use bento_ports::sync::SyncStateStorePort;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateStep {
    pub name: String,
    pub color: String,
    pub created_at: DateTime<Utc>,
}

/// A member on the way out, until a keys message that removes them is applied here (S35-R7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalStep {
    pub user_id: i64,
    /// The channel's epoch when the removal started: only a later one shows it done.
    pub from_epoch: i64,
    pub started_at: DateTime<Utc>,
}

/// One of this person's devices was removed: their member keys and the space keys must change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RekeyStep {
    pub device_id: String,
    /// This person's key version when it was asked for: a higher one shows it done.
    pub from_version: i64,
    /// Since when it waits for a new member's grant (`members.rs::rekey_held`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceSteps {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create: Option<CreateStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removals: Vec<RemovalStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rekeys: Vec<RekeyStep>,
    /// The channel's epoch when "Reparar acceso" was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leave: Option<DateTime<Utc>>,
    /// The person chose to leave without what this device has not sent yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub leave_discards: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete: Option<DateTime<Utc>>,
}

impl SpaceSteps {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Every space with steps under way. Reads and writes the whole document: callers hold the lifecycle lock.
#[derive(Clone)]
pub struct StepStore {
    state: Arc<dyn SyncStateStorePort>,
}

impl StepStore {
    pub fn new(state: Arc<dyn SyncStateStorePort>) -> Self {
        Self { state }
    }

    pub async fn all(&self) -> Result<BTreeMap<String, SpaceSteps>, DomainError> {
        let Some(text) = self.state.get_value(SPACE_STEPS).await? else {
            return Ok(BTreeMap::new());
        };
        serde_json::from_str(&text).map_err(|_| DomainError::integrity("space_steps"))
    }

    pub async fn get(&self, space_id: &str) -> Result<SpaceSteps, DomainError> {
        Ok(self.all().await?.remove(space_id).unwrap_or_default())
    }

    /// Change the steps of `space_id`; a space without steps is dropped from the document.
    pub async fn update(&self, space_id: &str, change: impl FnOnce(&mut SpaceSteps) + Send) -> Result<(), DomainError> {
        let mut all = self.all().await?;
        let mut steps = all.get(space_id).cloned().unwrap_or_default();
        let before = steps.clone();
        change(&mut steps);
        if steps == before {
            return Ok(());
        }
        if steps.is_empty() {
            all.remove(space_id);
        } else {
            all.insert(space_id.to_string(), steps);
        }
        if all.is_empty() {
            return self.state.delete_value(SPACE_STEPS).await;
        }
        let text = serde_json::to_string(&all).map_err(|_| DomainError::integrity("space_steps"))?;
        self.state.set_value(SPACE_STEPS, &text).await
    }

    /// The space ended: nothing of it is under way any more.
    pub async fn clear(&self, space_id: &str) -> Result<(), DomainError> {
        self.update(space_id, |steps| *steps = SpaceSteps::default()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::{MemorySyncState, start};
    use bento_ports::sync::SyncStateRepositoryPort;

    #[tokio::test]
    async fn steps_survive_a_restart_and_an_empty_document_is_removed() {
        let state = MemorySyncState::new();
        let store = StepStore::new(state.clone());
        store
            .update("spc_a", |steps| {
                steps.removals.push(RemovalStep {
                    user_id: 5,
                    from_epoch: 2,
                    started_at: start(),
                })
            })
            .await
            .unwrap();
        store
            .update("spc_b", |steps| steps.leave = Some(start()))
            .await
            .unwrap();
        let again = StepStore::new(state.clone());
        assert_eq!(again.get("spc_a").await.unwrap().removals[0].user_id, 5);
        assert_eq!(again.all().await.unwrap().len(), 2);
        again.clear("spc_a").await.unwrap();
        again.update("spc_b", |steps| steps.leave = None).await.unwrap();
        assert_eq!(state.get_value(SPACE_STEPS).await.unwrap(), None);
    }
}
