-- `0005_asset_origin` -> `0006_sync_trust`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE blob_refs ADD COLUMN cipher_header_sha256 VARCHAR(64);
ALTER TABLE devices ADD COLUMN introduced_by VARCHAR(64);
ALTER TABLE devices ADD COLUMN first_seen_at DATETIME;
ALTER TABLE devices ADD COLUMN reviewed_at DATETIME;
UPDATE devices SET first_seen_at = added_at, reviewed_at = added_at;
