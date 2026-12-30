-- `0021_asset_dhashes` -> `0022_space_social`: the same table text is in schema.sql and
-- tests/fixtures/alembic/0022_space_social.sql. Likes and comments of shared spaces
-- (docs/design/space-reactions-comments.md). `space_likes` and `space_comments` hold what the `.bsoc` documents of
-- each space say; `message_id` is the Sync message that brought the row (NULL while it is only in this device's
-- outbox), and comments are ordered by it. `space_social_outbox` holds this device's ops until they are posted.
CREATE TABLE space_likes (
	space_id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	user_id BIGINT NOT NULL, 
	liked BOOLEAN NOT NULL, 
	hlc VARCHAR(64) NOT NULL, 
	message_id BIGINT, 
	PRIMARY KEY (space_id, asset_id, user_id)
);
CREATE TABLE space_comments (
	space_id VARCHAR(64) NOT NULL, 
	id VARCHAR(64) NOT NULL, 
	asset_id VARCHAR(64) NOT NULL, 
	author_user_id BIGINT NOT NULL, 
	text TEXT, 
	created_hlc VARCHAR(64) NOT NULL, 
	text_hlc VARCHAR(64) NOT NULL, 
	edited BOOLEAN DEFAULT 0 NOT NULL, 
	message_id BIGINT, 
	deleted_by_user_id BIGINT, 
	PRIMARY KEY (space_id, id)
);
CREATE INDEX ix_space_comments_asset ON space_comments (space_id, asset_id);
CREATE TABLE space_social_outbox (
	seq INTEGER NOT NULL, 
	space_id VARCHAR(64) NOT NULL, 
	op TEXT NOT NULL, 
	created_at DATETIME NOT NULL, 
	PRIMARY KEY (seq)
);
CREATE INDEX ix_space_social_outbox_space_id ON space_social_outbox (space_id);
