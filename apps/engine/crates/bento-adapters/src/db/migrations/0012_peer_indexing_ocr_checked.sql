-- `0011_photo_backup` -> `0012_peer_indexing_ocr_checked`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE asset_ocr_checks (
	asset_id VARCHAR(64) NOT NULL, 
	checked_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
