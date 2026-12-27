-- Bento usage statistics (functions/api/telemetry/, server/telemetry.js). This lives in its own database,
-- bento-telemetry, with its own migrations folder (migrations_dir in wrangler.jsonc). Apply with:
--   npx --yes wrangler@4.151.3 d1 migrations apply bento-telemetry --remote
-- `install` is HMAC-SHA-256(TELEMETRY_KEY, the hash the device sends); no IP address or header is stored.
CREATE TABLE IF NOT EXISTS batches (
  install TEXT NOT NULL,
  day TEXT NOT NULL,
  received_at TEXT NOT NULL,
  app_version TEXT NOT NULL,
  channel TEXT NOT NULL,
  platform TEXT NOT NULL,
  runtime TEXT NOT NULL,
  os_major TEXT NOT NULL,
  arch TEXT NOT NULL,
  events TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS batches_install_day ON batches (install, day);
CREATE INDEX IF NOT EXISTS batches_received_at ON batches (received_at);
