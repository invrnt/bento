//! Snapshot payload (sealed with `SealPurpose::Snapshot`, uploaded as `<uuid4>.bsnap`).
//!
//! ```json
//! {"bento": "sync-snapshot", "v": 1, "snapshot": "<uuid4>", "device": "dev_…", "vault_id": "vlt_…",
//!  "covers_through_message_id": 456, "created_at": "ISO-8601",
//!  "states": [{"entity": "asset", "id": "asset_…", "fields": {…}, "clocks": {"filename": "<hlc>"}}],
//!  "purged": [["asset", "asset_…", "<hlc>"]]}
//! ```
//!
//! A shared space's snapshot (signed by the owner) adds the attribution columns of folders, assets and albums:
//! `"attribution": [{"entity": "asset", "id": "asset_…", "added_by": 7, "deleted_by": null}]`. Personal snapshots
//! never carry the key.
//!
//! A personal snapshot with `space_membership` / `space_invite` entities carries them in `"secret_states"` (same item
//! format as `states`, key omitted when there are none): every release before shared spaces rejects a whole snapshot
//! whose `states` name an entity it does not know, and ignores top-level keys it does not know. An item of
//! `secret_states` this release cannot read is dropped alone.
//!
//! Entities added in 0.9 (`person`, see `NEW_IN_0_9`) travel the same way in `"later_states"` and `"later_purged"`,
//! which releases before 0.9 ignore. Since 0.9, items of `states` and `purged` that name an entity this release does
//! not know are dropped alone instead of rejecting the snapshot.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::sync::{NEW_IN_0_9, SyncEntity, hlc_within, synced_fields};
use bento_ports::spaces::is_secret_entity;
use bento_ports::sync::{AttributionRow, EntityState, PurgedEntry};

use crate::sync::state::format_timestamp;
use crate::sync::status::json_int;

pub const SNAPSHOT_MARKER: &str = "sync-snapshot";
pub const SNAPSHOT_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSnapshot {
    pub snapshot_id: String,
    pub vault_id: String,
    pub device_id: Option<String>,
    pub covers_through_message_id: i64,
    pub states: Vec<EntityState>,
    /// Personal snapshots only: the entities whose secrets live in the key store.
    pub secret_states: Vec<EntityState>,
    pub purged: Vec<PurgedEntry>,
    /// Shared spaces only; empty when the payload has none.
    pub attribution: Vec<AttributionRow>,
}

/// Keyword arguments of [`snapshot_payload`].
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotPayloadInput<'a> {
    pub snapshot_id: &'a str,
    pub device_id: &'a str,
    pub vault_id: &'a str,
    pub covers_through_message_id: i64,
    pub created_at: DateTime<Utc>,
    pub states: &'a [EntityState],
    /// Personal space: entities with secrets (the `secret_states` key is omitted when empty).
    pub secret_states: &'a [EntityState],
    pub purged: &'a [PurgedEntry],
    /// Shared spaces: attribution rows (the `attribution` key is omitted when empty).
    pub attribution: &'a [AttributionRow],
}

fn state_items(states: &[EntityState]) -> Vec<Value> {
    states
        .iter()
        .map(|state| {
            json!({
                "entity": state.entity.as_str(),
                "id": state.entity_id,
                "fields": Value::Object(state.fields.clone()),
                "clocks": state.clocks,
            })
        })
        .collect()
}

fn is_later(entity: &str) -> bool {
    NEW_IN_0_9.iter().any(|later| later.as_str() == entity)
}

pub fn snapshot_payload(input: &SnapshotPayloadInput<'_>) -> Value {
    let purged_item = |(entity, entity_id, hlc): &PurgedEntry| json!([entity, entity_id, hlc]);
    let (later_purged, purged): (Vec<&PurgedEntry>, Vec<&PurgedEntry>) =
        input.purged.iter().partition(|(entity, _, _)| is_later(entity));
    let purged: Vec<Value> = purged.into_iter().map(purged_item).collect();
    let (later_states, states): (Vec<EntityState>, Vec<EntityState>) = input
        .states
        .iter()
        .cloned()
        .partition(|state| is_later(state.entity.as_str()));
    let mut payload = json!({
        "bento": SNAPSHOT_MARKER,
        "v": SNAPSHOT_VERSION,
        "snapshot": input.snapshot_id,
        "device": input.device_id,
        "vault_id": input.vault_id,
        "covers_through_message_id": input.covers_through_message_id,
        "created_at": format_timestamp(input.created_at),
        "states": state_items(&states),
        "purged": purged,
    });
    if !later_states.is_empty() {
        payload["later_states"] = Value::Array(state_items(&later_states));
    }
    if !later_purged.is_empty() {
        payload["later_purged"] = Value::Array(later_purged.into_iter().map(purged_item).collect());
    }
    if !input.secret_states.is_empty() {
        payload["secret_states"] = Value::Array(state_items(input.secret_states));
    }
    if !input.attribution.is_empty() {
        let rows: Vec<Value> = input
            .attribution
            .iter()
            .map(|row| {
                json!({
                    "entity": row.entity.as_str(),
                    "id": row.entity_id,
                    "added_by": row.added_by,
                    "deleted_by": row.deleted_by,
                })
            })
            .collect();
        payload["attribution"] = Value::Array(rows);
    }
    payload
}

fn invalid() -> DomainError {
    DomainError::invalid("Invalid sync snapshot")
}

/// Display text of the scalar values a snapshot carries.
fn display_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        other => other.to_string(),
    }
}

pub fn parse_snapshot(payload: &Value) -> Result<ParsedSnapshot, DomainError> {
    let Some(map) = payload.as_object() else {
        return Err(invalid());
    };
    if map.get("bento").and_then(Value::as_str) != Some(SNAPSHOT_MARKER)
        || map.get("v").and_then(Value::as_i64) != Some(SNAPSHOT_VERSION)
        || map.get("v").is_some_and(Value::is_boolean)
    {
        return Err(invalid());
    }
    parse_body(map).ok_or_else(invalid)
}

/// An item whose `entity` is a string this release does not know (a newer release's entity).
fn names_unknown_entity(entity: Option<&Value>) -> bool {
    entity
        .and_then(Value::as_str)
        .is_some_and(|entity| !entity.is_empty() && entity.parse::<SyncEntity>().is_err())
}

/// The items of an optional key, each kept only when this release can read it.
fn optional_items<T>(map: &Map<String, Value>, key: &str, parse: fn(&Value) -> Option<T>) -> Vec<T> {
    map.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse).collect())
        .unwrap_or_default()
}

fn parse_body(map: &Map<String, Value>) -> Option<ParsedSnapshot> {
    let mut states = map
        .get("states")?
        .as_array()?
        .iter()
        .filter(|item| !names_unknown_entity(item.get("entity")))
        .map(parse_state)
        .collect::<Option<Vec<_>>>()?;
    states.extend(optional_items(map, "later_states", parse_state));
    let secret_states = map
        .get("secret_states")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(parse_state)
                .filter(|state| is_secret_entity(state.entity))
                .collect()
        })
        .unwrap_or_default();
    let mut purged = map
        .get("purged")?
        .as_array()?
        .iter()
        .filter(|item| !names_unknown_entity(item.get(0)))
        .map(parse_purged)
        .collect::<Option<Vec<_>>>()?;
    purged.extend(optional_items(map, "later_purged", parse_purged));
    let attribution = match map.get("attribution") {
        None | Some(Value::Null) => Vec::new(),
        Some(rows) => rows
            .as_array()?
            .iter()
            .map(parse_attribution)
            .collect::<Option<Vec<_>>>()?,
    };
    let device_id = map
        .get("device")
        .and_then(Value::as_str)
        .filter(|device| device.starts_with("dev_"))
        .map(str::to_string);
    Some(ParsedSnapshot {
        snapshot_id: display_str(map.get("snapshot")?),
        vault_id: display_str(map.get("vault_id")?),
        device_id,
        covers_through_message_id: json_int(map.get("covers_through_message_id")?)?,
        states,
        secret_states,
        purged,
        attribution,
    })
}

/// Snapshot contents without clocks that are malformed or later than `limit_ms` (field and clock dropped).
///
/// Returns the kept states, the kept purge records, and how many clocks were dropped.
pub fn trusted_states(
    states: Vec<EntityState>,
    purged: Vec<PurgedEntry>,
    limit_ms: i64,
) -> (Vec<EntityState>, Vec<PurgedEntry>, i64) {
    let mut kept = Vec::with_capacity(states.len());
    let mut dropped: i64 = 0;
    for mut state in states {
        let bad: Vec<String> = state
            .clocks
            .iter()
            .filter(|(_, clock)| !hlc_within(clock, limit_ms))
            .map(|(name, _)| name.clone())
            .collect();
        if !bad.is_empty() {
            dropped += bad.len() as i64;
            for name in &bad {
                state.fields.remove(name);
                state.clocks.remove(name);
            }
        }
        kept.push(state);
    }
    let total = purged.len() as i64;
    let kept_purged: Vec<PurgedEntry> = purged
        .into_iter()
        .filter(|item| hlc_within(&item.2, limit_ms))
        .collect();
    let purged_dropped = total - kept_purged.len() as i64;
    (kept, kept_purged, dropped + purged_dropped)
}

fn is_synced(entity: SyncEntity, name: &str) -> bool {
    synced_fields(entity).iter().any(|allowed| *allowed == name)
}

fn parse_state(item: &Value) -> Option<EntityState> {
    let item = item.as_object()?;
    let entity: SyncEntity = item.get("entity")?.as_str()?.parse().ok()?;
    // Fields a newer peer added are dropped with their clocks, not rejected (forward compatibility).
    let fields: Map<String, Value> = item
        .get("fields")?
        .as_object()?
        .iter()
        .filter(|(name, _)| is_synced(entity, name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let clocks: BTreeMap<String, String> = item
        .get("clocks")?
        .as_object()?
        .iter()
        .filter(|(name, _)| is_synced(entity, name))
        .map(|(name, value)| (name.clone(), display_str(value)))
        .collect();
    let entity_id = display_str(item.get("id")?);
    if entity_id.is_empty() {
        return None;
    }
    Some(EntityState {
        entity,
        entity_id,
        fields,
        clocks,
    })
}

/// A user id of an attribution row: a positive JSON integer or `null`.
fn user_id_of(value: Option<&Value>) -> Option<Option<i64>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(value) => value.as_i64().filter(|user_id| *user_id > 0).map(Some),
    }
}

fn parse_attribution(item: &Value) -> Option<AttributionRow> {
    let item = item.as_object()?;
    let entity: SyncEntity = item.get("entity")?.as_str()?.parse().ok()?;
    if !bento_domain::space_rules::is_attributed(entity) {
        return None;
    }
    let entity_id = item.get("id")?.as_str()?.to_string();
    if entity_id.is_empty() {
        return None;
    }
    Some(AttributionRow {
        entity,
        entity_id,
        added_by: user_id_of(item.get("added_by"))?,
        deleted_by: user_id_of(item.get("deleted_by"))?,
    })
}

fn parse_purged(item: &Value) -> Option<PurgedEntry> {
    let item = item.as_array()?;
    let [entity, entity_id, hlc] = item.as_slice() else {
        return None;
    };
    let entity: SyncEntity = entity.as_str()?.parse().ok()?;
    Some((entity.as_str().to_string(), display_str(entity_id), display_str(hlc)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn folder_state() -> EntityState {
        EntityState {
            entity: SyncEntity::Folder,
            entity_id: "folder_1".into(),
            fields: serde_json::from_value(json!({"name": "A"})).unwrap(),
            clocks: [("name".to_string(), "0001-000000-dev_a".to_string())]
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn people_travel_under_keys_older_releases_ignore_and_unknown_entities_are_dropped_alone() {
        let person = EntityState {
            entity: SyncEntity::Person,
            entity_id: "per_1".into(),
            fields: serde_json::from_value(json!({"name": "Ana"})).unwrap(),
            clocks: [("name".to_string(), "0001-000000-dev_a".to_string())]
                .into_iter()
                .collect(),
        };
        let states = vec![folder_state(), person.clone()];
        let purged = vec![(
            "person".to_string(),
            "per_2".to_string(),
            "0002-000000-dev_a".to_string(),
        )];
        let mut payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: "s1",
            device_id: "dev_a",
            vault_id: "vlt_1",
            covers_through_message_id: 9,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            states: &states,
            secret_states: &[],
            purged: &purged,
            attribution: &[],
        });
        assert_eq!(payload["states"].as_array().unwrap().len(), 1);
        assert_eq!(payload["purged"], json!([]));
        assert_eq!(payload["later_states"][0]["entity"], json!("person"));
        assert_eq!(payload["later_purged"][0][0], json!("person"));
        let parsed = parse_snapshot(&payload).unwrap();
        assert_eq!(parsed.states, vec![folder_state(), person]);
        assert_eq!(parsed.purged, purged);

        payload["states"]
            .as_array_mut()
            .unwrap()
            .push(json!({"entity": "pet", "id": "pet_1", "fields": {}, "clocks": {}}));
        payload["purged"] = json!([["pet", "pet_1", "0003-000000-dev_a"]]);
        assert_eq!(parse_snapshot(&payload).unwrap().states.len(), 2);
    }

    #[test]
    fn snapshot_payload_round_trips_and_drops_fields_this_release_does_not_know() {
        let state = folder_state();
        let purged = vec![(
            "asset".to_string(),
            "asset_9".to_string(),
            "0002-000000-dev_a".to_string(),
        )];
        let states = vec![state.clone()];
        let mut payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: "s1",
            device_id: "dev_a",
            vault_id: "vlt_1",
            covers_through_message_id: 9,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            states: &states,
            secret_states: &[],
            purged: &purged,
            attribution: &[],
        });
        assert!(payload.get("attribution").is_none(), "personal payloads are unchanged");
        let reparsed: Value = serde_json::from_str(&payload.to_string()).unwrap();
        let parsed = parse_snapshot(&reparsed).unwrap();
        assert_eq!(parsed.states, vec![state]);
        assert_eq!(parsed.purged, purged);
        assert_eq!(parsed.covers_through_message_id, 9);
        assert_eq!(parsed.device_id.as_deref(), Some("dev_a"));
        assert_eq!(payload["created_at"], json!("2026-01-01T00:00:00+00:00"));

        // A newer peer's field (and its clock) is dropped; the rest of the state still applies.
        payload["states"][0]["fields"]["future_field"] = json!("x");
        payload["states"][0]["clocks"]["future_field"] = json!("0001-000000-dev_a");
        assert_eq!(parse_snapshot(&payload).unwrap().states, vec![folder_state()]);
    }

    #[test]
    fn shared_snapshots_carry_attribution_rows() {
        let rows = vec![
            AttributionRow {
                entity: SyncEntity::Asset,
                entity_id: "asset_1".into(),
                added_by: Some(7),
                deleted_by: None,
            },
            AttributionRow {
                entity: SyncEntity::Folder,
                entity_id: "fld_1".into(),
                added_by: Some(1),
                deleted_by: Some(7),
            },
        ];
        let payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: "s1",
            device_id: "dev_a",
            vault_id: "spc_x",
            covers_through_message_id: 3,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            states: &[],
            secret_states: &[],
            purged: &[],
            attribution: &rows,
        });
        assert_eq!(
            payload["attribution"][0],
            json!({"entity": "asset", "id": "asset_1", "added_by": 7, "deleted_by": null})
        );
        assert_eq!(parse_snapshot(&payload).unwrap().attribution, rows);

        let mut wrong = payload.clone();
        wrong["attribution"][0]["entity"] = json!("blob");
        assert!(
            parse_snapshot(&wrong).is_err(),
            "only folders, assets and albums are attributed"
        );
        let mut wrong = payload;
        wrong["attribution"][1]["added_by"] = json!("7");
        assert!(parse_snapshot(&wrong).is_err());
    }

    #[test]
    fn s35_r5_secret_states_travel_outside_states_and_are_read_leniently() {
        let membership = EntityState {
            entity: SyncEntity::SpaceMembership,
            entity_id: "spc_1".into(),
            fields: serde_json::from_value(json!({"role": "member"})).unwrap(),
            clocks: [("role".to_string(), "0001-000000-dev_a".to_string())]
                .into_iter()
                .collect(),
        };
        let states = vec![folder_state()];
        let secret_states = vec![membership.clone()];
        let input = SnapshotPayloadInput {
            snapshot_id: "s1",
            device_id: "dev_a",
            vault_id: "vlt_1",
            covers_through_message_id: 3,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            states: &states,
            secret_states: &secret_states,
            purged: &[],
            attribution: &[],
        };
        let without = snapshot_payload(&SnapshotPayloadInput {
            secret_states: &[],
            ..input.clone()
        });
        assert!(without.get("secret_states").is_none(), "nothing changes without them");
        let mut payload = snapshot_payload(&input);
        assert_eq!(
            payload["states"], without["states"],
            "older releases read `states` as before"
        );
        let parsed = parse_snapshot(&payload).unwrap();
        assert_eq!((parsed.states, parsed.secret_states), (states.clone(), secret_states));

        // An unknown or damaged item, and an entity that does not belong there, are dropped alone.
        let folder = payload["states"][0].clone();
        payload["secret_states"].as_array_mut().unwrap().extend([
            json!({"entity": "space_future", "id": "x", "fields": {}, "clocks": {}}),
            json!({"entity": "space_invite"}),
            folder,
        ]);
        let parsed = parse_snapshot(&payload).unwrap();
        assert_eq!(
            (parsed.states, parsed.secret_states),
            (states, vec![membership.clone()])
        );

        // They are still accepted inside `states`.
        let inside = payload["secret_states"][0].clone();
        payload["states"].as_array_mut().unwrap().push(inside);
        assert_eq!(parse_snapshot(&payload).unwrap().states[1], membership);
    }

    #[test]
    fn other_payloads_are_not_snapshots() {
        for payload in [
            json!([]),
            json!({"bento": "sync-batch", "v": 1}),
            json!({"bento": SNAPSHOT_MARKER, "v": 2}),
        ] {
            assert!(parse_snapshot(&payload).is_err());
        }
        let missing = json!({"bento": SNAPSHOT_MARKER, "v": 1, "snapshot": "s", "vault_id": "v"});
        assert!(parse_snapshot(&missing).is_err());
    }

    #[test]
    fn snapshot_states_lose_fields_whose_clocks_run_ahead() {
        let limit = 5_000;
        let ok = format!("{:016}-000000-dev_peer", 4_000);
        let ahead = format!("{:016}-000000-dev_peer", 6_000);
        let state = EntityState {
            entity: SyncEntity::Folder,
            entity_id: "fld_1".into(),
            fields: serde_json::from_value(json!({"name": "A", "parent_id": null})).unwrap(),
            clocks: [
                ("name".to_string(), ok.clone()),
                ("parent_id".to_string(), ahead.clone()),
            ]
            .into_iter()
            .collect(),
        };
        let purged = vec![
            ("asset".to_string(), "asset_old".to_string(), ok.clone()),
            ("asset".to_string(), "asset_future".to_string(), ahead),
            ("asset".to_string(), "asset_bad".to_string(), "not-a-clock".to_string()),
        ];
        let (states, purged, dropped) = trusted_states(vec![state], purged, limit);
        assert_eq!(dropped, 3);
        assert_eq!(Value::Object(states[0].fields.clone()), json!({"name": "A"}));
        assert_eq!(states[0].clocks.keys().collect::<Vec<_>>(), vec!["name"]);
        assert_eq!(purged, vec![("asset".to_string(), "asset_old".to_string(), ok)]);
    }
}
