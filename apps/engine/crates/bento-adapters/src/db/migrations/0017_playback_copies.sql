-- `0016_folder_pin_position` -> `0017_playback_copies`: the first revision written after the Python app; the same
-- table text is in schema.sql and tests/fixtures/alembic/0017_playback_copies.sql. Per-device state of video
-- playback copies (docs/architecture/video-playback-copies.md), never synced.
CREATE TABLE playback_copies (
	asset_id VARCHAR(64) NOT NULL, 
	state VARCHAR(16) NOT NULL, 
	reason VARCHAR(64), 
	attempts INTEGER DEFAULT 0 NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
