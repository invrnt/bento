//! SQLite `SpaceSocialPort`: likes and comments of shared spaces (migration 0022). Rows come from `.bsoc` documents
//! (and this device's outbox), never from change capture, so plain SQL outside the change-capturing session helpers.

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::space_social::{
    SocialApplied, SocialOp, SpaceComment, may_delete_comment, may_edit_comment, replaces,
};
use bento_ports::space_social::{SocialSigner, SpaceSocialPort};

use crate::db::engine::{Database, DbError};
use crate::db::models::format_datetime;

const COMMENT_COLUMNS: &str = "id, asset_id, author_user_id, text, created_hlc, edited, message_id, deleted_by_user_id";

#[derive(Clone)]
pub struct SQLiteSpaceSocial {
    db: Database,
}

impl SQLiteSpaceSocial {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Applied,
    /// Already as the op says (the same op twice, or an older clock).
    Unchanged,
    Refused,
}

fn comment_from_row(row: &Row<'_>) -> rusqlite::Result<SpaceComment> {
    Ok(SpaceComment {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        author_user_id: row.get(2)?,
        text: row.get(3)?,
        created_hlc: row.get(4)?,
        edited: row.get(5)?,
        message_id: row.get(6)?,
        deleted_by_user_id: row.get(7)?,
    })
}

fn find_comment(conn: &Connection, space_id: &str, comment_id: &str) -> rusqlite::Result<Option<SpaceComment>> {
    conn.query_row(
        &format!("SELECT {COMMENT_COLUMNS} FROM space_comments WHERE space_id = ? AND id = ?"),
        [space_id, comment_id],
        comment_from_row,
    )
    .optional()
}

/// The message id of a row that had none: this device's own op, met in the channel.
fn claim_message(current: Option<i64>, incoming: Option<i64>) -> Option<i64> {
    match (current, incoming) {
        (None, Some(message_id)) => Some(message_id),
        _ => None,
    }
}

fn apply_like(
    conn: &Connection,
    space_id: &str,
    signer: SocialSigner,
    message_id: Option<i64>,
    asset_id: &str,
    liked: bool,
    hlc: &str,
) -> rusqlite::Result<Outcome> {
    let current: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT hlc, message_id FROM space_likes WHERE space_id = ? AND asset_id = ? AND user_id = ?",
            params![space_id, asset_id, signer.user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match &current {
        Some((current_hlc, current_message)) if !replaces(Some(current_hlc), hlc) => {
            if current_hlc == hlc
                && let Some(message_id) = claim_message(*current_message, message_id)
            {
                conn.execute(
                    "UPDATE space_likes SET message_id = ? WHERE space_id = ? AND asset_id = ? AND user_id = ?",
                    params![message_id, space_id, asset_id, signer.user_id],
                )?;
            }
            Ok(Outcome::Unchanged)
        }
        _ => {
            conn.execute(
                "INSERT INTO space_likes (space_id, asset_id, user_id, liked, hlc, message_id) \
                 VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (space_id, asset_id, user_id) \
                 DO UPDATE SET liked = excluded.liked, hlc = excluded.hlc, message_id = excluded.message_id",
                params![space_id, asset_id, signer.user_id, liked, hlc, message_id],
            )?;
            Ok(Outcome::Applied)
        }
    }
}

fn apply_op(
    conn: &Connection,
    space_id: &str,
    signer: SocialSigner,
    message_id: Option<i64>,
    op: &SocialOp,
) -> rusqlite::Result<Outcome> {
    match op {
        SocialOp::Like { asset_id, on, hlc } => apply_like(conn, space_id, signer, message_id, asset_id, *on, hlc),
        SocialOp::Comment {
            comment_id,
            asset_id,
            text,
            hlc,
        } => {
            if let Some(existing) = find_comment(conn, space_id, comment_id)? {
                // The first creation in the channel names the author; a second one is somebody's replay.
                if existing.author_user_id != signer.user_id || existing.created_hlc != *hlc {
                    return Ok(Outcome::Refused);
                }
                if let Some(message_id) = claim_message(existing.message_id, message_id) {
                    conn.execute(
                        "UPDATE space_comments SET message_id = ? WHERE space_id = ? AND id = ?",
                        params![message_id, space_id, comment_id],
                    )?;
                }
                return Ok(Outcome::Unchanged);
            }
            conn.execute(
                "INSERT INTO space_comments (space_id, id, asset_id, author_user_id, text, created_hlc, text_hlc, \
                 edited, message_id, deleted_by_user_id) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, NULL)",
                params![
                    space_id,
                    comment_id,
                    asset_id,
                    signer.user_id,
                    text,
                    hlc,
                    hlc,
                    message_id
                ],
            )?;
            Ok(Outcome::Applied)
        }
        SocialOp::CommentEdit { comment_id, text, hlc } => {
            let Some(existing) = find_comment(conn, space_id, comment_id)? else {
                return Ok(Outcome::Refused);
            };
            if !may_edit_comment(existing.author_user_id, signer.user_id) {
                return Ok(Outcome::Refused);
            }
            // A delete wins over any edit, whatever the clocks say.
            if existing.is_deleted() {
                return Ok(Outcome::Unchanged);
            }
            let changed = conn.execute(
                "UPDATE space_comments SET text = ?, text_hlc = ?, edited = 1 \
                 WHERE space_id = ? AND id = ? AND text_hlc < ?",
                params![text, hlc, space_id, comment_id, hlc],
            )?;
            Ok(if changed > 0 {
                Outcome::Applied
            } else {
                Outcome::Unchanged
            })
        }
        SocialOp::CommentDelete { comment_id, .. } => {
            let Some(existing) = find_comment(conn, space_id, comment_id)? else {
                return Ok(Outcome::Refused);
            };
            if !may_delete_comment(existing.author_user_id, signer.user_id, signer.owner_user_id) {
                return Ok(Outcome::Refused);
            }
            if existing.is_deleted() {
                return Ok(Outcome::Unchanged);
            }
            conn.execute(
                "UPDATE space_comments SET text = NULL, deleted_by_user_id = ? WHERE space_id = ? AND id = ?",
                params![signer.user_id, space_id, comment_id],
            )?;
            Ok(Outcome::Applied)
        }
    }
}

fn db(error: rusqlite::Error) -> DbError {
    DbError::from(error)
}

#[async_trait]
impl SpaceSocialPort for SQLiteSpaceSocial {
    async fn apply(
        &self,
        space_id: &str,
        signer: SocialSigner,
        message_id: i64,
        ops: &[SocialOp],
    ) -> Result<SocialApplied, DomainError> {
        let (space_id, ops) = (space_id.to_string(), ops.to_vec());
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let mut result = SocialApplied::default();
                for op in &ops {
                    match apply_op(conn, &space_id, signer, Some(message_id), op).map_err(db)? {
                        Outcome::Applied => result.applied += 1,
                        Outcome::Unchanged => {}
                        Outcome::Refused => result.refused += 1,
                    }
                }
                Ok(result)
            })
            .await?)
    }

    async fn record_local(&self, space_id: &str, signer: SocialSigner, op: &SocialOp) -> Result<bool, DomainError> {
        let (space_id, op) = (space_id.to_string(), op.clone());
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                if apply_op(conn, &space_id, signer, None, &op).map_err(db)? == Outcome::Refused {
                    return Ok(false);
                }
                conn.execute(
                    "INSERT INTO space_social_outbox (space_id, op, created_at) VALUES (?, ?, ?)",
                    params![space_id, op.to_json().to_string(), format_datetime(&Utc::now())],
                )?;
                Ok(true)
            })
            .await?)
    }

    async fn pending(&self, space_id: &str, limit: usize) -> Result<Vec<(i64, SocialOp)>, DomainError> {
        let space_id = space_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement =
                    conn.prepare("SELECT seq, op FROM space_social_outbox WHERE space_id = ? ORDER BY seq LIMIT ?")?;
                let rows = statement.query_map(params![space_id, limit as i64], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut pending = Vec::new();
                for row in rows {
                    let (seq, text) = row?;
                    // Written by this device; one that no longer reads is dropped by `remove_pending` with the rest.
                    match serde_json::from_str::<Value>(&text)
                        .ok()
                        .as_ref()
                        .and_then(SocialOp::from_json)
                    {
                        Some(op) => pending.push((seq, op)),
                        None => tracing::warn!("Dropped an unreadable social op {seq} from the outbox"),
                    }
                }
                Ok(pending)
            })
            .await?)
    }

    async fn remove_pending(&self, seqs: &[i64]) -> Result<(), DomainError> {
        let seqs = seqs.to_vec();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut delete = conn.prepare("DELETE FROM space_social_outbox WHERE seq = ?")?;
                for seq in &seqs {
                    delete.execute([seq])?;
                }
                Ok(())
            })
            .await?)
    }

    async fn comment(&self, space_id: &str, comment_id: &str) -> Result<Option<SpaceComment>, DomainError> {
        let (space_id, comment_id) = (space_id.to_string(), comment_id.to_string());
        Ok(self
            .db
            .with_conn_async(move |conn| Ok(find_comment(conn, &space_id, &comment_id)?))
            .await?)
    }

    async fn comments(&self, space_id: &str, asset_id: &str) -> Result<Vec<SpaceComment>, DomainError> {
        let (space_id, asset_id) = (space_id.to_string(), asset_id.to_string());
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT {COMMENT_COLUMNS} FROM space_comments WHERE space_id = ? AND asset_id = ? \
                     ORDER BY message_id IS NULL, message_id, rowid"
                ))?;
                let rows = statement.query_map([&space_id, &asset_id], comment_from_row)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?)
    }

    async fn likes(&self, space_id: &str, asset_id: &str) -> Result<Vec<i64>, DomainError> {
        let (space_id, asset_id) = (space_id.to_string(), asset_id.to_string());
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT user_id FROM space_likes WHERE space_id = ? AND asset_id = ? AND liked ORDER BY user_id",
                )?;
                let rows = statement.query_map([&space_id, &asset_id], |row| row.get(0))?;
                Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
            })
            .await?)
    }
}

#[cfg(test)]
#[path = "space_social_tests.rs"]
mod tests;
