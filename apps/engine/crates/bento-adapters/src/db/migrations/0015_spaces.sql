-- `0014_job_abandoned_count` -> `0015_spaces`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE spaces (
	id VARCHAR(64) NOT NULL, 
	kind VARCHAR(16) NOT NULL, 
	name VARCHAR(255), 
	color VARCHAR(16), 
	role VARCHAR(16) NOT NULL, 
	owner_user_id BIGINT, 
	files_channel_id BIGINT, 
	sync_channel_id BIGINT, 
	state VARCHAR(16) DEFAULT 'active' NOT NULL, 
	created_at DATETIME NOT NULL, 
	joined_at DATETIME, 
	ended_at DATETIME, 
	notify BOOLEAN DEFAULT 1 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE space_members (
	space_id VARCHAR(64) NOT NULL, 
	user_id BIGINT NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	username VARCHAR(64), 
	role VARCHAR(16) NOT NULL, 
	sign_pub VARCHAR(128) NOT NULL, 
	box_pub VARCHAR(128) NOT NULL, 
	key_version INTEGER NOT NULL, 
	added_at DATETIME NOT NULL, 
	removed_at DATETIME, 
	left_at DATETIME, 
	verified_fingerprint VARCHAR(128), 
	avatar_checked_at DATETIME, 
	PRIMARY KEY (space_id, user_id), 
	FOREIGN KEY(space_id) REFERENCES spaces (id) ON DELETE CASCADE
);
CREATE TABLE space_invites (
	id VARCHAR(64) NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	created_at DATETIME NOT NULL, 
	expires_at DATETIME NOT NULL, 
	sync_link VARCHAR(255), 
	files_link VARCHAR(255), 
	state VARCHAR(16) NOT NULL, 
	approved_user_id BIGINT, 
	completed_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(space_id) REFERENCES spaces (id) ON DELETE CASCADE
);
CREATE INDEX ix_space_invites_space_id ON space_invites (space_id);
CREATE TABLE space_invite_requests (
	invite_id VARCHAR(64) NOT NULL, 
	user_id BIGINT NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	username VARCHAR(64), 
	is_contact BOOLEAN DEFAULT 0 NOT NULL, 
	requested_at DATETIME NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	PRIMARY KEY (invite_id, user_id), 
	FOREIGN KEY(invite_id) REFERENCES space_invites (id) ON DELETE CASCADE
);
CREATE TABLE space_joins (
	id VARCHAR(64) NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	invite_id VARCHAR(64) NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	color VARCHAR(16), 
	owner_name VARCHAR(255), 
	owner_user_id BIGINT, 
	state VARCHAR(24) NOT NULL, 
	error_code VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	expires_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE space_events (
	space_id VARCHAR(64) NOT NULL, 
	user_id BIGINT NOT NULL, 
	day VARCHAR(10) NOT NULL, 
	kind VARCHAR(16) NOT NULL, 
	count INTEGER DEFAULT 0 NOT NULL, 
	last_at DATETIME NOT NULL, 
	sample_asset_ids JSON NOT NULL, 
	PRIMARY KEY (space_id, user_id, day, kind)
);
CREATE TABLE space_sync_state (
	space_id VARCHAR(64) NOT NULL, 
	"key" VARCHAR(128) NOT NULL, 
	value TEXT NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, "key")
);
ALTER TABLE folders ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
ALTER TABLE folders ADD COLUMN added_by_user_id BIGINT;
ALTER TABLE folders ADD COLUMN deleted_by_user_id BIGINT;
CREATE INDEX ix_folders_space_id ON folders (space_id);
ALTER TABLE assets ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
ALTER TABLE assets ADD COLUMN added_by_user_id BIGINT;
ALTER TABLE assets ADD COLUMN deleted_by_user_id BIGINT;
CREATE INDEX ix_assets_space_id ON assets (space_id);
ALTER TABLE albums ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
ALTER TABLE albums ADD COLUMN added_by_user_id BIGINT;
ALTER TABLE albums ADD COLUMN deleted_by_user_id BIGINT;
CREATE INDEX ix_albums_space_id ON albums (space_id);
ALTER TABLE blob_refs ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_blob_refs_space_id ON blob_refs (space_id);
ALTER TABLE thumbnail_packs ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_thumbnail_packs_space_id ON thumbnail_packs (space_id);
ALTER TABLE upload_sessions ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_upload_sessions_space_id ON upload_sessions (space_id);
ALTER TABLE backup_sources ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_backup_sources_space_id ON backup_sources (space_id);
ALTER TABLE content_imports ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_content_imports_space_id ON content_imports (space_id);
ALTER TABLE sync_outbox ADD COLUMN space_id VARCHAR(64) DEFAULT 'personal' NOT NULL;
CREATE INDEX ix_sync_outbox_space_id ON sync_outbox (space_id);
CREATE TABLE _tmp_0015_sync_field_clocks (
	space_id VARCHAR(64) NOT NULL, 
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	field VARCHAR(64) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	PRIMARY KEY (space_id, entity, entity_id, field)
);
INSERT INTO _tmp_0015_sync_field_clocks (space_id, entity, entity_id, field, hlc) SELECT 'personal', entity, entity_id, field, hlc FROM sync_field_clocks;
DROP TABLE sync_field_clocks;
ALTER TABLE _tmp_0015_sync_field_clocks RENAME TO sync_field_clocks;
CREATE TABLE _tmp_0015_sync_purged (
	space_id VARCHAR(64) NOT NULL, 
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	purged_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, entity, entity_id)
);
INSERT INTO _tmp_0015_sync_purged (space_id, entity, entity_id, hlc, purged_at) SELECT 'personal', entity, entity_id, hlc, purged_at FROM sync_purged;
DROP TABLE sync_purged;
ALTER TABLE _tmp_0015_sync_purged RENAME TO sync_purged;
CREATE TABLE _tmp_0015_sync_applied_batches (
	space_id VARCHAR(64) NOT NULL, 
	batch_id VARCHAR(64) NOT NULL, 
	message_id BIGINT NOT NULL, 
	applied_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, batch_id)
);
INSERT INTO _tmp_0015_sync_applied_batches (space_id, batch_id, message_id, applied_at) SELECT 'personal', batch_id, message_id, applied_at FROM sync_applied_batches;
DROP TABLE sync_applied_batches;
ALTER TABLE _tmp_0015_sync_applied_batches RENAME TO sync_applied_batches;
-- rust: insert_personal_space
INSERT INTO space_sync_state (space_id, key, value, updated_at) SELECT 'personal', key, value, updated_at FROM sync_state WHERE key IN ('initial_publish', 'last_applied_message_id', 'epoch_floor', 'removed_device_ids', 'last_push_at', 'last_pull_at', 'ops_since_snapshot', 'last_snapshot_at', 'bootstrap', 'snapshot_requested_at', 'skipped_messages', 'last_skipped', 'skipped_ops', 'own_batch_message_ids', 'loop') OR substr(key, 1, 6) = 'vault.' OR substr(key, 1, 13) = 'inbox.cursor.';
DELETE FROM sync_state WHERE key IN ('initial_publish', 'last_applied_message_id', 'epoch_floor', 'removed_device_ids', 'last_push_at', 'last_pull_at', 'ops_since_snapshot', 'last_snapshot_at', 'bootstrap', 'snapshot_requested_at', 'skipped_messages', 'last_skipped', 'skipped_ops', 'own_batch_message_ids', 'loop') OR substr(key, 1, 6) = 'vault.' OR substr(key, 1, 13) = 'inbox.cursor.';
