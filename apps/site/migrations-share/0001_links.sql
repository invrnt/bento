-- Public photo links (functions/api/share/, server/share.js). Own database, bento-share, with its own migrations
-- folder (migrations_dir in wrangler.jsonc). Apply with:
--   npx --yes wrangler@4.151.3 d1 migrations apply bento-share --remote
-- The photo itself is in the R2 bucket bento-share under links/<id>, encrypted on the sender's device; the key never
-- reaches the server. No IP address, user agent or file name is stored.
CREATE TABLE IF NOT EXISTS links (
  id TEXT PRIMARY KEY,
  -- SHA-256 (hex) of the deletion token that only the sender's device holds.
  delete_hash TEXT NOT NULL,
  size INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  -- 1 once enough people reported it; the photo is no longer served and waits for review.
  hidden INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS links_expires_at ON links (expires_at);

-- Daily upload budget per sender. `subject` is HMAC-SHA-256 of the day and the sender's IP address (IPv6: its /64);
-- rows are deleted two days later.
CREATE TABLE IF NOT EXISTS quota (
  subject TEXT NOT NULL,
  day TEXT NOT NULL,
  links INTEGER NOT NULL,
  bytes INTEGER NOT NULL,
  PRIMARY KEY (subject, day)
);

-- Reports from the public page. `subject` is HMAC-SHA-256 of the link id and the reporter's IP address, so one
-- person counts once per link.
CREATE TABLE IF NOT EXISTS reports (
  link_id TEXT NOT NULL,
  subject TEXT NOT NULL,
  reason TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (link_id, subject)
);
