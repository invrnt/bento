-- `0002_blob_encryption_metadata` -> `0003_versioned_settings`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE settings_meta (
	id INTEGER NOT NULL, 
	revision INTEGER DEFAULT '0' NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);
INSERT INTO settings_meta(id, revision, updated_at) VALUES (1, 0, CURRENT_TIMESTAMP);
CREATE TABLE setting_secret_references (
	"key" VARCHAR(128) NOT NULL, 
	reference VARCHAR(256), 
	configured BOOLEAN DEFAULT 0 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY ("key")
);
