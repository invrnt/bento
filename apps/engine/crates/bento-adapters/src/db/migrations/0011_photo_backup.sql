-- `0010_text_extraction_backfill` -> `0011_photo_backup`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE _alembic_tmp_assets (
	id VARCHAR(64) NOT NULL, 
	kind VARCHAR(32) NOT NULL, 
	mode VARCHAR(32) NOT NULL, 
	folder_id VARCHAR(64), 
	filename VARCHAR(512) NOT NULL, 
	original_filename VARCHAR(512) NOT NULL, 
	mime_type VARCHAR(255) NOT NULL, 
	size_bytes INTEGER NOT NULL, 
	sha256 VARCHAR(64) NOT NULL, 
	taken_at DATETIME, 
	exif JSON, 
	processing_state VARCHAR(64) NOT NULL, 
	favorite BOOLEAN DEFAULT 0 NOT NULL, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	deleted_at DATETIME, 
	origin VARCHAR(32), 
	taken_offset_min INTEGER, 
	taken_local VARCHAR(26), 
	taken_source VARCHAR(24), 
	width INTEGER, 
	height INTEGER, 
	duration_ms INTEGER, 
	gps_lat FLOAT, 
	gps_lon FLOAT, 
	camera_make VARCHAR(128), 
	camera_model VARCHAR(128), 
	media_subtype VARCHAR(24), 
	motion_video_bytes BIGINT, 
	thumbhash VARCHAR(64), 
	placement VARCHAR(8) DEFAULT 'auto' NOT NULL, 
	rotation INTEGER DEFAULT 0 NOT NULL, 
	replaced_by VARCHAR(64), 
	PRIMARY KEY (id), 
	FOREIGN KEY(folder_id) REFERENCES folders (id) ON DELETE SET NULL
);
INSERT INTO _alembic_tmp_assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, taken_at, exif, processing_state, favorite, created_at, updated_at, deleted_at, origin) SELECT assets.id, assets.kind, assets.mode, assets.folder_id, assets.filename, assets.original_filename, assets.mime_type, assets.size_bytes, assets.sha256, assets.taken_at, assets.exif, assets.processing_state, assets.favorite, assets.created_at, assets.updated_at, assets.deleted_at, assets.origin 
FROM assets;
DROP TABLE assets;
ALTER TABLE _alembic_tmp_assets RENAME TO assets;
CREATE INDEX ix_assets_taken_at ON assets (taken_at);
CREATE INDEX ix_assets_sha256 ON assets (sha256);
CREATE INDEX ix_assets_folder_id ON assets (folder_id);
CREATE INDEX ix_assets_mode_deleted ON assets (mode, deleted_at);
DROP INDEX ix_assets_taken_at;
CREATE INDEX ix_assets_timeline ON assets (mode, deleted_at, taken_local, id);
CREATE INDEX ix_assets_subtype ON assets (media_subtype);
CREATE TABLE asset_sources (
	asset_id VARCHAR(64) NOT NULL, 
	device_id VARCHAR(64) NOT NULL, 
	kind VARCHAR(24) NOT NULL, 
	label VARCHAR(255) DEFAULT '' NOT NULL, 
	bucket_kind VARCHAR(24), 
	added_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id, device_id, kind, label), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_asset_sources_device_id ON asset_sources (device_id);
CREATE TABLE _alembic_tmp_backup_sources (
	id VARCHAR(64) NOT NULL, 
	path VARCHAR(4096) NOT NULL, 
	label VARCHAR(255) NOT NULL, 
	enabled BOOLEAN DEFAULT 1 NOT NULL, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	last_scan_at DATETIME, 
	error_code VARCHAR(64), 
	kind VARCHAR(16) DEFAULT 'folder' NOT NULL, 
	bucket_id VARCHAR(64), 
	since_ms BIGINT, 
	bucket_kind VARCHAR(24), 
	one_shot BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (path)
);
INSERT INTO _alembic_tmp_backup_sources (id, path, label, enabled, created_at, updated_at, last_scan_at, error_code, kind, bucket_id) SELECT backup_sources.id, backup_sources.path, backup_sources.label, backup_sources.enabled, backup_sources.created_at, backup_sources.updated_at, backup_sources.last_scan_at, backup_sources.error_code, backup_sources.kind, backup_sources.bucket_id 
FROM backup_sources;
DROP TABLE backup_sources;
ALTER TABLE _alembic_tmp_backup_sources RENAME TO backup_sources;
CREATE TABLE backup_seen_buckets (
	bucket_id VARCHAR(64) NOT NULL, 
	first_seen_at DATETIME, 
	acknowledged BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (bucket_id)
);
CREATE TABLE media_store_cursor (
	volume VARCHAR(64) NOT NULL, 
	generation BIGINT NOT NULL, 
	updated_at DATETIME, 
	PRIMARY KEY (volume)
);
