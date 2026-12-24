//! The multi-step operations of shared spaces under way on this device (`sync_state::SPACE_STEPS`, personal space).
//!
//! An operation writes its step before its first effect and removes it after the last one. Whatever happens in between
//! (a crash, a lost reply, no network), the reconciler finds the step and carries on; every effect may be repeated.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use bento_domain::errors::DomainError;
use bento_domain::sync_state::{SPACE_CREATIONS, SPACE_STEPS};
use bento_ports::sync::SyncStateStorePort;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateStep {
    pub name: String,
    pub color: String,
    pub created_at: DateTime<Utc>,
    /// The id the client gave this creation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_id: Option<String>,
}

/// A finished creation, found again by the id its client gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CreatedSpace {
    space_id: String,
    at: DateTime<Utc>,
}

/// How long, and how many, finished creations are found again by their id.
const CREATIONS_KEPT_DAYS: i64 = 30;
const MAX_CREATIONS_KEPT: usize = 100;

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

/// Every space with steps under way, and the creations that finished. Both are whole documents that every space shares:
/// `writes` is held from reading one to writing it. The steps of one space change only under that space's lock, except
/// for a new one that asks for something (`SharedSpaces::device_removed`, a creation).
#[derive(Clone)]
pub struct StepStore {
    state: Arc<dyn SyncStateStorePort>,
    writes: Arc<Mutex<()>>,
}

impl StepStore {
    pub fn new(state: Arc<dyn SyncStateStorePort>) -> Self {
        Self {
            state,
            writes: Arc::new(Mutex::new(())),
        }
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
        let _guard = self.writes.lock().await;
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

    /// The space a client created with `creation_id`, once that creation finished.
    pub async fn created(&self, creation_id: &str) -> Result<Option<String>, DomainError> {
        Ok(self
            .creations()
            .await?
            .remove(creation_id)
            .map(|created| created.space_id))
    }

    /// Remember a creation that finished. Its step goes after this.
    pub async fn remember_creation(
        &self,
        creation_id: &str,
        space_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let _guard = self.writes.lock().await;
        let mut all = self.creations().await?;
        all.retain(|_, created| now - created.at < Duration::days(CREATIONS_KEPT_DAYS));
        while all.len() >= MAX_CREATIONS_KEPT {
            let oldest = all
                .iter()
                .min_by_key(|(_, created)| created.at)
                .map(|(id, _)| id.clone());
            let Some(oldest) = oldest else {
                break;
            };
            all.remove(&oldest);
        }
        let created = CreatedSpace {
            space_id: space_id.to_string(),
            at: now,
        };
        all.insert(creation_id.to_string(), created);
        let text = serde_json::to_string(&all).map_err(|_| DomainError::integrity("space_creations"))?;
        self.state.set_value(SPACE_CREATIONS, &text).await
    }

    async fn creations(&self) -> Result<BTreeMap<String, CreatedSpace>, DomainError> {
        let Some(text) = self.state.get_value(SPACE_CREATIONS).await? else {
            return Ok(BTreeMap::new());
        };
        serde_json::from_str(&text).map_err(|_| DomainError::integrity("space_creations"))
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

    /// Lets other tasks in between reading and writing, as a database on its own thread does.
    struct SlowState(Arc<MemorySyncState>);

    #[async_trait::async_trait]
    impl SyncStateRepositoryPort for SlowState {
        async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
            let value = self.0.get_value(key).await;
            tokio::task::yield_now().await;
            value
        }

        async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
            tokio::task::yield_now().await;
            self.0.set_value(key, value).await
        }

        async fn is_batch_applied(&self, batch_id: &str) -> Result<bool, DomainError> {
            self.0.is_batch_applied(batch_id).await
        }
    }

    #[async_trait::async_trait]
    impl SyncStateStorePort for SlowState {
        async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
            self.0.delete_value(key).await
        }
    }

    #[tokio::test]
    async fn spaces_that_change_at_once_keep_all_their_steps() {
        let store = StepStore::new(Arc::new(SlowState(MemorySyncState::new())));
        let spaces: Vec<String> = (0..8).map(|index| format!("spc_{index}")).collect();
        futures::future::join_all(spaces.iter().map(|space_id| {
            let store = store.clone();
            async move {
                store
                    .update(space_id, |steps| steps.leave = Some(start()))
                    .await
                    .unwrap();
                store.remember_creation(space_id, space_id, start()).await.unwrap();
            }
        }))
        .await;
        assert_eq!(store.all().await.unwrap().len(), spaces.len());
        for space_id in &spaces {
            assert_eq!(store.created(space_id).await.unwrap().as_ref(), Some(space_id));
        }
    }

    #[tokio::test]
    async fn a_finished_creation_is_found_by_its_id_for_a_while() {
        let state = MemorySyncState::new();
        let store = StepStore::new(state.clone());
        assert_eq!(store.created("first").await.unwrap(), None);
        store.remember_creation("first", "spc_a", start()).await.unwrap();
        let later = start() + Duration::days(CREATIONS_KEPT_DAYS - 1);
        store.remember_creation("second", "spc_b", later).await.unwrap();
        let again = StepStore::new(state.clone());
        assert_eq!(again.created("first").await.unwrap().as_deref(), Some("spc_a"));
        assert_eq!(again.created("second").await.unwrap().as_deref(), Some("spc_b"));

        let later = start() + Duration::days(CREATIONS_KEPT_DAYS);
        for index in 0..MAX_CREATIONS_KEPT {
            let id = format!("more_{index}");
            let at = later + Duration::seconds(index as i64);
            again.remember_creation(&id, "spc_c", at).await.unwrap();
        }
        assert_eq!(again.created("first").await.unwrap(), None, "too old");
        assert_eq!(again.created("second").await.unwrap(), None, "too many since");
        assert_eq!(again.created("more_0").await.unwrap().as_deref(), Some("spc_c"));
    }

    #[test]
    fn a_creation_step_of_an_earlier_release_has_no_id() {
        let text = r#"{"name": "Familia", "color": "green", "created_at": "2026-01-01T00:00:00Z"}"#;
        let step: CreateStep = serde_json::from_str(text).unwrap();
        assert_eq!(step.creation_id, None);
        assert!(!serde_json::to_string(&step).unwrap().contains("creation_id"));
    }
}
