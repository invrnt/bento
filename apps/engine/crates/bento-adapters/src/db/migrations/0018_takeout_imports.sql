-- `0017_playback_copies` -> `0018_takeout_imports`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0018_takeout_imports.sql. Google Takeout imports and their items
-- (docs/api/takeout-import-contract.md), device-local, never synced.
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
