//! Invitations this person sent and the ones they are joining with (`space_invites`, `space_invite_requests`,
//! `space_joins`), contract `api/shared-spaces-contract.md` § 2.
//!
//! The link secret and the Telegram links live in the key store. `space_invites.sync_link` and `files_link` exist in
//! the schema but are never written: they stay NULL.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};

use bento_domain::errors::DomainError;
use bento_domain::space_invites::{InviteRequestRow, InviteRow, InviteState, JoinRow, JoinState, RequestState};
use bento_ports::spaces::SpaceInviteRepositoryPort;

use crate::db::engine::Database;
use crate::sync::mapping::{parse_db_datetime, to_db_datetime};
use crate::sync::records::{internal_error, run_blocking, session_scope, sql_error};

const INVITE_COLUMNS: &str = "id, space_id, created_at, expires_at, state, approved_user_id, completed_at";
const REQUEST_COLUMNS: &str = "invite_id, user_id, name, username, is_contact, requested_at, state";
const JOIN_COLUMNS: &str = "id, space_id, invite_id, name, color, owner_name, owner_user_id, state, error_code, \
                            created_at, expires_at, updated_at";

/// `SpaceInviteRepositoryPort` over the catalog.
#[derive(Clone)]
pub struct SQLiteSpaceInvites {
    db: Database,
}

impl std::fmt::Debug for SQLiteSpaceInvites {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SQLiteSpaceInvites()")
    }
}

impl SQLiteSpaceInvites {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DomainError> + Send + 'static,
    ) -> Result<T, DomainError> {
        run_blocking(&self.db, move |db| session_scope(db, f)).await
    }
}

/// A row read but not decoded yet: `Err` names its table.
type Decoded<T> = Result<T, &'static str>;

fn datetime(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<DateTime<Utc>>> {
    Ok(parse_db_datetime(&row.get::<_, String>(column)?))
}

fn invite_row(row: &Row<'_>) -> rusqlite::Result<Decoded<InviteRow>> {
    let created_at = datetime(row, "created_at")?;
    let expires_at = datetime(row, "expires_at")?;
    let state = row.get::<_, String>("state")?.parse::<InviteState>().ok();
    let completed_at: Option<String> = row.get("completed_at")?;
    let completed_at = match completed_at {
        None => Some(None),
        Some(text) => parse_db_datetime(&text).map(Some),
    };
    let (Some(created_at), Some(expires_at), Some(state), Some(completed_at)) =
        (created_at, expires_at, state, completed_at)
    else {
        return Ok(Err("space_invites"));
    };
    Ok(Ok(InviteRow {
        id: row.get("id")?,
        space_id: row.get("space_id")?,
        created_at,
        expires_at,
        state,
        approved_user_id: row.get("approved_user_id")?,
        completed_at,
    }))
}

/// What `is_contact` holds when Telegram was not asked: the column, of released catalogs, takes no NULL.
const CONTACT_UNKNOWN: i64 = 2;

fn is_contact(value: i64) -> Option<bool> {
    match value {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn request_row(row: &Row<'_>) -> rusqlite::Result<Decoded<InviteRequestRow>> {
    let requested_at = datetime(row, "requested_at")?;
    let state = row.get::<_, String>("state")?.parse::<RequestState>().ok();
    let (Some(requested_at), Some(state)) = (requested_at, state) else {
        return Ok(Err("space_invite_requests"));
    };
    Ok(Ok(InviteRequestRow {
        invite_id: row.get("invite_id")?,
        user_id: row.get("user_id")?,
        name: row.get("name")?,
        username: row.get("username")?,
        is_contact: is_contact(row.get("is_contact")?),
        requested_at,
        state,
    }))
}

fn join_row(row: &Row<'_>) -> rusqlite::Result<Decoded<JoinRow>> {
    let created_at = datetime(row, "created_at")?;
    let expires_at = datetime(row, "expires_at")?;
    let updated_at = datetime(row, "updated_at")?;
    let state = row.get::<_, String>("state")?.parse::<JoinState>().ok();
    let (Some(created_at), Some(expires_at), Some(updated_at), Some(state)) =
        (created_at, expires_at, updated_at, state)
    else {
        return Ok(Err("space_joins"));
    };
    Ok(Ok(JoinRow {
        id: row.get("id")?,
        space_id: row.get("space_id")?,
        invite_id: row.get("invite_id")?,
        name: row.get("name")?,
        color: row.get("color")?,
        owner_name: row.get("owner_name")?,
        owner_user_id: row.get("owner_user_id")?,
        state,
        error_code: row.get("error_code")?,
        created_at,
        expires_at,
        updated_at,
    }))
}

fn invalid_row(table: &'static str) -> DomainError {
    internal_error(format!("Invalid {table} row"))
}

fn query<T>(
    conn: &Connection,
    sql: &str,
    values: impl rusqlite::Params,
    decode: fn(&Row<'_>) -> rusqlite::Result<Decoded<T>>,
) -> Result<Vec<T>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let rows = statement.query_map(values, decode).map_err(sql_error)?;
    let mut found = Vec::new();
    for row in rows {
        found.push(row.map_err(sql_error)?.map_err(invalid_row)?);
    }
    Ok(found)
}

fn query_one<T>(
    conn: &Connection,
    sql: &str,
    id: &str,
    decode: fn(&Row<'_>) -> rusqlite::Result<Decoded<T>>,
) -> Result<Option<T>, DomainError> {
    conn.query_row(sql, params![id], decode)
        .optional()
        .map_err(sql_error)?
        .transpose()
        .map_err(invalid_row)
}

#[async_trait]
impl SpaceInviteRepositoryPort for SQLiteSpaceInvites {
    async fn invites(&self, space_id: Option<&str>) -> Result<Vec<InviteRow>, DomainError> {
        let space_id = space_id.map(str::to_owned);
        self.run(move |conn| {
            query(
                conn,
                &format!(
                    "SELECT {INVITE_COLUMNS} FROM space_invites WHERE ?1 IS NULL OR space_id = ?1 \
                     ORDER BY created_at DESC, id DESC"
                ),
                params![space_id],
                invite_row,
            )
        })
        .await
    }

    async fn invite(&self, invite_id: &str) -> Result<Option<InviteRow>, DomainError> {
        let invite_id = invite_id.to_owned();
        self.run(move |conn| {
            let sql = format!("SELECT {INVITE_COLUMNS} FROM space_invites WHERE id = ?1");
            query_one(conn, &sql, &invite_id, invite_row)
        })
        .await
    }

    async fn save_invite(&self, invite: &InviteRow) -> Result<(), DomainError> {
        let invite = invite.clone();
        self.run(move |conn| {
            // Not `INSERT OR REPLACE`: that deletes the row first, and its requests with it.
            conn.execute(
                "INSERT INTO space_invites \
                 (id, space_id, created_at, expires_at, state, approved_user_id, completed_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT (id) DO UPDATE SET space_id = excluded.space_id, created_at = excluded.created_at, \
                 expires_at = excluded.expires_at, state = excluded.state, \
                 approved_user_id = excluded.approved_user_id, completed_at = excluded.completed_at",
                params![
                    invite.id,
                    invite.space_id,
                    to_db_datetime(&invite.created_at),
                    to_db_datetime(&invite.expires_at),
                    invite.state.as_str(),
                    invite.approved_user_id,
                    invite.completed_at.as_ref().map(to_db_datetime),
                ],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
    }

    async fn requests(&self, invite_id: &str) -> Result<Vec<InviteRequestRow>, DomainError> {
        let invite_id = invite_id.to_owned();
        self.run(move |conn| {
            query(
                conn,
                &format!(
                    "SELECT {REQUEST_COLUMNS} FROM space_invite_requests WHERE invite_id = ?1 \
                     ORDER BY requested_at, user_id"
                ),
                params![invite_id],
                request_row,
            )
        })
        .await
    }

    async fn save_request(&self, request: &InviteRequestRow) -> Result<(), DomainError> {
        let request = request.clone();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO space_invite_requests \
                 (invite_id, user_id, name, username, is_contact, requested_at, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT (invite_id, user_id) DO UPDATE SET name = excluded.name, username = excluded.username, \
                 is_contact = excluded.is_contact, requested_at = excluded.requested_at, state = excluded.state",
                params![
                    request.invite_id,
                    request.user_id,
                    request.name,
                    request.username,
                    request.is_contact.map_or(CONTACT_UNKNOWN, i64::from),
                    to_db_datetime(&request.requested_at),
                    request.state.as_str(),
                ],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
    }

    async fn joins(&self) -> Result<Vec<JoinRow>, DomainError> {
        self.run(|conn| {
            let sql = format!("SELECT {JOIN_COLUMNS} FROM space_joins ORDER BY created_at DESC, id DESC");
            query(conn, &sql, [], join_row)
        })
        .await
    }

    async fn join(&self, join_id: &str) -> Result<Option<JoinRow>, DomainError> {
        let join_id = join_id.to_owned();
        self.run(move |conn| {
            let sql = format!("SELECT {JOIN_COLUMNS} FROM space_joins WHERE id = ?1");
            query_one(conn, &sql, &join_id, join_row)
        })
        .await
    }

    async fn save_join(&self, join: &JoinRow) -> Result<(), DomainError> {
        let join = join.clone();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO space_joins \
                 (id, space_id, invite_id, name, color, owner_name, owner_user_id, state, error_code, created_at, \
                 expires_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT (id) DO UPDATE SET space_id = excluded.space_id, invite_id = excluded.invite_id, \
                 name = excluded.name, color = excluded.color, owner_name = excluded.owner_name, \
                 owner_user_id = excluded.owner_user_id, state = excluded.state, error_code = excluded.error_code, \
                 created_at = excluded.created_at, expires_at = excluded.expires_at, updated_at = excluded.updated_at",
                params![
                    join.id,
                    join.space_id,
                    join.invite_id,
                    join.name,
                    join.color,
                    join.owner_name,
                    join.owner_user_id,
                    join.state.as_str(),
                    join.error_code,
                    to_db_datetime(&join.created_at),
                    to_db_datetime(&join.expires_at),
                    to_db_datetime(&join.updated_at),
                ],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
    }

    async fn delete_join(&self, join_id: &str) -> Result<(), DomainError> {
        let join_id = join_id.to_owned();
        self.run(move |conn| {
            conn.execute("DELETE FROM space_joins WHERE id = ?1", params![join_id])
                .map_err(sql_error)?;
            Ok(())
        })
        .await
    }
}
