-- `0003_versioned_settings` -> `0004_telegram_first`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE _alembic_tmp_blob_refs (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64), 
	backend VARCHAR(32) NOT NULL, 
	kind VARCHAR(32) NOT NULL, 
	object_key VARCHAR(1024) NOT NULL, 
	size_bytes INTEGER NOT NULL, 
	sha256 VARCHAR(64), 
	chat_id VARCHAR(128), 
	message_id VARCHAR(128), 
	file_id VARCHAR(512), 
	file_unique_id VARCHAR(512), 
	created_at DATETIME NOT NULL, 
	encryption_mode VARCHAR(32) DEFAULT 'none' NOT NULL, 
	encryption_key_id VARCHAR(128), 
	encryption_nonce VARCHAR(64), 
	encryption_tag VARCHAR(64), 
	key_epoch INTEGER, 
	format_version INTEGER DEFAULT 1 NOT NULL, 
	remote_deleted_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE SET NULL
);
INSERT INTO _alembic_tmp_blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, chat_id, message_id, file_id, file_unique_id, created_at, encryption_mode, encryption_key_id, encryption_nonce, encryption_tag) SELECT blob_refs.id, blob_refs.asset_id, blob_refs.backend, blob_refs.kind, blob_refs.object_key, blob_refs.size_bytes, blob_refs.sha256, blob_refs.chat_id, blob_refs.message_id, blob_refs.file_id, blob_refs.file_unique_id, blob_refs.created_at, blob_refs.encryption_mode, blob_refs.encryption_key_id, blob_refs.encryption_nonce, blob_refs.encryption_tag 
FROM blob_refs;
DROP TABLE blob_refs;
ALTER TABLE _alembic_tmp_blob_refs RENAME TO blob_refs;
CREATE INDEX ix_blob_refs_asset_id ON blob_refs (asset_id);
CREATE TABLE blob_parts (
	blob_ref_id VARCHAR(64) NOT NULL, 
	part_index INTEGER NOT NULL, 
	channel_id VARCHAR(128) NOT NULL, 
	message_id VARCHAR(128) NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	PRIMARY KEY (blob_ref_id, part_index), 
	FOREIGN KEY(blob_ref_id) REFERENCES blob_refs (id) ON DELETE CASCADE
);
CREATE TABLE sync_outbox (
	seq INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, 
	op_id VARCHAR(64) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	kind VARCHAR(16) NOT NULL, 
	fields JSON NOT NULL, 
	size_bytes INTEGER NOT NULL, 
	created_at DATETIME NOT NULL, 
	UNIQUE (op_id)
);
CREATE TABLE sync_field_clocks (
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	field VARCHAR(64) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	PRIMARY KEY (entity, entity_id, field)
);
CREATE TABLE sync_purged (
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	purged_at DATETIME NOT NULL, 
	PRIMARY KEY (entity, entity_id)
);
CREATE TABLE sync_applied_batches (
	batch_id VARCHAR(64) NOT NULL, 
	message_id BIGINT NOT NULL, 
	applied_at DATETIME NOT NULL, 
	PRIMARY KEY (batch_id)
);
CREATE TABLE sync_state (
	"key" VARCHAR(128) NOT NULL, 
	value TEXT NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY ("key")
);
CREATE TABLE devices (
	id VARCHAR(64) NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	platform VARCHAR(32) NOT NULL, 
	public_key VARCHAR(128) NOT NULL, 
	telegram_auth_hash BIGINT, 
	added_at DATETIME NOT NULL, 
	last_seen_at DATETIME, 
	removed_at DATETIME, 
	is_current BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE backup_sources (
	id VARCHAR(64) NOT NULL, 
	path VARCHAR(4096) NOT NULL, 
	label VARCHAR(255) NOT NULL, 
	enabled BOOLEAN DEFAULT 1 NOT NULL, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	last_scan_at DATETIME, 
	error_code VARCHAR(64), 
	PRIMARY KEY (id), 
	UNIQUE (path)
);
CREATE TABLE backup_files (
	source_id VARCHAR(64) NOT NULL, 
	relative_path VARCHAR(4096) NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	mtime_ns BIGINT NOT NULL, 
	sha256 VARCHAR(64), 
	asset_id VARCHAR(64), 
	state VARCHAR(16) NOT NULL, 
	error_code VARCHAR(64), 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (source_id, relative_path), 
	FOREIGN KEY(source_id) REFERENCES backup_sources (id) ON DELETE CASCADE
);
CREATE INDEX ix_backup_files_state ON backup_files (state);
CREATE TABLE upload_sessions (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64), 
	blob_ref_id VARCHAR(64), 
	source_path VARCHAR(4096) NOT NULL, 
	blob_kind VARCHAR(32) NOT NULL, 
	epoch INTEGER NOT NULL, 
	file_salt BLOB NOT NULL, 
	nonce_prefix BLOB NOT NULL, 
	segment_size INTEGER NOT NULL, 
	plaintext_size BIGINT NOT NULL, 
	ciphertext_size BIGINT NOT NULL, 
	completed_parts JSON NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	error_code VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE cache_entries (
	blob_ref_id VARCHAR(64) NOT NULL, 
	path VARCHAR(4096) NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	last_accessed_at DATETIME NOT NULL, 
	PRIMARY KEY (blob_ref_id)
);
CREATE INDEX ix_cache_entries_last_accessed_at ON cache_entries (last_accessed_at);
CREATE TABLE inbox_items (
	message_id BIGINT NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	asset_id VARCHAR(64), 
	error_code VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (message_id)
);
