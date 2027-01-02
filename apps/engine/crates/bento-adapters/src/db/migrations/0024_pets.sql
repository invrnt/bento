-- `0023_space_social` -> `0024_pets`: the same table text is in schema.sql and tests/fixtures/alembic/0024_pets.sql.
-- Cats and dogs found in photos (docs/design/pets.md): `asset_pets` holds the synced `asset_index.pets` field, as
-- `asset_faces` does for faces. Everything else is shared with people: a pet is a face whose `idx` is 1000 or more in
-- `face_labels` and `face_groups`, and `face_groups.kind` says who it is (person, cat, dog).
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
ALTER TABLE face_groups ADD COLUMN kind VARCHAR(8) DEFAULT 'person' NOT NULL;
