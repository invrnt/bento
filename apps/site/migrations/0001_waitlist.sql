-- Bento Cloud waitlist (functions/api/waitlist.js). Apply with:
--   npx --yes wrangler@4.151.3 d1 migrations apply bento-waitlist --remote
CREATE TABLE IF NOT EXISTS waitlist (
  email TEXT PRIMARY KEY,
  plan TEXT NOT NULL,
  lang TEXT NOT NULL,
  created_at TEXT NOT NULL
);
