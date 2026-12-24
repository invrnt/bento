-- `0019_space_transfers` -> `0020_trash_seen`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0020_trash_seen.sql. When this device first saw something of a shared space in the trash
-- (docs/architecture/shared-spaces.md, "Trash"). Device-local, never synced. What is there already counts from now.
-- Also an index to find the blobs that name a message before it is deleted.
CREATE TABLE trash_seen (
	entity VARCHAR(16) NOT NULL, 
	entity_id VARCHAR(64) NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	deleted_at DATETIME, 
	seen_at DATETIME NOT NULL, 
	by_user_id BIGINT, 
	PRIMARY KEY (entity, entity_id)
);
CREATE INDEX ix_trash_seen_space_id ON trash_seen (space_id);
CREATE INDEX ix_blob_parts_message_id ON blob_parts (message_id);
INSERT INTO trash_seen (entity, entity_id, space_id, deleted_at, seen_at, by_user_id)
	SELECT 'folder', id, space_id, deleted_at, strftime('%Y-%m-%d %H:%M:%f000', 'now'), deleted_by_user_id
	FROM folders WHERE deleted_at IS NOT NULL AND space_id != 'personal';
INSERT INTO trash_seen (entity, entity_id, space_id, deleted_at, seen_at, by_user_id)
	SELECT 'asset', id, space_id, deleted_at, strftime('%Y-%m-%d %H:%M:%f000', 'now'), deleted_by_user_id
	FROM assets WHERE deleted_at IS NOT NULL AND space_id != 'personal';
