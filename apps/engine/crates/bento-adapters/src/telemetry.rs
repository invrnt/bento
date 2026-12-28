//! Usage statistics adapters: the JSON state file, the HTTPS endpoint and the catalog counts.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::Connection;

use bento_domain::errors::DomainError;
use bento_domain::telemetry::{TelemetryBatch, TelemetrySnapshot, TelemetryState};
use bento_ports::telemetry::{TelemetrySnapshotPort, TelemetryStatePort, TelemetryTransportPort};

use crate::db::{Database, DbError};

/// The state file's name inside the data directory.
pub const STATE_FILE: &str = "telemetry.json";
/// Where statistics go. `BENTO_TELEMETRY_ENDPOINT` replaces it (tests, a local Pages dev server).
pub const DEFAULT_ENDPOINT: &str = "https://bentocloud.app/api/telemetry/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

fn state_error(message: impl std::fmt::Display) -> DomainError {
    DomainError::simple("telemetry_state_unavailable", format!("Statistics state: {message}"))
}

/// `<data_dir>/telemetry.json`, written to a temporary file and renamed so a crash never leaves half a file.
pub struct JsonTelemetryState {
    path: PathBuf,
}

impl JsonTelemetryState {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            path: data_dir.into().join(STATE_FILE),
        }
    }
}

impl TelemetryStatePort for JsonTelemetryState {
    fn load(&self) -> Result<TelemetryState, DomainError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(state_error),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(TelemetryState::default()),
            Err(error) => Err(state_error(error)),
        }
    }

    fn save(&self, state: &TelemetryState) -> Result<(), DomainError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(state_error)?;
        }
        let temporary = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(state).map_err(state_error)?;
        std::fs::write(&temporary, bytes).map_err(state_error)?;
        std::fs::rename(&temporary, &self.path).map_err(state_error)
    }
}

/// `POST {endpoint}/events` and `DELETE {endpoint}/installs/{hash}`. No cookies and no identifying headers: the
/// user agent is the plain word `Bento`.
pub struct HttpTelemetryTransport {
    endpoint: String,
    client: reqwest::Client,
}

impl HttpTelemetryTransport {
    pub fn new(endpoint: Option<String>) -> Result<Self, DomainError> {
        let client = crate::http_client::client_builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("Bento")
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| DomainError::simple("telemetry_unavailable", error.to_string()))?;
        Ok(Self {
            endpoint: endpoint
                .filter(|endpoint| !endpoint.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string())
                .trim_end_matches('/')
                .to_string(),
            client,
        })
    }

    fn check(response: Result<reqwest::Response, reqwest::Error>) -> Result<(), DomainError> {
        match response {
            Ok(response) if response.status().is_success() => Ok(()),
            Ok(response) => Err(DomainError::simple(
                "telemetry_rejected",
                format!("Statistics endpoint answered {}", response.status().as_u16()),
            )),
            Err(_) => Err(DomainError::simple(
                "telemetry_unavailable",
                "Statistics endpoint unreachable",
            )),
        }
    }
}

#[async_trait]
impl TelemetryTransportPort for HttpTelemetryTransport {
    async fn send(&self, batch: &TelemetryBatch) -> Result<(), DomainError> {
        let url = format!("{}/events", self.endpoint);
        Self::check(self.client.post(url).json(batch).send().await)
    }

    async fn forget(&self, install: &str) -> Result<(), DomainError> {
        if install.len() != 64 || !install.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DomainError::invalid("Not a statistics pseudonym"));
        }
        let url = format!("{}/installs/{install}", self.endpoint);
        Self::check(self.client.delete(url).send().await)
    }
}

/// Counts from the catalog. Settings flags come from the caller, which knows the configured providers.
pub struct SQLiteTelemetrySnapshot {
    database: Database,
    ocr: bool,
    smart_search: bool,
}

impl SQLiteTelemetrySnapshot {
    pub fn new(database: Database, ocr: bool, smart_search: bool) -> Self {
        Self {
            database,
            ocr,
            smart_search,
        }
    }

    pub fn snapshot_sync(&self) -> Result<TelemetrySnapshot, DbError> {
        self.database.with_conn(|conn| {
            let (items, bytes) = totals(conn, "1 = 1")?;
            let (media_items, media_bytes) = totals(conn, "kind IN ('image', 'video')")?;
            let count = |sql: &str| -> Result<u64, DbError> {
                Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?.max(0) as u64)
            };
            let devices = count("SELECT COUNT(*) FROM devices WHERE removed_at IS NULL")?;
            let backup_sources = count("SELECT COUNT(*) FROM backup_sources WHERE enabled = 1 AND one_shot = 0")?;
            let open_invites_max = count(
                "SELECT COALESCE(MAX(open), 0) FROM (SELECT COUNT(*) AS open FROM space_invites \
                 WHERE state IN ('open', 'approved') AND datetime(expires_at) > datetime('now') GROUP BY space_id)",
            )? as u32;
            let mut statement = conn.prepare(
                "SELECT spaces.role = 'owner', (SELECT COUNT(*) FROM space_members \
                 WHERE space_members.space_id = spaces.id AND removed_at IS NULL AND left_at IS NULL) \
                 FROM spaces WHERE kind = 'shared' AND state = 'active'",
            )?;
            let spaces = statement
                .query_map([], |row| {
                    Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?.max(0) as u32))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(TelemetrySnapshot {
                items,
                bytes,
                media_items,
                media_bytes,
                devices,
                backup_sources,
                ocr: self.ocr,
                smart_search: self.smart_search,
                spaces,
                open_invites_max,
            })
        })
    }
}

fn totals(conn: &Connection, filter: &str) -> Result<(u64, u64), DbError> {
    let sql = format!(
        "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM assets \
         WHERE deleted_at IS NULL AND replaced_by IS NULL AND {filter}"
    );
    Ok(conn.query_row(&sql, [], |row| {
        Ok((row.get::<_, i64>(0)?.max(0) as u64, row.get::<_, i64>(1)?.max(0) as u64))
    })?)
}

#[async_trait]
impl TelemetrySnapshotPort for SQLiteTelemetrySnapshot {
    async fn snapshot(&self) -> Result<TelemetrySnapshot, DomainError> {
        Ok(self.snapshot_sync()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::telemetry::{TelemetryLevel, TelemetryState};

    #[test]
    fn the_state_file_round_trips_and_a_missing_file_is_the_default() {
        let directory = tempfile::tempdir().unwrap();
        let store = JsonTelemetryState::new(directory.path());
        assert_eq!(store.load().unwrap(), TelemetryState::default());
        let state = TelemetryState {
            saved_level: Some(TelemetryLevel::Off),
            ..TelemetryState::default()
        };
        store.save(&state).unwrap();
        assert_eq!(store.load().unwrap(), state);
        std::fs::write(directory.path().join(STATE_FILE), b"{not json").unwrap();
        assert!(store.load().is_err());
    }

    #[test]
    fn the_catalog_snapshot_counts_without_names() {
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path().join("bento.sqlite3")).unwrap();
        let snapshot = SQLiteTelemetrySnapshot::new(database, true, false)
            .snapshot_sync()
            .unwrap();
        assert_eq!(snapshot.items, 0);
        assert_eq!(snapshot.devices, 0);
        assert!(snapshot.spaces.is_empty());
        assert!(snapshot.ocr);
    }

    #[tokio::test]
    async fn forget_only_accepts_pseudonym_hashes() {
        let transport = HttpTelemetryTransport::new(Some("http://127.0.0.1:9".into())).unwrap();
        let error = transport.forget("../../etc").await.unwrap_err();
        assert_eq!(error.code, DomainError::invalid("x").code);
    }
}
