// Bento usage statistics: the receiving end of the engine's telemetry (apps/engine/crates/bento-domain/src/telemetry.rs).
// Shared by the Pages Functions under functions/api/telemetry/v1/. It accepts only the closed shape the engine sends,
// documented field by field in docs/user/en/telemetry.md, and stores it in the TELEMETRY_DB D1 database:
// - the pseudonym is keyed again with a server secret (HMAC-SHA-256), so the table never holds what devices send;
// - no IP address, user agent or any other request header is stored;
// - rows older than 25 months are deleted.

export const SCHEMA_VERSION = 1;
/** Largest body accepted, in bytes. A real batch is well under 2 KB. */
export const MAX_BODY = 8192;
/** Batches kept per pseudonym and day; more are answered 202 and dropped (a retry loop must not fill the table). */
export const MAX_BATCHES_PER_DAY = 4;
export const RETENTION_MONTHS = 25;

const HASH = /^[0-9a-f]{64}$/u;
const DAY = /^\d{4}-\d{2}-\d{2}$/u;
const VERSION = /^\d{1,3}\.\d{1,3}\.\d{1,3}(-[0-9A-Za-z.]{1,20})?$/u;
const OS_MAJOR = /^(\d{1,3}|unknown)$/u;

export const FEATURES = [
  "files_uploaded",
  "files_downloaded",
  "files_opened",
  "folders_created",
  "search_queries",
  "albums_created",
  "favorites_changed",
  "photo_edits",
  "items_trashed",
  "items_restored",
  "telegram_shares",
  "inbox_imports",
  "takeout_imports",
  "folder_imports",
  "backup_sources_added",
  "device_pairings",
  "spaces_created",
  "space_invites_created",
  "space_joins",
  "space_items_moved",
];
const CHANNELS = ["stable", "beta"];
const PLATFORMS = ["windows", "macos", "linux", "android", "ios", "other"];
const RUNTIMES = ["desktop", "headless", "android", "ios"];
const ARCHES = ["x64", "arm64", "other"];
const ITEMS = ["0", "1-99", "100-999", "1k-10k", "10k-100k", "100k+"];
const SIZES = ["<1GB", "1-10GB", "10-100GB", "100GB-1TB", "1TB+"];
const DEVICES = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10+"];
const AGES = ["0d", "1-6d", "7-29d", "30-89d", "90d+"];
const LIMITS = ["members", "open_invites"];
const STEPS = ["library_connected", "first_upload", "second_device", "first_space_created", "first_space_joined"];
const RESULTS = ["ok"];
const MAX_COUNT = 999;
const MAX_SPACES = 50;
const MAX_MEMBERS = 10_000;

const isBool = (value) => typeof value === "boolean";
const isCount = (value, max = MAX_COUNT) => Number.isInteger(value) && value >= 0 && value <= max;
const oneOf = (list) => (value) => typeof value === "string" && list.includes(value);
const hasOnly = (object, keys) => Object.keys(object).every((key) => keys.includes(key));

/** Field checks of each event, by name. Every field is required and nothing else is allowed. */
const EVENTS = {
  "app.active": { background_only: isBool },
  "usage.daily": {
    counts: (value) =>
      value !== null &&
      typeof value === "object" &&
      !Array.isArray(value) &&
      Object.entries(value).every(([key, count]) => FEATURES.includes(key) && isCount(count) && count > 0),
  },
  "space.limit_reached": { limit: oneOf(LIMITS), count: (value) => isCount(value, MAX_MEMBERS) },
  "settings.weekly": { auto_backup: isBool, ocr: isBool, smart_search: isBool, devices: oneOf(DEVICES) },
  "library.weekly": { items: oneOf(ITEMS), size: oneOf(SIZES), media_items: oneOf(ITEMS), media_size: oneOf(SIZES) },
  "spaces.weekly": {
    owned: (value) => isCount(value, MAX_SPACES),
    joined: (value) => isCount(value, MAX_SPACES),
    member_counts: (value) =>
      Array.isArray(value) && value.length <= MAX_SPACES && value.every((count) => isCount(count, MAX_MEMBERS)),
    open_invites_max: (value) => isCount(value, MAX_MEMBERS),
  },
  "onboarding.step": { step: oneOf(STEPS), install_age: oneOf(AGES) },
  "update.result": {
    from_version: (value) => typeof value === "string" && VERSION.test(value),
    to_version: (value) => typeof value === "string" && VERSION.test(value),
    result: oneOf(RESULTS),
  },
};
const BATCH_FIELDS = [
  "schema",
  "install",
  "day",
  "app_version",
  "channel",
  "platform",
  "runtime",
  "os_major",
  "arch",
  "events",
];

function validEvent(event) {
  if (event === null || typeof event !== "object" || Array.isArray(event)) return false;
  const checks = EVENTS[event.name];
  if (!checks) return false;
  const fields = Object.keys(checks);
  if (!hasOnly(event, ["name", ...fields])) return false;
  return fields.every((field) => checks[field](event[field]));
}

/** Days in UTC; a device's local day can be one ahead, and a pending batch is retried for up to a week. */
function dayInRange(day, now) {
  if (!DAY.test(day)) return false;
  const time = Date.parse(`${day}T00:00:00Z`);
  if (Number.isNaN(time) || new Date(time).toISOString().slice(0, 10) !== day) return false;
  const today = Date.parse(`${now.toISOString().slice(0, 10)}T00:00:00Z`);
  const DAY_MS = 86_400_000;
  return time >= today - 8 * DAY_MS && time <= today + DAY_MS;
}

/** Returns the batch when it has exactly the shape the engine sends, otherwise null. */
export function parseBatch(value, now = new Date()) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  if (!hasOnly(value, BATCH_FIELDS) || value.schema !== SCHEMA_VERSION) return null;
  if (typeof value.install !== "string" || !HASH.test(value.install)) return null;
  if (typeof value.day !== "string" || !dayInRange(value.day, now)) return null;
  if (typeof value.app_version !== "string" || !VERSION.test(value.app_version)) return null;
  if (!oneOf(CHANNELS)(value.channel) || !oneOf(PLATFORMS)(value.platform)) return null;
  if (!oneOf(RUNTIMES)(value.runtime) || !oneOf(ARCHES)(value.arch)) return null;
  if (typeof value.os_major !== "string" || !OS_MAJOR.test(value.os_major)) return null;
  if (!Array.isArray(value.events) || value.events.length === 0 || value.events.length > 20) return null;
  if (!value.events.every(validEvent)) return null;
  return value;
}

export function validHash(value) {
  return typeof value === "string" && HASH.test(value);
}

/** HMAC-SHA-256 of the device's pseudonym hash with the server secret, as hex. */
export async function keyedInstall(secret, hash) {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const mac = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(hash));
  return [...new Uint8Array(mac)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** Reads the body as text, refusing anything over MAX_BODY bytes. Returns null when too large or unreadable. */
export async function readLimited(request) {
  const declared = Number(request.headers.get("Content-Length") ?? "0");
  if (declared > MAX_BODY) return null;
  try {
    const text = await request.text();
    return new TextEncoder().encode(text).length > MAX_BODY ? null : text;
  } catch {
    return null;
  }
}

export function answer(status) {
  return new Response(null, { status, headers: { "Cache-Control": "no-store" } });
}

/** Deletes rows past the retention period. Cheap with the index on received_at; run now and then, not on every batch. */
export function pruneOld(db, now = new Date()) {
  const cutoff = new Date(now);
  cutoff.setUTCMonth(cutoff.getUTCMonth() - RETENTION_MONTHS);
  return db.prepare("DELETE FROM batches WHERE received_at < ?1").bind(cutoff.toISOString()).run();
}
