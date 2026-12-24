//! `spaces` rows and the member registry of shared spaces (`space_members`, `spaces.owner_user_id` and the owner key
//! anchor `space_sync_state[OWNER_KEYS_STATE]`), contract `api/shared-spaces-contract.md` § 2 and § 10.

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::space_membership::OwnerKeys;
use bento_domain::space_rules::{KeysEffect, MemberRecord, Registry};
use bento_domain::spaces::{OWNER_KEYS_STATE, PERSONAL_SPACE_ID, SpaceKind, SpaceRole, SpaceRow, SpaceState};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::vault::VaultUsage;
use bento_ports::spaces::{SpaceRegistryPort, SpaceRepositoryPort, StateWrite};

use crate::db::engine::Database;
use crate::sync::mapping::{parse_db_datetime, to_db_datetime};
use crate::sync::records::{
    Now, begin_write, delete_state, get_state, internal_error, put_state, run_blocking, session_scope, sql_error,
    system_now_fn,
};

const LOGGER: &str = "bento.spaces.repository";
pub const SPACE_MEMBER_NOT_FOUND: &str = "space_member_not_found";

const SPACE_COLUMNS: &str = "id, kind, name, color, role, owner_user_id, files_channel_id, sync_channel_id, state, \
                             created_at, joined_at, ended_at, notify";
const MEMBER_COLUMNS: &str = "m.space_id, m.user_id, m.name, m.username, m.role, m.sign_pub, m.box_pub, \
                              m.key_version, m.added_at, m.removed_at, m.left_at, m.verified_fingerprint";

/// `SpaceRepositoryPort` and `SpaceRegistryPort` over the catalog.
#[derive(Clone)]
pub struct SQLiteSpaceRepository {
    db: Database,
    now: Now,
}

impl std::fmt::Debug for SQLiteSpaceRepository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SQLiteSpaceRepository()")
    }
}

impl SQLiteSpaceRepository {
    pub fn new(db: Database) -> Self {
        Self::with_now(db, system_now_fn())
    }

    /// With an injectable clock for `updated_at` (tests).
    pub fn with_now(db: Database, now: Now) -> Self {
        Self { db, now }
    }
}

fn member_not_found(space_id: &str, user_id: Option<i64>) -> DomainError {
    let mut details = Map::new();
    details.insert("space_id".into(), Value::from(space_id));
    if let Some(user_id) = user_id {
        details.insert("user_id".into(), Value::from(user_id));
    }
    DomainError::new(SPACE_MEMBER_NOT_FOUND, "Space member not found", details)
}

fn invalid_space_row() -> DomainError {
    internal_error("Invalid spaces row")
}

fn optional_datetime(text: Option<String>) -> Result<Option<DateTime<Utc>>, ()> {
    match text {
        None => Ok(None),
        Some(text) => parse_db_datetime(&text).map(Some).ok_or(()),
    }
}

// Spaces -----------------------------------------------------------------------------------------------------

struct RawSpace {
    id: String,
    kind: String,
    name: Option<String>,
    color: Option<String>,
    role: String,
    owner_user_id: Option<i64>,
    files_channel_id: Option<i64>,
    sync_channel_id: Option<i64>,
    state: String,
    created_at: String,
    joined_at: Option<String>,
    ended_at: Option<String>,
    notify: bool,
}

fn raw_space(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSpace> {
    Ok(RawSpace {
        id: row.get(0)?,
        kind: row.get(1)?,
        name: row.get(2)?,
        color: row.get(3)?,
        role: row.get(4)?,
        owner_user_id: row.get(5)?,
        files_channel_id: row.get(6)?,
        sync_channel_id: row.get(7)?,
        state: row.get(8)?,
        created_at: row.get(9)?,
        joined_at: row.get(10)?,
        ended_at: row.get(11)?,
        notify: row.get(12)?,
    })
}

fn space_row(raw: RawSpace) -> Result<SpaceRow, DomainError> {
    Ok(SpaceRow {
        kind: raw.kind.parse::<SpaceKind>().map_err(|_| invalid_space_row())?,
        role: raw.role.parse::<SpaceRole>().map_err(|_| invalid_space_row())?,
        state: raw.state.parse::<SpaceState>().map_err(|_| invalid_space_row())?,
        created_at: parse_db_datetime(&raw.created_at).ok_or_else(invalid_space_row)?,
        joined_at: optional_datetime(raw.joined_at).map_err(|_| invalid_space_row())?,
        ended_at: optional_datetime(raw.ended_at).map_err(|_| invalid_space_row())?,
        space_id: raw.id,
        name: raw.name,
        color: raw.color,
        owner_user_id: raw.owner_user_id,
        files_channel_id: raw.files_channel_id,
        sync_channel_id: raw.sync_channel_id,
        notify: raw.notify,
    })
}

fn load_space(conn: &Connection, space_id: &str) -> Result<Option<SpaceRow>, DomainError> {
    let sql = format!("SELECT {SPACE_COLUMNS} FROM spaces WHERE id = ?");
    conn.query_row(&sql, [space_id], raw_space)
        .optional()
        .map_err(sql_error)?
        .map(space_row)
        .transpose()
}

fn list_spaces(conn: &Connection) -> Result<Vec<SpaceRow>, DomainError> {
    let sql = format!(
        "SELECT {SPACE_COLUMNS} FROM spaces \
         ORDER BY CASE WHEN kind = 'personal' THEN 0 ELSE 1 END, joined_at IS NULL, joined_at, created_at, id"
    );
    let mut statement = conn.prepare(&sql).map_err(sql_error)?;
    let raws = statement
        .query_map([], raw_space)
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)?;
    raws.into_iter().map(space_row).collect()
}

fn upsert_space(conn: &Connection, row: &SpaceRow, now: &DateTime<Utc>) -> Result<(), DomainError> {
    let datetime = |value: &Option<DateTime<Utc>>| value.as_ref().map(to_db_datetime);
    conn.execute(
        "INSERT INTO spaces (id, kind, name, color, role, owner_user_id, files_channel_id, sync_channel_id, state, \
         created_at, joined_at, ended_at, notify, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT (id) DO UPDATE SET kind = excluded.kind, name = excluded.name, color = excluded.color, \
         role = excluded.role, owner_user_id = excluded.owner_user_id, files_channel_id = excluded.files_channel_id, \
         sync_channel_id = excluded.sync_channel_id, state = excluded.state, created_at = excluded.created_at, \
         joined_at = excluded.joined_at, ended_at = excluded.ended_at, updated_at = excluded.updated_at",
        params![
            row.space_id,
            row.kind.as_str(),
            row.name,
            row.color,
            row.role.as_str(),
            row.owner_user_id,
            row.files_channel_id,
            row.sync_channel_id,
            row.state.as_str(),
            to_db_datetime(&row.created_at),
            datetime(&row.joined_at),
            datetime(&row.ended_at),
            row.notify,
            to_db_datetime(now),
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn owner_user_id(conn: &Connection, space_id: &str) -> Result<Option<i64>, DomainError> {
    Ok(conn
        .query_row("SELECT owner_user_id FROM spaces WHERE id = ?", [space_id], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .optional()
        .map_err(sql_error)?
        .flatten())
}

// Members ----------------------------------------------------------------------------------------------------

struct RawMember {
    space_id: String,
    user_id: i64,
    name: String,
    username: Option<String>,
    role: String,
    sign_pub: String,
    box_pub: String,
    key_version: i64,
    added_at: String,
    removed_at: Option<String>,
    left_at: Option<String>,
    verified_fingerprint: Option<String>,
}

fn raw_member(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawMember> {
    Ok(RawMember {
        space_id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        username: row.get(3)?,
        role: row.get(4)?,
        sign_pub: row.get(5)?,
        box_pub: row.get(6)?,
        key_version: row.get(7)?,
        added_at: row.get(8)?,
        removed_at: row.get(9)?,
        left_at: row.get(10)?,
        verified_fingerprint: row.get(11)?,
    })
}

/// `None` (with a warning) for a row whose keys, role or timestamps do not decode.
fn member_record(raw: RawMember) -> Option<MemberRecord> {
    let decoded = (|| {
        Some(MemberRecord {
            role: raw.role.parse::<SpaceRole>().ok()?,
            sign_pub: b64url_decode(&raw.sign_pub).ok()?,
            box_pub: b64url_decode(&raw.box_pub).ok()?,
            added_at: parse_db_datetime(&raw.added_at)?,
            removed_at: optional_datetime(raw.removed_at.clone()).ok()?,
            left_at: optional_datetime(raw.left_at.clone()).ok()?,
            space_id: raw.space_id.clone(),
            user_id: raw.user_id,
            name: raw.name.clone(),
            username: raw.username.clone(),
            key_version: raw.key_version,
            verified_fingerprint: raw.verified_fingerprint.clone(),
        })
    })();
    if decoded.is_none() {
        tracing::warn!(target: LOGGER, user_id = raw.user_id, "Skipped a space member row that does not decode");
    }
    decoded
}

/// Members of `space_id` matching `filter` (an SQL condition on `m`), owner first, then by `added_at`.
fn load_members(
    conn: &Connection,
    space_id: &str,
    filter: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<MemberRecord>, DomainError> {
    let sql = format!(
        "SELECT {MEMBER_COLUMNS} FROM space_members m LEFT JOIN spaces s ON s.id = m.space_id \
         WHERE m.space_id = ?1 {filter} \
         ORDER BY CASE WHEN m.user_id = s.owner_user_id OR m.role = 'owner' THEN 0 ELSE 1 END, m.added_at, m.user_id"
    );
    let mut all: Vec<&dyn rusqlite::ToSql> = vec![&space_id];
    all.extend_from_slice(params);
    let mut statement = conn.prepare(&sql).map_err(sql_error)?;
    let raws = statement
        .query_map(all.as_slice(), raw_member)
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)?;
    Ok(raws.into_iter().filter_map(member_record).collect())
}

fn load_member(conn: &Connection, space_id: &str, user_id: i64) -> Result<Option<MemberRecord>, DomainError> {
    Ok(load_members(conn, space_id, "AND m.user_id = ?2", &[&user_id])?
        .into_iter()
        .next())
}

// Owner key anchor -------------------------------------------------------------------------------------------

fn load_owner_keys(conn: &Connection, space_id: &str) -> Result<Option<OwnerKeys>, DomainError> {
    let Some(text) = get_state(conn, OWNER_KEYS_STATE, space_id)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&text).map_err(|_| DomainError::integrity("space_owner_keys"))?;
    OwnerKeys::from_json(&value)
        .map(Some)
        .map_err(|_| DomainError::integrity("space_owner_keys"))
}

/// Merge `owner` into the stored anchor and write it back. Fails with `IntegrityError` on a conflict.
fn merge_owner_keys(
    conn: &Connection,
    space_id: &str,
    owner: &OwnerKeys,
    now: &DateTime<Utc>,
) -> Result<OwnerKeys, DomainError> {
    let merged = match load_owner_keys(conn, space_id)? {
        Some(existing) => existing.merge(owner)?,
        None => owner.clone(),
    };
    let text = serde_json::to_string(&merged.to_json()).map_err(|_| internal_error("Owner keys are not JSON"))?;
    put_state(conn, OWNER_KEYS_STATE, &text, now, space_id)?;
    Ok(merged)
}

fn apply_effect(
    conn: &Connection,
    space_id: &str,
    effect: &KeysEffect,
    at: &DateTime<Utc>,
    now: &DateTime<Utc>,
    state: &[StateWrite],
) -> Result<(), DomainError> {
    begin_write(conn)?;
    if let Some(rekey) = &effect.rekey {
        conn.execute(
            "UPDATE space_members SET key_version = ?1, sign_pub = ?2, box_pub = ?3 \
             WHERE space_id = ?4 AND user_id = ?5",
            params![
                rekey.key_version,
                b64url_encode(&rekey.sign_pub),
                b64url_encode(&rekey.box_pub),
                space_id,
                effect.sender_user_id,
            ],
        )
        .map_err(sql_error)?;
        if owner_user_id(conn, space_id)? == Some(effect.sender_user_id) {
            let added = OwnerKeys {
                user_id: effect.sender_user_id,
                key_version: rekey.key_version,
                keys: BTreeMap::from([(rekey.key_version, rekey.sign_pub.clone())]),
            };
            merge_owner_keys(conn, space_id, &added, now)?;
        }
    }
    if let Some(readmission) = &effect.readmission {
        conn.execute(
            "UPDATE space_members SET key_version = ?1, sign_pub = ?2, box_pub = ?3 \
             WHERE space_id = ?4 AND user_id = ?5",
            params![
                readmission.key_version,
                b64url_encode(&readmission.sign_pub),
                b64url_encode(&readmission.box_pub),
                space_id,
                readmission.user_id,
            ],
        )
        .map_err(sql_error)?;
    }
    let removed_at = to_db_datetime(at);
    for user_id in &effect.removed_user_ids {
        conn.execute(
            "UPDATE space_members SET removed_at = ?1 WHERE space_id = ?2 AND user_id = ?3 AND removed_at IS NULL",
            params![removed_at, space_id, user_id],
        )
        .map_err(sql_error)?;
    }
    for (key, value) in state {
        match value {
            Some(value) => put_state(conn, key, value, now, space_id)?,
            None => delete_state(conn, key, space_id)?,
        }
    }
    Ok(())
}

// Ports ------------------------------------------------------------------------------------------------------

#[async_trait]
impl SpaceRepositoryPort for SQLiteSpaceRepository {
    async fn get(&self, space_id: &str) -> Result<Option<SpaceRow>, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| load_space(conn, &space_id))
        })
        .await
    }

    async fn list(&self) -> Result<Vec<SpaceRow>, DomainError> {
        run_blocking(&self.db, |db| session_scope(db, list_spaces)).await
    }

    async fn upsert(&self, row: &SpaceRow) -> Result<(), DomainError> {
        let row = row.clone();
        let now = (self.now)();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| upsert_space(conn, &row, &now))
        })
        .await
    }

    async fn set_state(
        &self,
        space_id: &str,
        state: SpaceState,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let space_id = space_id.to_owned();
        let now = (self.now)();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let changed = conn
                    .execute(
                        "UPDATE spaces SET state = ?1, ended_at = ?2, updated_at = ?3 WHERE id = ?4",
                        params![
                            state.as_str(),
                            ended_at.as_ref().map(to_db_datetime),
                            to_db_datetime(&now),
                            space_id
                        ],
                    )
                    .map_err(sql_error)?;
                if changed == 0 {
                    return Err(DomainError::space_not_found(&space_id));
                }
                Ok(())
            })
        })
        .await
    }

    async fn set_notify(&self, space_id: &str, notify: bool) -> Result<(), DomainError> {
        let space_id = space_id.to_owned();
        let now = (self.now)();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let changed = conn
                    .execute(
                        "UPDATE spaces SET notify = ?1, updated_at = ?2 WHERE id = ?3",
                        params![notify, to_db_datetime(&now), space_id],
                    )
                    .map_err(sql_error)?;
                if changed == 0 {
                    return Err(DomainError::space_not_found(&space_id));
                }
                Ok(())
            })
        })
        .await
    }

    async fn usage(&self, space_id: &str) -> Result<VaultUsage, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.query_row(
                    "SELECT count(*), CAST(total(size_bytes) AS INTEGER) FROM assets \
                     WHERE space_id = ?1 AND deleted_at IS NULL",
                    [&space_id],
                    |row| {
                        Ok(VaultUsage {
                            files: row.get(0)?,
                            bytes: row.get(1)?,
                        })
                    },
                )
                .map_err(sql_error)
            })
        })
        .await
    }

    async fn delete(&self, space_id: &str) -> Result<(), DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            return Err(DomainError::validation_failed(
                "The personal space cannot be deleted",
                None,
            ));
        }
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                for sql in [
                    "DELETE FROM space_invite_requests WHERE invite_id IN \
                     (SELECT id FROM space_invites WHERE space_id = ?1)",
                    "DELETE FROM space_invites WHERE space_id = ?1",
                    "DELETE FROM space_members WHERE space_id = ?1",
                    "DELETE FROM spaces WHERE id = ?1",
                ] {
                    conn.execute(sql, params![space_id]).map_err(sql_error)?;
                }
                Ok(())
            })
        })
        .await
    }
}

#[async_trait]
impl SpaceRegistryPort for SQLiteSpaceRepository {
    async fn registry(&self, space_id: &str) -> Result<Registry, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let owner_user_id = owner_user_id(conn, &space_id)?.unwrap_or(0);
                let members = load_members(conn, &space_id, "", &[])?
                    .into_iter()
                    .map(|record| (record.user_id, record.entry()))
                    .collect();
                let owner_keys = load_owner_keys(conn, &space_id)?
                    .map(|owner| owner.keys)
                    .unwrap_or_default();
                Ok(Registry {
                    space_id: space_id.clone(),
                    owner_user_id,
                    members,
                    owner_keys,
                })
            })
        })
        .await
    }

    async fn member(&self, space_id: &str, user_id: i64) -> Result<Option<MemberRecord>, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| load_member(conn, &space_id, user_id))
        })
        .await
    }

    async fn members(&self, space_id: &str, include_former: bool) -> Result<Vec<MemberRecord>, DomainError> {
        let space_id = space_id.to_owned();
        let filter = if include_former {
            ""
        } else {
            "AND m.removed_at IS NULL AND m.left_at IS NULL"
        };
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| load_members(conn, &space_id, filter, &[]))
        })
        .await
    }

    async fn owner(&self, space_id: &str) -> Result<MemberRecord, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let owner = owner_user_id(conn, &space_id)?.ok_or_else(|| member_not_found(&space_id, None))?;
                load_member(conn, &space_id, owner)?.ok_or_else(|| member_not_found(&space_id, Some(owner)))
            })
        })
        .await
    }

    async fn set_verified(&self, space_id: &str, user_id: i64, fingerprint: Option<&str>) -> Result<(), DomainError> {
        let space_id = space_id.to_owned();
        let fingerprint = fingerprint.map(str::to_owned);
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let changed = conn
                    .execute(
                        "UPDATE space_members SET verified_fingerprint = ?1 WHERE space_id = ?2 AND user_id = ?3",
                        params![fingerprint, space_id, user_id],
                    )
                    .map_err(sql_error)?;
                if changed == 0 {
                    return Err(member_not_found(&space_id, Some(user_id)));
                }
                Ok(())
            })
        })
        .await
    }

    async fn apply_keys_effect(
        &self,
        space_id: &str,
        effect: &KeysEffect,
        at: DateTime<Utc>,
        state: &[StateWrite],
    ) -> Result<(), DomainError> {
        let space_id = space_id.to_owned();
        let (effect, state) = (effect.clone(), state.to_vec());
        let now = (self.now)();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| apply_effect(conn, &space_id, &effect, &at, &now, &state))
        })
        .await
    }

    async fn owner_keys(&self, space_id: &str) -> Result<Option<OwnerKeys>, DomainError> {
        let space_id = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| load_owner_keys(conn, &space_id))
        })
        .await
    }

    async fn anchor_owner_keys(&self, space_id: &str, owner: &OwnerKeys) -> Result<OwnerKeys, DomainError> {
        let space_id = space_id.to_owned();
        let owner = owner.clone();
        let now = (self.now)();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                begin_write(conn)?;
                let merged = merge_owner_keys(conn, &space_id, &owner, &now)?;
                conn.execute(
                    "UPDATE spaces SET owner_user_id = ?1, updated_at = ?2 WHERE id = ?3",
                    params![merged.user_id, to_db_datetime(&now), space_id],
                )
                .map_err(sql_error)?;
                Ok(merged)
            })
        })
        .await
    }
}
