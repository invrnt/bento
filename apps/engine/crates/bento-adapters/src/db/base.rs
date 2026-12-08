//! Port of `bento/adapters/db/base.py`.
//!
//! Python's declarative `Base` owns the table metadata (`Base.metadata.create_all`). In Rust the metadata is the
//! row structs of [`crate::db::models`] plus the DDL of `schema.sql`; `Base::create_all` builds every table on a
//! bare connection, like `Base.metadata.create_all(engine)` in the Python tests (no `alembic_version` stamp).

use rusqlite::Connection;

use crate::db::engine::{DbError, SCHEMA_SQL};

/// The table metadata of the catalog.
pub struct Base;

impl Base {
    /// Create every table, index and seed row of the schema on `connection`.
    pub fn create_all(connection: &Connection) -> Result<(), DbError> {
        connection.execute_batch(SCHEMA_SQL)?;
        Ok(())
    }
}
