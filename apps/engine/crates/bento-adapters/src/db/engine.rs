//! The SQLite handle of the catalog.
//!
//! [`Database`] is a cheap `Clone` handle over a small pool of
//! `rusqlite::Connection`s opened with the catalog PRAGMAs (`foreign_keys=ON`, a
//! 5 s busy timeout). Writable handles keep the catalog in WAL mode ([`enable_wal`]) so readers never wait on a
//! writer. `sqlite-vec` is registered as an auto extension before the first connection opens; FTS5
//! is compiled into the bundled SQLite.
//!
//! A [`Session`] is one write transaction (`session_scope`). Writers that go through its `insert`/`upsert`/
//! `update_where`/`delete_where` helpers are visible to [`SessionHook`]s (sync change capture), which run in the
//! same transaction right before it commits.
//! Raw SQL executed on the connection is not captured.
//!
//! The schema comes from `schema.sql` (Alembic head `0016_folder_pin_position`). [`Database::open`] (migrations and
//! tests) creates a new database from it and stamps it with that revision; an existing one opens when its
//! `alembic_version` is the head, or is upgraded in place through [`MIGRATIONS`] (every Alembic revision from
//! `0001_initial_sqlite_schema`, in `db::migrations`), with the same result as `alembic upgrade head`; an unknown
//! (newer) revision is a clear error.

use std::any::Any;
use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::Duration;

use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use bento_domain::errors::DomainError;

use crate::db::models::{Model, ModelValues, primary_key_of, quote_ident};

/// Alembic revision that `schema.sql` describes.
pub const ALEMBIC_HEAD: &str = "0016_folder_pin_position";

/// The catalog schema at [`ALEMBIC_HEAD`] (tables, indexes, FTS5 table, seed rows).
pub const SCHEMA_SQL: &str = include_str!("schema.sql");

const ALEMBIC_VERSION_DDL: &str = "CREATE TABLE IF NOT EXISTS alembic_version (\n\tversion_num VARCHAR(32) NOT NULL, \n\t\
                                   CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)\n)";

/// pysqlite's default `timeout=5.0`.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Idle connections kept per database.
pub const DEFAULT_MAX_IDLE: usize = 4;

/// Errors of the persistence layer.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("database schema revision is {found:?}, expected {expected:?}")]
    SchemaRevision { found: Option<String>, expected: String },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid stored value: {0}")]
    InvalidValue(String),
    #[error("database task failed: {0}")]
    Task(String),
    #[error(transparent)]
    Domain(#[from] DomainError),
}

impl DbError {
    pub fn invalid(message: impl Into<String>) -> Self {
        DbError::InvalidValue(message.into())
    }
}

/// Code of [`DomainError`]s that wrap unexpected persistence failures (HTTP 500).
pub const INTERNAL_ERROR: &str = "internal_error";

impl From<DbError> for DomainError {
    fn from(error: DbError) -> Self {
        match error {
            DbError::Domain(inner) => inner,
            other => DomainError {
                code: INTERNAL_ERROR.to_string(),
                message: other.to_string(),
                details: serde_json::Map::new(),
            },
        }
    }
}

/// Register `sqlite-vec` for every connection opened afterwards in this process (idempotent).
#[allow(unsafe_code)]
pub fn register_sqlite_vec() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the extension entry point with SQLite's auto-extension signature
        // (`(db, pzErrMsg, pApi) -> int`); the crate declares it without arguments, so the pointer is reinterpreted
        // exactly as sqlite-vec's own rusqlite example does. It is registered once, before connections open, and
        // never opens a database itself.
        let result = unsafe {
            rusqlite::auto_extension::register_auto_extension(std::mem::transmute::<
                *const (),
                rusqlite::auto_extension::RawAutoExtension,
            >(sqlite_vec::sqlite3_vec_init as *const ()))
        };
        if let Err(error) = result {
            tracing::warn!(%error, "sqlite-vec could not be registered");
        }
    });
}

/// `sqlite:///<absolute path>`, as settings and CLI output show it.
pub fn sqlite_url(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    let resolved = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    format!("sqlite:///{}", resolved.to_string_lossy().replace('\\', "/"))
}

/// The file path of a `sqlite:///...` URL (a bare path is returned as is).
pub fn sqlite_path_from_url(url: &str) -> PathBuf {
    let path = url
        .strip_prefix("sqlite:///")
        .or_else(|| url.strip_prefix("sqlite+pysqlite:///"))
        .unwrap_or(url);
    // Windows URLs look like `sqlite:///C:/...`; POSIX ones lost their leading `/` to the prefix.
    if cfg!(windows) || path.starts_with('/') || path.get(1..2) == Some(":") {
        PathBuf::from(path)
    } else if url.starts_with("sqlite") {
        PathBuf::from(format!("/{path}"))
    } else {
        PathBuf::from(path)
    }
}

/// How [`Database::open_with`] treats the schema.
#[derive(Debug, Clone)]
pub struct DatabaseOptions {
    /// Create the schema in an empty database and run pending Rust migrations (default). When false the revision
    /// is still checked, but nothing is written.
    pub migrate: bool,
    /// Skip every schema check (diagnostics and tests that build their own tables).
    pub skip_schema_check: bool,
    pub busy_timeout: Duration,
    pub max_idle: usize,
    pub read_only: bool,
}

impl Default for DatabaseOptions {
    fn default() -> Self {
        Self {
            migrate: true,
            skip_schema_check: false,
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            max_idle: DEFAULT_MAX_IDLE,
            read_only: false,
        }
    }
}

/// Runs inside every write transaction of a [`Database`] it is added to.
pub trait SessionHook: Send + Sync {
    /// Called before COMMIT; may read `session.changes()` and write more rows in the same transaction.
    fn before_commit(&self, session: &mut Session<'_>) -> Result<(), DbError>;
    fn after_commit(&self) {}
    fn after_rollback(&self) {}
}

/// Hook run on every [`Database`] opened afterwards in this process (sync change capture).
pub type SessionFactoryHook = Arc<dyn Fn(&Database) + Send + Sync>;

static SESSION_FACTORY_HOOKS: Lazy<Mutex<Vec<SessionFactoryHook>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Run `hook` on every database handle created afterwards in this process (sync change capture).
pub fn add_session_factory_hook(hook: SessionFactoryHook) {
    let mut hooks = SESSION_FACTORY_HOOKS.lock();
    if !hooks.iter().any(|existing| Arc::ptr_eq(existing, &hook)) {
        hooks.push(hook);
    }
}

pub fn remove_session_factory_hook(hook: &SessionFactoryHook) {
    SESSION_FACTORY_HOOKS
        .lock()
        .retain(|existing| !Arc::ptr_eq(existing, hook));
}

struct Inner {
    path: PathBuf,
    options: DatabaseOptions,
    idle: Mutex<Vec<Connection>>,
    hooks: RwLock<Vec<Arc<dyn SessionHook>>>,
    extensions: RwLock<HashMap<String, Arc<dyn Any + Send + Sync>>>,
}

/// The catalog database: a cheap `Clone` handle over a connection pool.
#[derive(Clone)]
pub struct Database {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Database")
            .field("path", &self.inner.path)
            .finish()
    }
}

/// A pooled connection; returns to the pool when dropped.
pub struct PooledConnection<'a> {
    connection: Option<Connection>,
    inner: &'a Inner,
}

impl Deref for PooledConnection<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.connection.as_ref().expect("pooled connection present until drop")
    }
}

impl std::ops::DerefMut for PooledConnection<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("pooled connection present until drop")
    }
}

impl Drop for PooledConnection<'_> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            // A connection left inside a transaction (a panic mid-closure) is not reused.
            if connection.is_autocommit() {
                let mut idle = self.inner.idle.lock();
                if idle.len() < self.inner.options.max_idle {
                    idle.push(connection);
                }
            }
        }
    }
}

impl Database {
    /// Open (or create) the catalog at `path`, creating the schema or upgrading it as needed. Only migrations and
    /// tests use it: the API and worker open the catalog with [`Database::open_existing`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        Self::open_with(path, DatabaseOptions::default())
    }

    /// Opens the catalog lazily, never creating or upgrading the schema and
    /// without a revision check. Only `migrate` (or `api --migrate`, `daemon run`) brings it to head; until then
    /// `/api/desktop/readiness` reports `database_not_migrated` and queries fail.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self, DbError> {
        Self::open_with(
            path,
            DatabaseOptions {
                migrate: false,
                skip_schema_check: true,
                ..DatabaseOptions::default()
            },
        )
    }

    pub fn open_with(path: impl AsRef<Path>, options: DatabaseOptions) -> Result<Self, DbError> {
        register_sqlite_vec();
        let path = path.as_ref().to_path_buf();
        if !options.read_only {
            if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
        }
        let database = Self {
            inner: Arc::new(Inner {
                path,
                options,
                idle: Mutex::new(Vec::new()),
                hooks: RwLock::new(Vec::new()),
                extensions: RwLock::new(HashMap::new()),
            }),
        };
        if !database.inner.options.skip_schema_check {
            let mut connection = database.connect()?;
            if database.inner.options.migrate && !database.inner.options.read_only {
                upgrade(&mut connection)?;
            } else {
                let found = current_revision(&connection)?;
                if found.as_deref() != Some(head_revision()) {
                    return Err(DbError::SchemaRevision {
                        found,
                        expected: head_revision().to_string(),
                    });
                }
            }
            database.release(connection);
        }
        let hooks: Vec<SessionFactoryHook> = SESSION_FACTORY_HOOKS.lock().clone();
        for hook in hooks {
            hook(&database);
        }
        Ok(database)
    }

    /// `create_session_factory(sqlite_url(path))`: never creates or upgrades the schema ([`Database::open_existing`]).
    pub fn from_url(database_url: &str) -> Result<Self, DbError> {
        Self::open_existing(sqlite_path_from_url(database_url))
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    pub fn same_database(&self, other: &Database) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn connect(&self) -> Result<Connection, DbError> {
        let flags = if self.inner.options.read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };
        let connection = Connection::open_with_flags(&self.inner.path, flags)?;
        configure_connection(&connection, self.inner.options.busy_timeout)?;
        if !self.inner.options.read_only {
            enable_wal(&connection);
        }
        Ok(connection)
    }

    fn release(&self, connection: Connection) {
        let mut idle = self.inner.idle.lock();
        if connection.is_autocommit() && idle.len() < self.inner.options.max_idle {
            idle.push(connection);
        }
    }

    /// A connection from the pool (opened when none is idle).
    pub fn acquire(&self) -> Result<PooledConnection<'_>, DbError> {
        let pooled = self.inner.idle.lock().pop();
        let connection = match pooled {
            Some(connection) => connection,
            None => self.connect()?,
        };
        Ok(PooledConnection {
            connection: Some(connection),
            inner: &self.inner,
        })
    }

    /// Run `f` on a pooled connection in autocommit mode (reads, or writes that need no hooks).
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        let connection = self.acquire()?;
        f(&connection)
    }

    /// `session_scope`: run `f` in one IMMEDIATE transaction, run the hooks and commit; roll back on error.
    pub fn transaction<T>(&self, f: impl FnOnce(&mut Session<'_>) -> Result<T, DbError>) -> Result<T, DbError> {
        self.transaction_with_info(serde_json::Map::new(), f)
    }

    /// Like [`Database::transaction`], with `Session.info` flags (e.g. `sync_apply`).
    pub fn transaction_with_info<T>(
        &self,
        info: serde_json::Map<String, serde_json::Value>,
        f: impl FnOnce(&mut Session<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let hooks = self.inner.hooks.read().clone();
        let mut connection = self.acquire()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut session = Session {
            tx: transaction,
            info,
            changes: Vec::new(),
            capture: !hooks.is_empty(),
            hooks: hooks.clone(),
            state: HashMap::new(),
        };
        match f(&mut session) {
            Ok(value) => {
                if let Err(error) = session.commit() {
                    for hook in &hooks {
                        hook.after_rollback();
                    }
                    return Err(error);
                }
                Ok(value)
            }
            Err(error) => {
                drop(session);
                for hook in &hooks {
                    hook.after_rollback();
                }
                Err(error)
            }
        }
    }

    /// [`Database::with_conn`] on the blocking thread pool.
    pub async fn with_conn_async<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    {
        let database = self.clone();
        tokio::task::spawn_blocking(move || database.with_conn(f))
            .await
            .map_err(|error| DbError::Task(error.to_string()))?
    }

    /// [`Database::transaction`] on the blocking thread pool.
    pub async fn transaction_async<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Session<'_>) -> Result<T, DbError> + Send + 'static,
    {
        let database = self.clone();
        tokio::task::spawn_blocking(move || database.transaction(f))
            .await
            .map_err(|error| DbError::Task(error.to_string()))?
    }

    /// Install a hook on every later transaction of this database (deduplicated by pointer).
    pub fn add_hook(&self, hook: Arc<dyn SessionHook>) {
        let mut hooks = self.inner.hooks.write();
        if !hooks.iter().any(|existing| Arc::ptr_eq(existing, &hook)) {
            hooks.push(hook);
        }
    }

    pub fn remove_hook(&self, hook: &Arc<dyn SessionHook>) {
        self.inner.hooks.write().retain(|existing| !Arc::ptr_eq(existing, hook));
    }

    pub fn hooks(&self) -> Vec<Arc<dyn SessionHook>> {
        self.inner.hooks.read().clone()
    }

    /// Per-database state shared by adapters (e.g. whether capture is installed); keyed by name.
    pub fn extension(&self, name: &str) -> Option<Arc<dyn Any + Send + Sync>> {
        self.inner.extensions.read().get(name).cloned()
    }

    pub fn set_extension(&self, name: &str, value: Arc<dyn Any + Send + Sync>) {
        self.inner.extensions.write().insert(name.to_string(), value);
    }

    /// Close idle connections (tests and shutdown).
    pub fn dispose(&self) {
        self.inner.idle.lock().clear();
    }
}

/// The catalog PRAGMAs: foreign keys on, a 5 s busy timeout.
pub fn configure_connection(connection: &Connection, busy_timeout: Duration) -> Result<(), DbError> {
    connection.busy_timeout(busy_timeout)?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// Put the catalog in WAL mode (persistent in the file) with `synchronous=NORMAL`, the setting SQLite recommends
/// for WAL.
///
/// In the default rollback journal a long write (a sync snapshot applied in chunks) locks out every reader: API
/// routes and worker queries then fail with `database is locked` after the busy timeout. In WAL readers keep
/// reading the last committed state while one writer writes.
///
/// Best effort: switching needs a moment with no other connection on the file, and some file systems do not
/// support WAL. The catalog then stays in its current mode and the next connection tries again.
pub fn enable_wal(connection: &Connection) {
    match connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0)) {
        Ok(mode) if mode.eq_ignore_ascii_case("wal") => {
            if let Err(err) = connection.pragma_update(None, "synchronous", "NORMAL") {
                tracing::warn!("Could not set synchronous=NORMAL on the catalog: {err}");
            }
        }
        // In-memory databases (tests) have no journal file.
        Ok(mode) if mode.eq_ignore_ascii_case("memory") => {}
        Ok(mode) => tracing::warn!("The catalog stayed in journal mode {mode}: WAL is not available here"),
        Err(err) => tracing::warn!("Could not switch the catalog to WAL yet: {err}"),
    }
}

/// `create_sqlite_engine` + `create_session_factory`: open the catalog of a `sqlite:///` URL (no schema work).
pub fn create_session_factory(database_url: &str) -> Result<Database, DbError> {
    Database::from_url(database_url)
}

/// `session_scope(factory)`: one committed transaction.
pub fn session_scope<T>(
    database: &Database,
    f: impl FnOnce(&mut Session<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    database.transaction(f)
}

/// What a write did to one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOp {
    Insert,
    Update,
    Delete,
}

/// Column values of one row, in table order.
pub type RowValues = Vec<(String, Value)>;

/// One row written through a [`Session`] helper, with its values before the write (None for inserts).
#[derive(Debug, Clone, PartialEq)]
pub struct RowChange {
    pub table: String,
    pub op: RowOp,
    /// Primary key values in `primary_key_of(table)` order (empty for unmapped tables).
    pub key: Vec<Value>,
    pub before: Option<RowValues>,
}

/// One write transaction. Derefs to the connection for queries.
pub struct Session<'c> {
    tx: Transaction<'c>,
    info: serde_json::Map<String, serde_json::Value>,
    changes: Vec<RowChange>,
    capture: bool,
    hooks: Vec<Arc<dyn SessionHook>>,
    state: HashMap<&'static str, Box<dyn Any + Send>>,
}

impl Deref for Session<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.tx
    }
}

impl Session<'_> {
    pub fn conn(&self) -> &Connection {
        &self.tx
    }

    /// `Session.info` (e.g. `{"sync_apply": true}` for sessions applying remote ops).
    pub fn info(&self) -> &serde_json::Map<String, serde_json::Value> {
        &self.info
    }

    pub fn info_mut(&mut self) -> &mut serde_json::Map<String, serde_json::Value> {
        &mut self.info
    }

    /// Whether hooks are installed, so writes snapshot rows for them.
    pub fn capturing(&self) -> bool {
        self.capture
    }

    pub fn changes(&self) -> &[RowChange] {
        &self.changes
    }

    pub fn take_changes(&mut self) -> Vec<RowChange> {
        std::mem::take(&mut self.changes)
    }

    /// Scratch state for hooks within this transaction.
    pub fn state_mut(&mut self) -> &mut HashMap<&'static str, Box<dyn Any + Send>> {
        &mut self.state
    }

    /// `session.add(model)`: INSERT these column values.
    pub fn insert(&mut self, table: &str, values: &[(&str, Value)]) -> Result<(), DbError> {
        let columns = values
            .iter()
            .map(|(column, _)| quote_ident(column))
            .collect::<Vec<_>>()
            .join(", ");
        let marks = vec!["?"; values.len()].join(", ");
        self.tx.execute(
            &format!("INSERT INTO {} ({columns}) VALUES ({marks})", quote_ident(table)),
            rusqlite::params_from_iter(values.iter().map(|(_, value)| value)),
        )?;
        if self.capture {
            let key = key_from_values(table, values);
            self.changes.push(RowChange {
                table: table.to_string(),
                op: RowOp::Insert,
                key,
                before: None,
            });
        }
        Ok(())
    }

    /// `session.merge(model)`: insert, or update the given columns of the row with the same primary key. Columns
    /// left out keep their stored values.
    pub fn upsert(&mut self, table: &str, values: &[(&str, Value)]) -> Result<(), DbError> {
        let primary_key = primary_key_of(table)
            .ok_or_else(|| DbError::invalid(format!("table {table} has no registered primary key")))?;
        let key = key_from_values(table, values);
        let before = if self.capture {
            self.row_by_key(table, primary_key, &key)?
        } else {
            None
        };
        let columns = values
            .iter()
            .map(|(column, _)| quote_ident(column))
            .collect::<Vec<_>>()
            .join(", ");
        let marks = vec!["?"; values.len()].join(", ");
        let updates = values
            .iter()
            .filter(|(column, _)| !primary_key.contains(column))
            .map(|(column, _)| format!("{0} = excluded.{0}", quote_ident(column)))
            .collect::<Vec<_>>();
        let conflict = primary_key
            .iter()
            .map(|column| quote_ident(column))
            .collect::<Vec<_>>()
            .join(", ");
        let action = if updates.is_empty() {
            "NOTHING".to_string()
        } else {
            format!("UPDATE SET {}", updates.join(", "))
        };
        self.tx.execute(
            &format!(
                "INSERT INTO {} ({columns}) VALUES ({marks}) ON CONFLICT ({conflict}) DO {action}",
                quote_ident(table)
            ),
            rusqlite::params_from_iter(values.iter().map(|(_, value)| value)),
        )?;
        if self.capture {
            let op = if before.is_some() { RowOp::Update } else { RowOp::Insert };
            self.changes.push(RowChange {
                table: table.to_string(),
                op,
                key,
                before,
            });
        }
        Ok(())
    }

    /// `update(Model).where(...).values(...)`; returns the number of rows changed.
    pub fn update_where(
        &mut self,
        table: &str,
        set: &[(&str, Value)],
        where_sql: &str,
        params: &[Value],
    ) -> Result<usize, DbError> {
        if self.capture {
            for (key, before) in self.rows_where(table, where_sql, params)? {
                self.changes.push(RowChange {
                    table: table.to_string(),
                    op: RowOp::Update,
                    key,
                    before: Some(before),
                });
            }
        }
        let assignments = set
            .iter()
            .map(|(column, _)| format!("{} = ?", quote_ident(column)))
            .collect::<Vec<_>>();
        let mut bound: Vec<&Value> = set.iter().map(|(_, value)| value).collect();
        bound.extend(params.iter());
        let changed = self.tx.execute(
            &format!(
                "UPDATE {} SET {} WHERE {where_sql}",
                quote_ident(table),
                assignments.join(", ")
            ),
            rusqlite::params_from_iter(bound),
        )?;
        Ok(changed)
    }

    /// `delete(Model).where(...)`; returns the number of rows deleted.
    pub fn delete_where(&mut self, table: &str, where_sql: &str, params: &[Value]) -> Result<usize, DbError> {
        if self.capture {
            for (key, before) in self.rows_where(table, where_sql, params)? {
                self.changes.push(RowChange {
                    table: table.to_string(),
                    op: RowOp::Delete,
                    key,
                    before: Some(before),
                });
            }
        }
        let deleted = self.tx.execute(
            &format!("DELETE FROM {} WHERE {where_sql}", quote_ident(table)),
            rusqlite::params_from_iter(params.iter()),
        )?;
        Ok(deleted)
    }

    pub fn insert_model<M: Model>(&mut self, model: &M) -> Result<(), DbError> {
        let values = model.to_values();
        self.insert(M::TABLE, &borrow_values(&values))
    }

    /// `session.merge(model)` with every column of the model.
    pub fn merge_model<M: Model>(&mut self, model: &M) -> Result<(), DbError> {
        let values = model.to_values();
        self.upsert(M::TABLE, &borrow_values(&values))
    }

    /// `session.merge(model)` for a model whose mapper leaves `skipped` columns unset.
    pub fn merge_model_without<M: Model>(&mut self, model: &M, skipped: &[&str]) -> Result<(), DbError> {
        let values = model.values_without(skipped);
        self.upsert(M::TABLE, &borrow_values(&values))
    }

    /// `session.delete(model)`.
    pub fn delete_model<M: Model>(&mut self, model: &M) -> Result<usize, DbError> {
        let condition = key_condition(M::PRIMARY_KEY);
        self.delete_where(M::TABLE, &condition, &model.key_values())
    }

    fn row_by_key(&self, table: &str, primary_key: &[&str], key: &[Value]) -> Result<Option<RowValues>, DbError> {
        let rows = self.select_rows(table, &key_condition(primary_key), key)?;
        Ok(rows.into_iter().next())
    }

    fn rows_where(
        &self,
        table: &str,
        where_sql: &str,
        params: &[Value],
    ) -> Result<Vec<(Vec<Value>, RowValues)>, DbError> {
        let rows = self.select_rows(table, where_sql, params)?;
        let primary_key = primary_key_of(table).unwrap_or(&[]);
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = primary_key
                    .iter()
                    .map(|column| {
                        row.iter()
                            .find(|(name, _)| name == column)
                            .map(|(_, value)| value.clone())
                            .unwrap_or(Value::Null)
                    })
                    .collect();
                (key, row)
            })
            .collect())
    }

    fn select_rows(&self, table: &str, where_sql: &str, params: &[Value]) -> Result<Vec<RowValues>, DbError> {
        let mut statement = self
            .tx
            .prepare(&format!("SELECT * FROM {} WHERE {where_sql}", quote_ident(table)))?;
        let names: Vec<String> = statement
            .column_names()
            .into_iter()
            .map(|name| name.to_string())
            .collect();
        let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let mut values = Vec::with_capacity(names.len());
            for (index, name) in names.iter().enumerate() {
                values.push((name.clone(), row.get::<_, Value>(index)?));
            }
            found.push(values);
        }
        Ok(found)
    }

    fn commit(mut self) -> Result<(), DbError> {
        let hooks = self.hooks.clone();
        for hook in &hooks {
            hook.before_commit(&mut self)?;
        }
        let Session { tx, .. } = self;
        tx.commit()?;
        for hook in &hooks {
            hook.after_commit();
        }
        Ok(())
    }
}

fn borrow_values(values: &ModelValues) -> Vec<(&str, Value)> {
    values.iter().map(|(column, value)| (*column, value.clone())).collect()
}

fn key_condition(primary_key: &[&str]) -> String {
    primary_key
        .iter()
        .map(|column| format!("{} = ?", quote_ident(column)))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn key_from_values(table: &str, values: &[(&str, Value)]) -> Vec<Value> {
    primary_key_of(table)
        .unwrap_or(&[])
        .iter()
        .map(|key| {
            values
                .iter()
                .find(|(column, _)| column == key)
                .map(|(_, value)| value.clone())
                .unwrap_or(Value::Null)
        })
        .collect()
}

/// One Alembic revision step: `from` → `to`, applied inside a transaction that also moves `alembic_version`.
pub struct Migration {
    pub from: &'static str,
    pub to: &'static str,
    pub apply: fn(&Connection) -> Result<(), DbError>,
}

pub use crate::db::migrations::{DATA_REPAIRS, MIGRATIONS, run_data_repairs};

/// The revision a fully upgraded catalog has.
pub fn head_revision() -> &'static str {
    MIGRATIONS.last().map(|migration| migration.to).unwrap_or(ALEMBIC_HEAD)
}

/// The catalog's `alembic_version`, or None when the table is missing or empty.
pub fn current_revision(connection: &Connection) -> Result<Option<String>, DbError> {
    let exists: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'alembic_version'",
        [],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Ok(None);
    }
    let mut statement = connection.prepare("SELECT version_num FROM alembic_version")?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get::<_, String>(0)?)),
        None => Ok(None),
    }
}

/// Whether the database has no tables at all (a new file; an unstamped `alembic_version` does not count).
pub fn is_empty_database(connection: &Connection) -> Result<bool, DbError> {
    let tables: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
         AND name <> 'alembic_version'",
        [],
        |row| row.get(0),
    )?;
    Ok(tables == 0)
}

/// Create the schema at [`ALEMBIC_HEAD`] (no migrations applied).
pub fn create_schema(connection: &mut Connection) -> Result<(), DbError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    create_schema_in(&transaction)?;
    transaction.commit()?;
    Ok(())
}

fn create_schema_in(connection: &Connection) -> Result<(), DbError> {
    connection.execute_batch(SCHEMA_SQL)?;
    connection.execute_batch(ALEMBIC_VERSION_DDL)?;
    connection.execute("DELETE FROM alembic_version", [])?;
    connection.execute("INSERT INTO alembic_version (version_num) VALUES (?1)", [ALEMBIC_HEAD])?;
    crate::db::migrations::mark_data_repairs_done(connection)?;
    Ok(())
}

/// Result of [`upgrade`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeOutcome {
    pub from_revision: Option<String>,
    pub to_revision: String,
    pub ran: bool,
}

/// Bring the catalog to [`head_revision`]: create it when empty, apply the pending Alembic revision steps, and refuse
/// databases at an unknown revision (a newer Bento wrote them) or with tables but no revision. Then run the pending
/// post-head [`DATA_REPAIRS`] (also when the catalog was already at head).
///
/// Like Alembic's own connection, the steps run with `foreign_keys` off: batch-mode table copies drop and recreate
/// parents (`blob_refs`, `assets`, `jobs`), which must not cascade into their children. Each step is one IMMEDIATE
/// transaction that re-reads `alembic_version`, applies the step and moves the revision, so a failure rolls the step
/// back whole and a concurrent upgrader never applies a step twice.
pub fn upgrade(connection: &mut Connection) -> Result<UpgradeOutcome, DbError> {
    let before = current_revision(connection)?;
    let head = head_revision();
    if before.as_deref() == Some(head) {
        run_data_repairs(connection)?;
        return Ok(UpgradeOutcome {
            from_revision: before,
            to_revision: head.to_string(),
            ran: false,
        });
    }
    let foreign_keys: i64 = connection.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    if foreign_keys != 0 {
        connection.pragma_update(None, "foreign_keys", "OFF")?;
    }
    let result = apply_pending(connection, head);
    if foreign_keys != 0 {
        connection.pragma_update(None, "foreign_keys", "ON")?;
    }
    let ran = result?;
    run_data_repairs(connection)?;
    Ok(UpgradeOutcome {
        from_revision: before,
        to_revision: head.to_string(),
        ran,
    })
}

fn apply_pending(connection: &mut Connection, head: &str) -> Result<bool, DbError> {
    let mut ran = false;
    loop {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = match current_revision(&transaction)? {
            Some(revision) => revision,
            None => {
                if !is_empty_database(&transaction)? {
                    return Err(DbError::SchemaRevision {
                        found: None,
                        expected: head.to_string(),
                    });
                }
                create_schema_in(&transaction)?;
                transaction.commit()?;
                ran = true;
                continue;
            }
        };
        if revision == head {
            return Ok(ran);
        }
        let Some(migration) = MIGRATIONS.iter().find(|migration| migration.from == revision) else {
            return Err(DbError::SchemaRevision {
                found: Some(revision),
                expected: head.to_string(),
            });
        };
        (migration.apply)(&transaction)?;
        transaction.execute("UPDATE alembic_version SET version_num = ?1", [migration.to])?;
        transaction.commit()?;
        tracing::info!(from = migration.from, to = migration.to, "catalog migrated");
        ran = true;
    }
}

/// Whether FTS5 is available (it is compiled into the bundled SQLite).
pub fn fts5_available(connection: &Connection) -> bool {
    connection
        .query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|used| used == 1)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_new_database_is_created_at_head_with_its_seed_rows() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::open(dir.path().join("db").join("bento.sqlite3")).unwrap();
        database
            .with_conn(|conn| {
                assert_eq!(current_revision(conn)?.as_deref(), Some(ALEMBIC_HEAD));
                let spaces: String = conn.query_row("SELECT id FROM spaces", [], |row| row.get(0))?;
                assert_eq!(spaces, "personal");
                let revision: i64 =
                    conn.query_row("SELECT revision FROM settings_meta WHERE id = 1", [], |row| row.get(0))?;
                assert_eq!(revision, 0);
                let state: String = conn.query_row("SELECT state FROM smart_search_status", [], |row| row.get(0))?;
                assert_eq!(state, "off");
                let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
                assert_eq!(fk, 1);
                assert!(fts5_available(conn));
                let version: String = conn.query_row("SELECT vec_version()", [], |row| row.get(0))?;
                assert!(version.starts_with('v'));
                Ok(())
            })
            .unwrap();
        // Reopening an at-head database is a no-op.
        drop(database);
        Database::open(dir.path().join("db").join("bento.sqlite3")).unwrap();
    }

    #[test]
    fn the_catalog_runs_in_wal_so_readers_do_not_wait_on_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bento.sqlite3");
        {
            // A catalog created by an earlier version, in the default rollback journal.
            let conn = Connection::open(&path).unwrap();
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
            assert_eq!(mode, "delete");
        }
        let database = Database::open(&path).unwrap();
        database
            .with_conn(|conn| {
                let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
                assert_eq!(mode, "wal");
                let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
                assert_eq!(synchronous, 1, "NORMAL");
                Ok(())
            })
            .unwrap();

        // A writer holds the file exclusively (a large sync snapshot chunk spills its cache to the database file)
        // while another connection reads. In the rollback journal that reader fails with `database is locked`.
        let mut writer = database.acquire().unwrap();
        let transaction = writer
            .transaction_with_behavior(TransactionBehavior::Exclusive)
            .unwrap();
        transaction
            .execute("UPDATE settings_meta SET revision = revision + 1 WHERE id = 1", [])
            .unwrap();
        let reader = Connection::open(&path).unwrap();
        reader.busy_timeout(Duration::from_millis(50)).unwrap();
        let revision: i64 = reader
            .query_row("SELECT revision FROM settings_meta WHERE id = 1", [], |row| row.get(0))
            .expect("a reader is not locked out by an open write transaction");
        assert_eq!(revision, 0, "readers see the last committed state");
        transaction.commit().unwrap();
    }

    #[test]
    fn a_read_only_handle_leaves_the_journal_mode_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bento.sqlite3");
        drop(Connection::open(&path).unwrap());
        let database = Database::open_with(
            &path,
            DatabaseOptions {
                read_only: true,
                skip_schema_check: true,
                ..DatabaseOptions::default()
            },
        )
        .unwrap();
        database
            .with_conn(|conn| {
                let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
                assert_eq!(mode, "delete");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn an_unknown_revision_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bento.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(ALEMBIC_VERSION_DDL).unwrap();
            conn.execute("INSERT INTO alembic_version VALUES ('0099_from_the_future')", [])
                .unwrap();
        }
        match Database::open(&path) {
            Err(DbError::SchemaRevision { found, expected }) => {
                assert_eq!(found.as_deref(), Some("0099_from_the_future"));
                assert_eq!(expected, ALEMBIC_HEAD);
            }
            other => panic!("unexpected {other:?}"),
        }
        let unversioned = dir.path().join("other.sqlite3");
        Connection::open(&unversioned)
            .unwrap()
            .execute_batch("CREATE TABLE t (x)")
            .unwrap();
        assert!(matches!(
            Database::open(&unversioned),
            Err(DbError::SchemaRevision { found: None, .. })
        ));
    }

    struct Counter(AtomicUsize, AtomicUsize);

    impl SessionHook for Counter {
        fn before_commit(&self, session: &mut Session<'_>) -> Result<(), DbError> {
            self.0.fetch_add(session.changes().len(), Ordering::SeqCst);
            Ok(())
        }
        fn after_rollback(&self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn hooks_see_session_writes_and_errors_roll_back() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::open(dir.path().join("bento.sqlite3")).unwrap();
        let counter = Arc::new(Counter(AtomicUsize::new(0), AtomicUsize::new(0)));
        database.add_hook(counter.clone());
        let now = Value::Text("2026-01-01 12:00:00.000000".into());
        database
            .transaction(|session| {
                session.insert(
                    "sync_state",
                    &[
                        ("key", Value::Text("a".into())),
                        ("value", Value::Text("1".into())),
                        ("updated_at", now.clone()),
                    ],
                )?;
                session.upsert(
                    "sync_state",
                    &[
                        ("key", Value::Text("a".into())),
                        ("value", Value::Text("2".into())),
                        ("updated_at", now.clone()),
                    ],
                )?;
                assert_eq!(session.changes()[1].op, RowOp::Update);
                assert_eq!(
                    session.changes()[1].before.as_ref().unwrap()[1].1,
                    Value::Text("1".into())
                );
                session.delete_where("sync_state", "\"key\" = ?", &[Value::Text("a".into())])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(counter.0.load(Ordering::SeqCst), 3);

        let failed: Result<(), DbError> = database.transaction(|session| {
            session.insert(
                "sync_state",
                &[
                    ("key", Value::Text("b".into())),
                    ("value", Value::Text("1".into())),
                    ("updated_at", now.clone()),
                ],
            )?;
            Err(DbError::invalid("boom"))
        });
        assert!(failed.is_err());
        assert_eq!(counter.1.load(Ordering::SeqCst), 1);
        let count: i64 = database
            .with_conn(|conn| Ok(conn.query_row("SELECT count(*) FROM sync_state", [], |row| row.get(0))?))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn urls_round_trip_to_paths() {
        assert_eq!(
            sqlite_path_from_url("sqlite:////tmp/x/bento.sqlite3"),
            PathBuf::from("/tmp/x/bento.sqlite3")
        );
        assert!(sqlite_url("/tmp/x.sqlite3").starts_with("sqlite:///"));
    }

    #[test]
    fn open_existing_never_creates_or_upgrades_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db").join("bento.sqlite3");
        Database::open_existing(&path).unwrap();
        assert!(!path.exists());
        Database::from_url(&sqlite_url(&path)).unwrap();
        assert!(!path.exists());
        let connection = Connection::open(&path).unwrap();
        assert_eq!(current_revision(&connection).unwrap(), None);
        drop(connection);
        let database = Database::open_existing(&path).unwrap();
        let revision = database.with_conn(current_revision).unwrap();
        assert_eq!(revision, None);
        Database::open(&path).unwrap();
        assert_eq!(
            Database::open_existing(&path)
                .unwrap()
                .with_conn(current_revision)
                .unwrap()
                .as_deref(),
            Some(head_revision())
        );
    }
}
