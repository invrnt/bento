-- `0018_takeout_imports` -> `0019_space_transfers`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0019_space_transfers.sql. Copies and moves between spaces with their items and folders
-- (docs/api/shared-spaces-contract.md, section 7), and where each backed-up file goes. Device-local, never synced.
ALTER TABLE backup_files ADD COLUMN space_id VARCHAR(64);
ALTER TABLE backup_files ADD COLUMN pinned BOOLEAN DEFAULT 0 NOT NULL;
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
