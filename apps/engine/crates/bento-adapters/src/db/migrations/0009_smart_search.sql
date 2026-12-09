-- `0008_android_gaps` -> `0009_smart_search`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE asset_embeddings ADD COLUMN space_id VARCHAR(160);
-- rust: backfill_legacy_space_ids
CREATE TABLE _alembic_tmp_asset_embeddings (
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
INSERT INTO _alembic_tmp_asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at, space_id) SELECT asset_embeddings.id, asset_embeddings.asset_id, asset_embeddings.provider, asset_embeddings.vector_ref, asset_embeddings.dimensions, asset_embeddings.created_at, asset_embeddings.space_id 
FROM asset_embeddings;
DROP TABLE asset_embeddings;
ALTER TABLE _alembic_tmp_asset_embeddings RENAME TO asset_embeddings;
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
INSERT INTO smart_search_status (id, state, updated_at) VALUES (1, 'off', CURRENT_TIMESTAMP);
-- rust: rewrite_embedding_settings
