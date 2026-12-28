-- `0020_trash_seen` -> `0021_asset_dhashes`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0021_asset_dhashes.sql. The 64-bit difference hash of each photo's thumbnail, for the
-- similar-photos cleanup (docs/design/photo-backup.md, "Guided cleanup"). Device-local, never synced: any device
-- computes it again from its thumbnails. A row with a NULL `dhash` means the thumbnail could not be read.
CREATE TABLE asset_dhashes (
	asset_id VARCHAR(64) NOT NULL, 
	dhash BIGINT, 
	computed_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
