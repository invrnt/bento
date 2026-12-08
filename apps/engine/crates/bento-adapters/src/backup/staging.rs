//! Port of `bento/adapters/backup/staging.py`: how much prepared-but-not-uploaded original data sits in the local
//! blob store.

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::storage::BlobKind;
use bento_ports::backup::StagedUploadsPort;
use rusqlite::types::Value;

use super::pipeline::status_values;
use super::sql::{DbExt, placeholders, sql_err};
use crate::db::Database;

const OPEN: [JobStatus; 3] = [JobStatus::Queued, JobStatus::Retrying, JobStatus::Running];

#[derive(Clone)]
pub struct SQLiteStagedUploads {
    db: Database,
}

impl SQLiteStagedUploads {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn staged_bytes(&self) -> Result<i64, DomainError> {
        let this = self.clone();
        crate::storage::to_thread(move || this.staged_bytes_sync()).await?
    }

    fn staged_bytes_sync(&self) -> Result<i64, DomainError> {
        let sql = format!(
            "SELECT COALESCE(SUM(json_extract(jobs.payload, '$.size_bytes')), 0) FROM jobs \
             WHERE jobs.type = ? AND jobs.status IN ({}) \
             AND COALESCE(json_extract(jobs.payload, '$.kind'), ?) = ?",
            placeholders(OPEN.len())
        );
        let mut params = vec![Value::Text(JobType::RemoteUpload.as_str().to_owned())];
        params.extend(status_values(&OPEN));
        params.push(Value::Text(BlobKind::Original.as_str().to_owned()));
        params.push(Value::Text(BlobKind::Original.as_str().to_owned()));
        self.db.read(|conn| {
            let total: Option<f64> = conn
                .query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
                .map_err(sql_err)?;
            Ok(total.unwrap_or(0.0) as i64)
        })
    }
}

#[async_trait]
impl StagedUploadsPort for SQLiteStagedUploads {
    async fn staged_bytes(&self) -> Result<i64, DomainError> {
        SQLiteStagedUploads::staged_bytes(self).await
    }
}
