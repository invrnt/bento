-- Albums and videos (docs/api/public-links-contract.md § Multi-part links). A link made of parts keeps how many it
-- has in links.parts (0 for a single-envelope photo) and one row per part here; `done` turns 1 when the part is stored
-- in R2 under links/<id>/<part>. The link is served only once every part is done. Apply with:
--   npx --yes wrangler@4.151.3 d1 migrations apply bento-share --remote
ALTER TABLE links ADD COLUMN parts INTEGER NOT NULL DEFAULT 0;
CREATE TABLE IF NOT EXISTS link_parts (
  link_id TEXT NOT NULL,
  part INTEGER NOT NULL,
  size INTEGER NOT NULL,
  done INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (link_id, part)
);
