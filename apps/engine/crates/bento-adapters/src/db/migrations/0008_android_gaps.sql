-- `0007_android_device` -> `0008_android_gaps`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE albums ADD COLUMN cover_asset_id VARCHAR(64);
CREATE TABLE content_imports (
	id VARCHAR(64) NOT NULL, 
	owner VARCHAR(64) NOT NULL, 
	folder_id VARCHAR(64), 
	album_id VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	finished_at DATETIME, 
	dismissed_at DATETIME, 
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
