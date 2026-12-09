-- `0001_initial_sqlite_schema` -> `0002_blob_encryption_metadata`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE blob_refs ADD COLUMN encryption_mode VARCHAR(32) DEFAULT 'none' NOT NULL;
ALTER TABLE blob_refs ADD COLUMN encryption_key_id VARCHAR(128);
ALTER TABLE blob_refs ADD COLUMN encryption_nonce VARCHAR(64);
ALTER TABLE blob_refs ADD COLUMN encryption_tag VARCHAR(64);
