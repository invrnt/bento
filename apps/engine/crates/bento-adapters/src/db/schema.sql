-- SQLite schema of the Bento catalog at Alembic head `0024_pets` (apps/api/migrations), generated
-- from a database upgraded by `alembic upgrade head`. New databases are created from this file;
-- `bento_adapters::db::engine` then stamps `alembic_version`. Older catalogs are upgraded by
-- `bento_adapters::db::migrations`. FTS5 shadow tables and `sqlite_sequence` are created by SQLite itself.

CREATE TABLE folders (
	id VARCHAR(64) NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	parent_id VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	deleted_at DATETIME, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, added_by_user_id BIGINT, deleted_by_user_id BIGINT, pin_position FLOAT, 
	PRIMARY KEY (id), 
	FOREIGN KEY(parent_id) REFERENCES folders (id) ON DELETE SET NULL
);
CREATE INDEX ix_folders_parent_id ON folders (parent_id);
CREATE INDEX ix_folders_deleted_at ON folders (deleted_at);
CREATE TABLE albums (
	id VARCHAR(64) NOT NULL, 
	title VARCHAR(255) NOT NULL, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	deleted_at DATETIME, cover_asset_id VARCHAR(64), space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, added_by_user_id BIGINT, deleted_by_user_id BIGINT, 
	PRIMARY KEY (id)
);
CREATE INDEX ix_albums_deleted_at ON albums (deleted_at);
CREATE TABLE album_assets (
	album_id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (album_id, asset_id), 
	FOREIGN KEY(album_id) REFERENCES albums (id) ON DELETE CASCADE, 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_album_assets_asset_id ON album_assets (asset_id);
CREATE TABLE thumbnails (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	blob_ref_id VARCHAR(64), 
	width INTEGER, 
	height INTEGER, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE, 
	FOREIGN KEY(blob_ref_id) REFERENCES blob_refs (id) ON DELETE SET NULL
);
CREATE INDEX ix_thumbnails_asset_id ON thumbnails (asset_id);
CREATE TABLE asset_text (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	source VARCHAR(32) NOT NULL, 
	text TEXT NOT NULL, 
	language VARCHAR(32), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_asset_text_asset_id ON asset_text (asset_id);
CREATE INDEX ix_asset_text_source ON asset_text (source);
CREATE TABLE pdf_pages (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	page_number INTEGER NOT NULL, 
	text TEXT, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_pdf_pages_asset_id ON pdf_pages (asset_id);
CREATE TABLE ocr_blocks (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	page_number INTEGER, 
	text TEXT NOT NULL, 
	confidence FLOAT, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_ocr_blocks_asset_id ON ocr_blocks (asset_id);
CREATE TABLE manifest_events (
	id VARCHAR(64) NOT NULL, 
	type VARCHAR(64) NOT NULL, 
	entity_type VARCHAR(64) NOT NULL, 
	entity_id VARCHAR(128) NOT NULL, 
	payload JSON NOT NULL, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE INDEX ix_manifest_events_entity ON manifest_events (entity_type, entity_id);
CREATE INDEX ix_manifest_events_created_at ON manifest_events (created_at);
CREATE TABLE settings (
	"key" VARCHAR(128) NOT NULL, 
	value VARCHAR(2048) NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY ("key")
);
CREATE VIRTUAL TABLE asset_fts USING fts5(
            asset_id UNINDEXED,
            title,
            text,
            metadata,
            tokenize = 'unicode61'
        );
CREATE TABLE settings_meta (
	id INTEGER NOT NULL, 
	revision INTEGER DEFAULT '0' NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE setting_secret_references (
	"key" VARCHAR(128) NOT NULL, 
	reference VARCHAR(256), 
	configured BOOLEAN DEFAULT 0 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY ("key")
);
CREATE TABLE "blob_refs" (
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
	remote_deleted_at DATETIME, cipher_header_sha256 VARCHAR(64), space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE SET NULL
);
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
	created_at DATETIME NOT NULL, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	UNIQUE (op_id)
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
	is_current BOOLEAN DEFAULT 0 NOT NULL, introduced_by VARCHAR(64), first_seen_at DATETIME, reviewed_at DATETIME, 
	PRIMARY KEY (id)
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
	updated_at DATETIME NOT NULL, source_key VARCHAR(64), space_id VARCHAR(64), pinned BOOLEAN DEFAULT 0 NOT NULL, 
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
	updated_at DATETIME NOT NULL, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE inbox_items (
	message_id BIGINT NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	asset_id VARCHAR(64), 
	error_code VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (message_id)
);
CREATE INDEX ix_backup_files_source_key ON backup_files (source_id, source_key);
CREATE TABLE "cache_entries" (
	blob_ref_id VARCHAR(64) NOT NULL, 
	path VARCHAR(4096) NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	last_accessed_at DATETIME NOT NULL, 
	pinned BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (blob_ref_id)
);
CREATE INDEX ix_cache_entries_last_accessed_at ON cache_entries (last_accessed_at);
CREATE TABLE content_imports (
	id VARCHAR(64) NOT NULL, 
	owner VARCHAR(64) NOT NULL, 
	folder_id VARCHAR(64), 
	album_id VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	finished_at DATETIME, 
	dismissed_at DATETIME, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	PRIMARY KEY (id)
);
CREATE INDEX ix_content_imports_finished_at ON content_imports (finished_at);
CREATE TABLE content_import_items (
	import_id VARCHAR(64) NOT NULL, 
	client_index INTEGER NOT NULL, 
	status VARCHAR(16) NOT NULL, 
	asset_id VARCHAR(64), 
	error_code VARCHAR(64), 
	PRIMARY KEY (import_id, client_index), 
	FOREIGN KEY(import_id) REFERENCES content_imports (id) ON DELETE CASCADE
);
CREATE TABLE "asset_embeddings" (
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	provider VARCHAR(128) NOT NULL, 
	vector_ref VARCHAR(256) NOT NULL, 
	dimensions INTEGER NOT NULL, 
	created_at DATETIME NOT NULL, 
	space_id VARCHAR(160) NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_asset_embeddings_provider ON asset_embeddings (provider);
CREATE INDEX ix_asset_embeddings_asset_id ON asset_embeddings (asset_id);
CREATE INDEX ix_asset_embeddings_space_asset ON asset_embeddings (space_id, asset_id);
CREATE TABLE asset_embedding_chunks (
	space_id VARCHAR(160) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	chunk_no INTEGER NOT NULL, 
	page INTEGER, 
	vector BLOB NOT NULL, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, asset_id, chunk_no), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_asset_embedding_chunks_asset_id ON asset_embedding_chunks (asset_id);
CREATE TABLE embedding_spaces (
	id VARCHAR(160) NOT NULL, 
	model_id VARCHAR(64) NOT NULL, 
	revision VARCHAR(64) NOT NULL, 
	dims INTEGER NOT NULL, 
	modalities JSON NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	created_at DATETIME NOT NULL, 
	activated_at DATETIME, 
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX ux_embedding_spaces_active ON embedding_spaces (state) WHERE state = 'active';
CREATE TABLE model_installs (
	model_id VARCHAR(64) NOT NULL, 
	revision VARCHAR(64) NOT NULL, 
	file VARCHAR(255) NOT NULL, 
	bytes_total BIGINT NOT NULL, 
	bytes_done BIGINT DEFAULT 0 NOT NULL, 
	sha256 VARCHAR(64) NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	error_code VARCHAR(32), 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (model_id, revision, file)
);
CREATE TABLE smart_search_status (
	id INTEGER NOT NULL, 
	state VARCHAR(16) DEFAULT 'off' NOT NULL, 
	space_id VARCHAR(160), 
	bytes_done BIGINT DEFAULT 0 NOT NULL, 
	bytes_total BIGINT DEFAULT 0 NOT NULL, 
	waiting_network BOOLEAN DEFAULT 0 NOT NULL, 
	indexed_done INTEGER DEFAULT 0 NOT NULL, 
	indexed_total INTEGER DEFAULT 0 NOT NULL, 
	error_code VARCHAR(16), 
	failed_step VARCHAR(16), 
	was_ready BOOLEAN DEFAULT 0 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TABLE "assets" (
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
	replaced_by VARCHAR(64), space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, added_by_user_id BIGINT, deleted_by_user_id BIGINT, 
	PRIMARY KEY (id), 
	FOREIGN KEY(folder_id) REFERENCES folders (id) ON DELETE SET NULL
);
CREATE INDEX ix_assets_folder_id ON assets (folder_id);
CREATE INDEX ix_assets_sha256 ON assets (sha256);
CREATE INDEX ix_assets_mode_deleted ON assets (mode, deleted_at);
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
CREATE TABLE "backup_sources" (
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
	one_shot BOOLEAN DEFAULT 0 NOT NULL, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (path)
);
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
CREATE TABLE asset_ocr_checks (
	asset_id VARCHAR(64) NOT NULL, 
	checked_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TABLE thumbnail_packs (
	id VARCHAR(64) NOT NULL, 
	blob_ref_id VARCHAR(64), 
	min_taken_local VARCHAR(32), 
	max_taken_local VARCHAR(32), 
	entry_count INTEGER DEFAULT 0 NOT NULL, 
	created_at DATETIME NOT NULL, 
	deleted_at DATETIME, space_id VARCHAR(64) DEFAULT 'personal' NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(blob_ref_id) REFERENCES blob_refs (id) ON DELETE SET NULL
);
CREATE INDEX ix_thumbnail_packs_max_taken_local ON thumbnail_packs (max_taken_local);
CREATE TABLE thumbnail_pack_entries (
	pack_id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	width INTEGER, 
	height INTEGER, 
	format VARCHAR(16), 
	payload_offset INTEGER, 
	byte_offset INTEGER, 
	byte_length INTEGER, 
	PRIMARY KEY (pack_id, asset_id), 
	FOREIGN KEY(pack_id) REFERENCES thumbnail_packs (id) ON DELETE CASCADE
);
CREATE INDEX ix_thumbnail_pack_entries_asset_id ON thumbnail_pack_entries (asset_id);
CREATE TABLE "jobs" (
	id VARCHAR(64) NOT NULL, 
	type VARCHAR(64) NOT NULL, 
	status VARCHAR(32) NOT NULL, 
	priority INTEGER NOT NULL, 
	payload JSON NOT NULL, 
	attempts INTEGER DEFAULT 0 NOT NULL, 
	max_attempts INTEGER NOT NULL, 
	asset_id VARCHAR(64), 
	locked_by VARCHAR(128), 
	locked_at DATETIME, 
	run_after DATETIME, 
	error TEXT, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	abandoned INTEGER DEFAULT 0 NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE SET NULL
);
CREATE INDEX ix_jobs_claim ON jobs (status, run_after, priority, created_at);
CREATE INDEX ix_jobs_asset_id ON jobs (asset_id);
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
CREATE INDEX ix_folders_space_id ON folders (space_id);
CREATE INDEX ix_assets_space_id ON assets (space_id);
CREATE INDEX ix_albums_space_id ON albums (space_id);
CREATE INDEX ix_blob_refs_space_id ON blob_refs (space_id);
CREATE INDEX ix_thumbnail_packs_space_id ON thumbnail_packs (space_id);
CREATE INDEX ix_upload_sessions_space_id ON upload_sessions (space_id);
CREATE INDEX ix_backup_sources_space_id ON backup_sources (space_id);
CREATE INDEX ix_content_imports_space_id ON content_imports (space_id);
CREATE INDEX ix_sync_outbox_space_id ON sync_outbox (space_id);
CREATE TABLE "sync_field_clocks" (
	space_id VARCHAR(64) NOT NULL, 
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	field VARCHAR(64) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	PRIMARY KEY (space_id, entity, entity_id, field)
);
CREATE TABLE "sync_purged" (
	space_id VARCHAR(64) NOT NULL, 
	entity VARCHAR(32) NOT NULL, 
	entity_id VARCHAR(160) NOT NULL, 
	hlc VARCHAR(96) NOT NULL, 
	purged_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, entity, entity_id)
);
CREATE TABLE "sync_applied_batches" (
	space_id VARCHAR(64) NOT NULL, 
	batch_id VARCHAR(64) NOT NULL, 
	message_id BIGINT NOT NULL, 
	applied_at DATETIME NOT NULL, 
	PRIMARY KEY (space_id, batch_id)
);
CREATE INDEX ix_folders_pin_position ON folders (pin_position);
CREATE TABLE playback_copies (
	asset_id VARCHAR(64) NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	reason VARCHAR(64), 
	attempts INTEGER DEFAULT 0 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TABLE takeout_imports (
	id VARCHAR(64) NOT NULL, 
	status VARCHAR(16) NOT NULL, 
	sources TEXT NOT NULL, 
	albums TEXT NOT NULL, 
	total INTEGER DEFAULT 0 NOT NULL, 
	imported INTEGER DEFAULT 0 NOT NULL, 
	duplicates INTEGER DEFAULT 0 NOT NULL, 
	failed INTEGER DEFAULT 0 NOT NULL, 
	skipped INTEGER DEFAULT 0 NOT NULL, 
	current TEXT, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	finished_at DATETIME, 
	reason VARCHAR(32), 
	PRIMARY KEY (id)
);
CREATE INDEX ix_takeout_imports_status ON takeout_imports (status);
CREATE TABLE takeout_import_items (
	import_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	source_index INTEGER NOT NULL, 
	path TEXT NOT NULL, 
	rel_path TEXT NOT NULL, 
	file_name TEXT NOT NULL, 
	size_bytes BIGINT NOT NULL, 
	kind VARCHAR(16) NOT NULL, 
	taken_ms BIGINT, 
	lat FLOAT, 
	lon FLOAT, 
	favorited BOOLEAN DEFAULT 0 NOT NULL, 
	albums TEXT NOT NULL, 
	status VARCHAR(16) NOT NULL, 
	asset_id VARCHAR(64), 
	error VARCHAR(64), 
	attempts INTEGER DEFAULT 0 NOT NULL, 
	PRIMARY KEY (import_id, idx), 
	FOREIGN KEY(import_id) REFERENCES takeout_imports (id) ON DELETE CASCADE
);
CREATE INDEX ix_takeout_import_items_status ON takeout_import_items (import_id, status);
CREATE INDEX ix_takeout_import_items_open ON takeout_import_items (import_id, idx) WHERE status IN ('pending', 'importing');
CREATE TABLE space_transfers (
	id VARCHAR(64) NOT NULL, 
	mode VARCHAR(8) NOT NULL, 
	source_space_id VARCHAR(64) NOT NULL, 
	target_space_id VARCHAR(64) NOT NULL, 
	target_album_id VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	cancelled_at DATETIME, 
	finished_at DATETIME, 
	undone_at DATETIME, 
	PRIMARY KEY (id)
);
CREATE INDEX ix_space_transfers_finished_at ON space_transfers (finished_at);
CREATE TABLE space_transfer_items (
	transfer_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	source_asset_id VARCHAR(64) NOT NULL, 
	target_folder_id VARCHAR(64), 
	copy_asset_id VARCHAR(64) NOT NULL, 
	created BOOLEAN DEFAULT 0 NOT NULL, 
	status VARCHAR(16) NOT NULL, 
	error VARCHAR(64), 
	PRIMARY KEY (transfer_id, idx), 
	FOREIGN KEY(transfer_id) REFERENCES space_transfers (id) ON DELETE CASCADE
);
CREATE INDEX ix_space_transfer_items_open ON space_transfer_items (status, copy_asset_id) WHERE status IN ('pending', 'copying', 'stored');
CREATE TABLE space_transfer_folders (
	transfer_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	source_folder_id VARCHAR(64) NOT NULL, 
	target_folder_id VARCHAR(64) NOT NULL, 
	created BOOLEAN DEFAULT 0 NOT NULL, 
	trashed BOOLEAN DEFAULT 0 NOT NULL, 
	PRIMARY KEY (transfer_id, idx), 
	FOREIGN KEY(transfer_id) REFERENCES space_transfers (id) ON DELETE CASCADE
);
CREATE TABLE trash_seen (
	entity VARCHAR(16) NOT NULL, 
	entity_id VARCHAR(64) NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	deleted_at DATETIME, 
	seen_at DATETIME NOT NULL, 
	by_user_id BIGINT, 
	PRIMARY KEY (entity, entity_id)
);
CREATE INDEX ix_trash_seen_space_id ON trash_seen (space_id);
CREATE TABLE asset_dhashes (
	asset_id VARCHAR(64) NOT NULL, 
	dhash BIGINT, 
	computed_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TABLE space_likes (
	space_id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	user_id BIGINT NOT NULL, 
	liked BOOLEAN NOT NULL, 
	hlc VARCHAR(64) NOT NULL, 
	message_id BIGINT, 
	PRIMARY KEY (space_id, asset_id, user_id)
);
CREATE TABLE space_comments (
	space_id VARCHAR(64) NOT NULL, 
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	author_user_id BIGINT NOT NULL, 
	text TEXT, 
	created_hlc VARCHAR(64) NOT NULL, 
	text_hlc VARCHAR(64) NOT NULL, 
	edited BOOLEAN DEFAULT 0 NOT NULL, 
	message_id BIGINT, 
	deleted_by_user_id BIGINT, 
	PRIMARY KEY (space_id, id)
);
CREATE INDEX ix_space_comments_asset ON space_comments (space_id, asset_id);
CREATE TABLE space_social_outbox (
	seq INTEGER NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	op TEXT NOT NULL, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (seq)
);
CREATE INDEX ix_space_social_outbox_space_id ON space_social_outbox (space_id);
CREATE INDEX ix_blob_parts_message_id ON blob_parts (message_id);

CREATE TABLE people (
	id VARCHAR(64) NOT NULL, 
	name VARCHAR(255), 
	hidden BOOLEAN DEFAULT 0 NOT NULL, 
	merged_into VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	deleted_at DATETIME, 
	PRIMARY KEY (id)
);
CREATE TABLE asset_faces (
	asset_id VARCHAR(64) NOT NULL, 
	model VARCHAR(64) NOT NULL, 
	record TEXT NOT NULL, 
	face_count INTEGER NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TABLE face_labels (
	asset_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	person_id VARCHAR(64) NOT NULL, 
	verdict VARCHAR(8) NOT NULL, 
	PRIMARY KEY (asset_id, idx, person_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_face_labels_person_id ON face_labels (person_id);
CREATE TABLE face_groups (
	asset_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	group_id VARCHAR(64) NOT NULL, 
	quality FLOAT DEFAULT 0 NOT NULL, 
	box VARCHAR(64), kind VARCHAR(8) DEFAULT 'person' NOT NULL, 
	PRIMARY KEY (asset_id, idx), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_face_groups_group_id ON face_groups (group_id);
CREATE TABLE people_meta (
	id INTEGER NOT NULL CHECK (id = 1), 
	revision INTEGER NOT NULL, 
	grouped_revision INTEGER NOT NULL, 
	enabled BOOLEAN DEFAULT 1 NOT NULL, 
	PRIMARY KEY (id)
);
CREATE TRIGGER tr_people_insert AFTER INSERT ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_people_update AFTER UPDATE ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_people_delete AFTER DELETE ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_insert AFTER INSERT ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_update AFTER UPDATE ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_delete AFTER DELETE ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_insert AFTER INSERT ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_update AFTER UPDATE ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_delete AFTER DELETE ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TABLE asset_pets (
	asset_id VARCHAR(64) NOT NULL, 
	model VARCHAR(64) NOT NULL, 
	record TEXT NOT NULL, 
	pet_count INTEGER NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TRIGGER tr_asset_pets_insert AFTER INSERT ON asset_pets BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_pets_update AFTER UPDATE ON asset_pets BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_pets_delete AFTER DELETE ON asset_pets BEGIN UPDATE people_meta SET revision = revision + 1; END;
-- Seed rows written by the migrations (0003, 0009, 0015, 0022). Python stores `spaces` timestamps with microseconds.
INSERT INTO settings_meta (id, revision, updated_at) VALUES (1, 0, CURRENT_TIMESTAMP);
INSERT INTO smart_search_status (id, state, updated_at) VALUES (1, 'off', CURRENT_TIMESTAMP);
INSERT INTO spaces (id, kind, role, state, notify, created_at, updated_at) VALUES ('personal', 'personal', 'owner', 'active', 1, strftime('%Y-%m-%d %H:%M:%f000', 'now'), strftime('%Y-%m-%d %H:%M:%f000', 'now'));
INSERT INTO people_meta (id, revision, grouped_revision, enabled) VALUES (1, 0, 0, 1);
