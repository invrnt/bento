//! SQLite queries behind the local-first storage pipeline (blob swap,
//! upload job bookkeeping).

use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend, UPLOADABLE_KINDS};
use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use rusqlite::types::Value;

use super::sql::{
    DbExt, JOB_COLUMNS, asset_metadata_from_row, db_err, get_blob_ref, job_from_row, placeholders, query_blob_refs,
    sql_err, text_values, to_db_time, update_job, upsert_blob_ref,
};
use crate::db::Database;

pub const ACTIVE_JOB_STATUSES: [JobStatus; 3] = [JobStatus::Queued, JobStatus::Running, JobStatus::Retrying];

/// SQL expression for `payload_json[key]` of a `jobs` row (`func.json_extract(JobModel.payload_json, "$.key")`).
///
/// `key` must be a plain identifier (it is spliced into the JSON path).
pub fn job_payload_value(key: &str) -> String {
    debug_assert!(key.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'));
    format!("json_extract(jobs.payload, '$.{key}')")
}

pub(crate) fn status_values(statuses: &[JobStatus]) -> Vec<Value> {
    statuses
        .iter()
        .map(|status| Value::Text(status.as_str().to_owned()))
        .collect()
}

/// The copies made by transfers between spaces whose undo has not finished: nothing of them leaves the device. The
/// undo ends by trashing each one, or by leaving it as an ordinary file (`created = 0`).
pub(crate) const COPIES_BEING_UNDONE: &str = "SELECT item.copy_asset_id FROM space_transfers AS transfer \
     JOIN space_transfer_items AS item ON item.transfer_id = transfer.id \
     WHERE transfer.undone_at IS NOT NULL AND transfer.finished_at IS NULL AND item.created \
     AND item.status IN ('copying', 'stored', 'done', 'failed')";

pub struct SQLitePipelineCatalog {
    db: Database,
}

impl SQLitePipelineCatalog {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        self.db.read(|conn| get_blob_ref(conn, blob_id).map_err(sql_err))
    }

    pub async fn asset_metadata(&self, asset_id: &str) -> Result<Option<(AssetMetadata, bool)>, DomainError> {
        self.db.read(|conn| {
            conn.query_row("SELECT * FROM assets WHERE id = ?", [asset_id], asset_metadata_from_row)
                .optional()
                .map_err(sql_err)
        })
    }

    pub async fn replace_with_remote(&self, local_blob_id: &str, remote: &BlobRef) -> Result<bool, DomainError> {
        self.db.write(|conn| {
            let local: Option<(String, String)> = conn
                .query_row(
                    "SELECT backend, created_at FROM blob_refs WHERE id = ?",
                    [local_blob_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sql_err)?;
            let Some((backend, created_at)) = local else {
                return Ok(false);
            };
            if backend != StorageBackend::Local.as_str() {
                return Ok(false);
            }
            upsert_blob_ref(conn, remote, &created_at).map_err(db_err)?;
            if remote.id == local_blob_id {
                return Ok(true);
            }
            let local = [Value::Text(local_blob_id.to_owned())];
            conn.update_where(
                "thumbnails",
                &[("blob_ref_id", Value::Text(remote.id.clone()))],
                "blob_ref_id = ?",
                &local,
            )
            .map_err(db_err)?;
            conn.delete_where("blob_parts", "blob_ref_id = ?", &local)
                .map_err(db_err)?;
            conn.delete_where("blob_refs", "id = ?", &local).map_err(db_err)?;
            Ok(true)
        })
    }

    pub async fn has_active_upload(&self, blob_id: &str) -> Result<bool, DomainError> {
        let sql = format!(
            "SELECT COUNT(*) FROM jobs WHERE type = ? AND status IN ({}) AND {} = ?",
            placeholders(ACTIVE_JOB_STATUSES.len()),
            job_payload_value("blob_id")
        );
        let mut params = vec![Value::Text(JobType::RemoteUpload.as_str().to_owned())];
        params.extend(status_values(&ACTIVE_JOB_STATUSES));
        params.push(Value::Text(blob_id.to_owned()));
        self.db.read(|conn| {
            let count: i64 = conn
                .query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
                .map_err(sql_err)?;
            Ok(count > 0)
        })
    }

    pub async fn is_being_undone(&self, asset_id: &str) -> Result<bool, DomainError> {
        let sql = format!("SELECT ? IN ({COPIES_BEING_UNDONE})");
        self.db
            .read(|conn| conn.query_row(&sql, [asset_id], |row| row.get(0)).map_err(sql_err))
    }

    pub async fn unscheduled_local_blobs(&self, limit: i64) -> Result<Vec<BlobRef>, DomainError> {
        let mut scheduled_statuses = ACTIVE_JOB_STATUSES.to_vec();
        scheduled_statuses.push(JobStatus::Failed);
        let kinds: Vec<&str> = UPLOADABLE_KINDS.iter().map(|kind| kind.as_str()).collect();
        let blob_id = job_payload_value("blob_id");
        let from_where = format!(
            "FROM blob_refs JOIN assets ON assets.id = blob_refs.asset_id \
             WHERE blob_refs.backend = ? AND blob_refs.kind IN ({kinds}) AND assets.deleted_at IS NULL \
             AND assets.id NOT IN ({COPIES_BEING_UNDONE}) \
             AND blob_refs.id NOT IN (SELECT {blob_id} FROM jobs WHERE jobs.type = ? AND jobs.status IN ({statuses}) \
             AND {blob_id} IS NOT NULL) \
             ORDER BY CASE WHEN blob_refs.kind = ? THEN 0 WHEN blob_refs.kind = ? THEN 1 ELSE 2 END, \
             assets.taken_local DESC NULLS LAST, blob_refs.created_at ASC, blob_refs.id ASC LIMIT ?",
            kinds = placeholders(kinds.len()),
            statuses = placeholders(scheduled_statuses.len()),
        );
        let mut params = vec![Value::Text(StorageBackend::Local.as_str().to_owned())];
        params.extend(text_values(&kinds));
        params.push(Value::Text(JobType::RemoteUpload.as_str().to_owned()));
        params.extend(status_values(&scheduled_statuses));
        params.push(Value::Text(BlobKind::Thumbnail.as_str().to_owned()));
        params.push(Value::Text(BlobKind::Original.as_str().to_owned()));
        params.push(Value::Integer(limit.max(1)));
        self.db
            .read(|conn| query_blob_refs(conn, &from_where, &params).map_err(sql_err))
    }

    pub async fn claim_pending_uploads(
        &self,
        kinds: &[BlobKind],
        worker_id: &str,
        exclude_job_id: &str,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Job>, DomainError> {
        if limit <= 0 || kinds.is_empty() {
            return Ok(Vec::new());
        }
        let kind_names: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
        let sql = format!(
            "SELECT {JOB_COLUMNS} FROM jobs LEFT OUTER JOIN assets ON assets.id = jobs.asset_id \
             WHERE jobs.type = ? AND jobs.status IN (?, ?) AND jobs.locked_by IS NULL \
             AND (jobs.run_after IS NULL OR jobs.run_after <= ?) AND jobs.id != ? AND {} IN ({}) \
             ORDER BY jobs.priority ASC, assets.taken_local DESC NULLS LAST, jobs.created_at ASC, jobs.id ASC \
             LIMIT ?",
            job_payload_value("kind"),
            placeholders(kind_names.len()),
        );
        let mut params = vec![
            Value::Text(JobType::RemoteUpload.as_str().to_owned()),
            Value::Text(JobStatus::Queued.as_str().to_owned()),
            Value::Text(JobStatus::Retrying.as_str().to_owned()),
            Value::Text(to_db_time(&now)),
            Value::Text(exclude_job_id.to_owned()),
        ];
        params.extend(text_values(&kind_names));
        params.push(Value::Integer(limit));
        self.db.write(|conn| {
            let jobs = {
                let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                statement
                    .query_map(rusqlite::params_from_iter(params.iter()), job_from_row)
                    .map_err(sql_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            };
            let mut claimed = Vec::with_capacity(jobs.len());
            for job in jobs {
                let job = job.claim(worker_id, now)?;
                update_job(conn, &job).map_err(db_err)?;
                claimed.push(job);
            }
            Ok(claimed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_values_are_json_paths_on_jobs() {
        assert_eq!(job_payload_value("blob_id"), "json_extract(jobs.payload, '$.blob_id')");
    }
}
