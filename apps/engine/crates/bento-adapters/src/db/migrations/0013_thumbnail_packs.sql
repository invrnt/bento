-- `0012_peer_indexing_ocr_checked` -> `0013_thumbnail_packs`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE thumbnail_packs (
	id VARCHAR(64) NOT NULL, 
	blob_ref_id VARCHAR(64), 
	min_taken_local VARCHAR(32), 
	max_taken_local VARCHAR(32), 
	entry_count INTEGER DEFAULT 0 NOT NULL, 
	created_at DATETIME NOT NULL, 
	deleted_at DATETIME, 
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
