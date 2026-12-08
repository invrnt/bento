//! Port of `bento/application/photo_selection.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Server-side photo selections (`POST /photos/selection`): "select all / a day / a month" over items the client
//! never loaded. In memory only (process-local), short-lived, bounded in size and number.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_ports::repositories::ClockPort;

pub const SELECTION_TTL: Duration = Duration::minutes(10);
pub const MAX_SELECTION_IDS: i64 = 100_000;
pub const MAX_SELECTIONS: i64 = 32;

/// `SelectionNotFoundError` code.
pub const SELECTION_NOT_FOUND: &str = "selection_not_found";

fn details(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `SelectionNotFoundError(selection_id)`.
pub fn selection_not_found_error(selection_id: &str) -> DomainError {
    DomainError {
        code: SELECTION_NOT_FOUND.to_string(),
        message: "Selection not found or expired".to_string(),
        details: details(json!({ "selection_id": selection_id })),
    }
}

fn validation_failed(message: &str, extra: Value) -> DomainError {
    DomainError {
        code: "validation_failed".to_string(),
        message: message.to_string(),
        details: details(extra),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoSelection {
    pub id: String,
    pub asset_ids: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

impl PhotoSelection {
    pub fn count(&self) -> i64 {
        self.asset_ids.len() as i64
    }
}

/// Keyword arguments of `PhotoSelectionStore(...)` with their Python defaults.
#[derive(Debug, Clone, Copy)]
pub struct PhotoSelectionStoreOptions {
    pub ttl: Duration,
    pub max_ids: i64,
    pub max_selections: i64,
}

impl Default for PhotoSelectionStoreOptions {
    fn default() -> Self {
        Self {
            ttl: SELECTION_TTL,
            max_ids: MAX_SELECTION_IDS,
            max_selections: MAX_SELECTIONS,
        }
    }
}

pub struct PhotoSelectionStore {
    clock: Arc<dyn ClockPort>,
    ttl: Duration,
    max_ids: i64,
    max_selections: i64,
    /// Insertion order (oldest first), like the Python `OrderedDict`.
    selections: Mutex<VecDeque<PhotoSelection>>,
}

impl PhotoSelectionStore {
    pub fn new(clock: Arc<dyn ClockPort>, options: PhotoSelectionStoreOptions) -> Self {
        Self {
            clock,
            ttl: options.ttl,
            max_ids: options.max_ids,
            max_selections: options.max_selections,
            selections: Mutex::new(VecDeque::new()),
        }
    }

    pub fn max_ids(&self) -> i64 {
        self.max_ids
    }

    pub fn create(&self, asset_ids: &[String]) -> Result<PhotoSelection, DomainError> {
        let mut seen: HashSet<&str> = HashSet::with_capacity(asset_ids.len());
        let mut unique: Vec<String> = Vec::with_capacity(asset_ids.len());
        for asset_id in asset_ids {
            if seen.insert(asset_id.as_str()) {
                unique.push(asset_id.clone());
            }
        }
        if unique.len() as i64 > self.max_ids {
            return Err(validation_failed(
                "Selection is too large",
                json!({ "count": unique.len(), "max": self.max_ids }),
            ));
        }
        let selection = PhotoSelection {
            id: format!("sel_{}", token_urlsafe_16()),
            asset_ids: unique,
            expires_at: self.clock.now() + self.ttl,
        };
        let mut selections = self.selections.lock();
        self.expire(&mut selections);
        selections.retain(|item| item.id != selection.id);
        selections.push_back(selection.clone());
        while selections.len() as i64 > self.max_selections {
            selections.pop_front();
        }
        Ok(selection)
    }

    pub fn get(&self, selection_id: &str) -> Result<PhotoSelection, DomainError> {
        let found = {
            let mut selections = self.selections.lock();
            self.expire(&mut selections);
            selections.iter().find(|item| item.id == selection_id).cloned()
        };
        found.ok_or_else(|| selection_not_found_error(selection_id))
    }

    fn expire(&self, selections: &mut VecDeque<PhotoSelection>) {
        let now = self.clock.now();
        selections.retain(|item| item.expires_at > now);
    }
}

/// `secrets.token_urlsafe(16)`: 16 random bytes, URL-safe base64 without padding.
fn token_urlsafe_16() -> String {
    let bytes: [u8; 16] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Clock {
        value: Mutex<DateTime<Utc>>,
    }

    impl Clock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                value: Mutex::new(DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z").unwrap().into()),
            })
        }

        fn advance(&self, delta: Duration) {
            let mut value = self.value.lock();
            *value = *value + delta;
        }
    }

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            *self.value.lock()
        }
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn selection_dedupes_ids_keeps_order_and_expires_after_the_ttl() {
        let clock = Clock::new();
        let store = PhotoSelectionStore::new(clock.clone(), PhotoSelectionStoreOptions::default());
        let selection = store.create(&ids(&["a", "b", "a", "c"])).unwrap();
        assert_eq!(selection.asset_ids, ids(&["a", "b", "c"]));
        assert_eq!(selection.count(), 3);
        assert!(selection.id.starts_with("sel_"));
        clock.advance(Duration::minutes(9));
        assert_eq!(store.get(&selection.id).unwrap().asset_ids, ids(&["a", "b", "c"]));
        clock.advance(Duration::minutes(2));
        assert_eq!(store.get(&selection.id).unwrap_err().code, SELECTION_NOT_FOUND);
    }

    #[test]
    fn selection_size_and_count_are_bounded() {
        let store = PhotoSelectionStore::new(
            Clock::new(),
            PhotoSelectionStoreOptions {
                max_ids: 3,
                max_selections: 2,
                ..Default::default()
            },
        );
        assert_eq!(
            store.create(&ids(&["a", "b", "c", "d"])).unwrap_err().code,
            "validation_failed"
        );
        let first = store.create(&ids(&["a"])).unwrap();
        let second = store.create(&ids(&["b"])).unwrap();
        let third = store.create(&ids(&["c"])).unwrap();
        assert_eq!(store.get(&first.id).unwrap_err().code, SELECTION_NOT_FOUND);
        assert_eq!(store.get(&second.id).unwrap().asset_ids, ids(&["b"]));
        assert_eq!(store.get(&third.id).unwrap().asset_ids, ids(&["c"]));
    }
}
