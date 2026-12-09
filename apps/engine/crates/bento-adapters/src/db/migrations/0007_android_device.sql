-- `0006_sync_trust` -> `0007_android_device`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE backup_sources ADD COLUMN kind VARCHAR(16) DEFAULT 'folder' NOT NULL;
ALTER TABLE backup_sources ADD COLUMN bucket_id VARCHAR(64);
ALTER TABLE backup_files ADD COLUMN source_key VARCHAR(64);
CREATE INDEX ix_backup_files_source_key ON backup_files (source_id, source_key);
CREATE TABLE _alembic_tmp_cache_entries (
	blob_ref_id VARCHAR(64) NOT NULL, 
	path VARCHAR(4096) NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	last_accessed_at DATETIME NOT NULL, 
	pinned BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (blob_ref_id)
);
INSERT INTO _alembic_tmp_cache_entries (blob_ref_id, path, size_bytes, last_accessed_at) SELECT cache_entries.blob_ref_id, cache_entries.path, cache_entries.size_bytes, cache_entries.last_accessed_at 
FROM cache_entries;
DROP TABLE cache_entries;
ALTER TABLE _alembic_tmp_cache_entries RENAME TO cache_entries;
CREATE INDEX ix_cache_entries_last_accessed_at ON cache_entries (last_accessed_at);
