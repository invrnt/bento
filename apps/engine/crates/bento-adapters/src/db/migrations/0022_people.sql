-- `0021_asset_dhashes` -> `0022_people`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0022_people.sql. People found in photos (docs/design/people.md). `people` rows are the
-- synced `person` entity (personal space only, like `devices`); `asset_faces` and `face_labels` hold the synced `asset_index.faces`
-- and `asset_index.face_labels` fields; `face_groups` is this device's grouping, never synced. `people_meta.revision`
-- counts changes to the synced data (triggers), so grouping runs again only when something changed;
-- `people_meta.enabled` is this device's switch (on by default).
CREATE TABLE people (
	id VARCHAR(64) NOT NULL, 
	name VARCHAR(255), 
	hidden BOOLEAN DEFAULT 0 NOT NULL, 
	merged_into VARCHAR(64), 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	deleted_at DATETIME, 
	PRIMARY KEY (id)
);
CREATE TABLE asset_faces (
	asset_id VARCHAR(64) NOT NULL, 
	model VARCHAR(64) NOT NULL, 
	record TEXT NOT NULL, 
	face_count INTEGER NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (asset_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE TABLE face_labels (
	asset_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	person_id VARCHAR(64) NOT NULL, 
	verdict VARCHAR(8) NOT NULL, 
	PRIMARY KEY (asset_id, idx, person_id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_face_labels_person_id ON face_labels (person_id);
CREATE TABLE face_groups (
	asset_id VARCHAR(64) NOT NULL, 
	idx INTEGER NOT NULL, 
	group_id VARCHAR(64) NOT NULL, 
	quality FLOAT DEFAULT 0 NOT NULL, 
	box VARCHAR(64), 
	PRIMARY KEY (asset_id, idx), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE CASCADE
);
CREATE INDEX ix_face_groups_group_id ON face_groups (group_id);
CREATE TABLE people_meta (
	id INTEGER NOT NULL CHECK (id = 1), 
	revision INTEGER NOT NULL, 
	grouped_revision INTEGER NOT NULL, 
	enabled BOOLEAN DEFAULT 1 NOT NULL, 
	PRIMARY KEY (id)
);
INSERT INTO people_meta (id, revision, grouped_revision, enabled) VALUES (1, 0, 0, 1);
CREATE TRIGGER tr_people_insert AFTER INSERT ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_people_update AFTER UPDATE ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_people_delete AFTER DELETE ON people BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_insert AFTER INSERT ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_update AFTER UPDATE ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_asset_faces_delete AFTER DELETE ON asset_faces BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_insert AFTER INSERT ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_update AFTER UPDATE ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
CREATE TRIGGER tr_face_labels_delete AFTER DELETE ON face_labels BEGIN UPDATE people_meta SET revision = revision + 1; END;
