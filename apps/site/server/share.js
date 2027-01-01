// Public photo links: the server side of "Create public link" in Bento (docs/api/public-links-contract.md).
// Shared by the Pages Functions under functions/api/share/v1/. The sender's device encrypts the photo with a fresh
// AES-256-GCM key and uploads only the ciphertext; the key travels in the link's fragment (after "#"), which browsers
// never send to a server, and the page at /s/ decrypts it in the recipient's browser. This side therefore never sees
// a photo, a file name or a key. It stores, in the SHARE_DB D1 database:
// - per link: id, the SHA-256 of the deletion token, size, creation and expiry dates, and whether reports hid it;
// - per sender and day: a keyed hash of the IP address with counters (deleted after two days);
// - reports: the link, a keyed hash of the reporter's IP address, the reason and the date.
// The ciphertext lives in the SHARE_BUCKET R2 bucket under links/<id> until the link expires or is deleted.

/** Envelope version the engine writes: 1 byte version, 12 byte nonce, AES-256-GCM ciphertext and 16 byte tag. */
export const ENVELOPE_VERSION = 1;
/** Smallest possible envelope: version, nonce, tag and the 4-byte header length of an empty payload. */
export const MIN_BODY = 1 + 12 + 16 + 4;
/** Largest upload, in bytes (20 MiB). A standard-size photo is well under 1 MiB. */
export const MAX_BODY = 20 * 1024 * 1024;
/** How long a link may live, in days. */
export const TTL_DAYS = [1, 7];
export const DEFAULT_TTL_DAYS = 7;
/** Daily budget per sender (IP address, IPv6 /64). */
export const LINKS_PER_DAY = 50;
export const BYTES_PER_DAY = 250 * 1024 * 1024;
/** Total ciphertext kept at once. Stays inside R2's free 10 GB, so the service can never cost more than nothing. */
export const STORAGE_CAP = 9 * 1024 * 1024 * 1024;
/** Distinct reporters that hide a link until a maintainer reviews it. */
export const REPORTS_TO_HIDE = 3;
export const REASONS = ["illegal", "abuse", "privacy", "spam"];
/** Expired links removed per upload (uploads do the cleaning, so no cron is needed). */
export const PRUNE_BATCH = 50;

const ID = /^[0-9A-Za-z]{16}$/u;
const ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const DAY_MS = 24 * 60 * 60 * 1000;

export const objectKey = (id) => `links/${id}`;
export const isLinkId = (value) => typeof value === "string" && ID.test(value);

export function answer(status, body = null, headers = {}) {
  const init = { status, headers: { "Cache-Control": "no-store", ...headers } };
  if (body === null) return new Response(null, init);
  init.headers["Content-Type"] = "application/json";
  return new Response(JSON.stringify(body), init);
}

export const error = (status, code, headers = {}) => answer(status, { code }, headers);

/** 16 characters of base62: about 95 random bits. */
export function newLinkId(random = crypto) {
  const out = [];
  const bytes = new Uint8Array(32);
  while (out.length < 16) {
    random.getRandomValues(bytes);
    for (const byte of bytes) {
      // 248 = 62 * 4: rejecting the rest keeps every character equally likely.
      if (byte < 248 && out.length < 16) out.push(ALPHABET[byte % 62]);
    }
  }
  return out.join("");
}

export function base64url(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/u, "");
}

/** The deletion token the sender keeps: 32 random bytes, base64url. */
export function newDeleteToken(random = crypto) {
  return base64url(random.getRandomValues(new Uint8Array(32)));
}

export async function sha256Hex(text) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The IP address that budgets count: IPv4 as is, IPv6 by its /64 (one subscriber usually holds a whole /64). */
export function clientSubject(request) {
  const ip = (request.headers.get("CF-Connecting-IP") ?? "").trim().toLowerCase();
  if (ip === "") return "unknown";
  if (!ip.includes(":")) return ip;
  const mapped = ip.match(/^::ffff:(\d+\.\d+\.\d+\.\d+)$/u);
  if (mapped) return mapped[1];
  let groups = ip.split(":");
  if (ip.includes("::")) {
    const [head, tail] = ip.split("::");
    const front = head.split(":").filter(Boolean);
    const back = tail.split(":").filter(Boolean);
    groups = [...front, ...Array(Math.max(0, 8 - front.length - back.length)).fill("0"), ...back];
  }
  return `${groups
    .slice(0, 4)
    .map((group) => group.replace(/^0+(?=.)/u, ""))
    .join(":")}::/64`;
}

/** HMAC-SHA-256 of purpose, day and address: the raw address is never stored and the hash changes every day. */
export async function keyedSubject(env, purpose, day, subject) {
  // TELEMETRY_KEY is already a site secret; the purpose prefix keeps these hashes apart from the telemetry ones.
  const secret = env.SHARE_KEY ?? env.TELEMETRY_KEY ?? "bento-share";
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const mac = await crypto.subtle.sign(
    "HMAC",
    key,
    new TextEncoder().encode(`bento-share/${purpose}|${day}|${subject}`),
  );
  return [...new Uint8Array(mac)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function parseTtlDays(value) {
  if (value === null || value === "") return DEFAULT_TTL_DAYS;
  const days = Number(value);
  return TTL_DAYS.includes(days) ? days : null;
}

/** Reads at most MAX_BODY bytes; null when the body is larger. */
export async function readBody(request, max = MAX_BODY) {
  const declared = Number(request.headers.get("Content-Length") ?? "0");
  if (declared > max) return null;
  if (!request.body) return new Uint8Array(0);
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      await reader.cancel().catch(() => {});
      return null;
    }
    chunks.push(value);
  }
  const body = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    body.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return body;
}

export function looksLikeEnvelope(body) {
  return body.byteLength >= MIN_BODY && body[0] === ENVELOPE_VERSION;
}

/** Deletes up to PRUNE_BATCH expired links (row and ciphertext) and quota rows older than two days. */
export async function pruneExpired(env, now = new Date()) {
  const { results = [] } = await env.SHARE_DB.prepare("SELECT id FROM links WHERE expires_at <= ?1 LIMIT ?2")
    .bind(now.toISOString(), PRUNE_BATCH)
    .all();
  const ids = results.map((row) => row.id);
  if (ids.length > 0) {
    await env.SHARE_BUCKET.delete(ids.map(objectKey));
    const placeholders = ids.map((_, index) => `?${index + 1}`).join(", ");
    await env.SHARE_DB.prepare(`DELETE FROM links WHERE id IN (${placeholders})`)
      .bind(...ids)
      .run();
    await env.SHARE_DB.prepare(`DELETE FROM reports WHERE link_id IN (${placeholders})`)
      .bind(...ids)
      .run();
  }
  const oldDay = new Date(now.getTime() - 2 * DAY_MS).toISOString().slice(0, 10);
  await env.SHARE_DB.prepare("DELETE FROM quota WHERE day < ?1").bind(oldDay).run();
  return ids.length;
}

/** The link's row, or the error answer a visitor gets. */
export async function liveLink(env, id, now = new Date()) {
  if (!isLinkId(id)) return { response: error(404, "not_found") };
  const row = await env.SHARE_DB.prepare("SELECT id, size, expires_at, hidden FROM links WHERE id = ?1")
    .bind(id)
    .first();
  if (!row) return { response: error(404, "not_found") };
  if (row.hidden) return { response: error(410, "removed") };
  if (row.expires_at <= now.toISOString()) return { response: error(410, "expired") };
  return { row };
}

export function configured(env) {
  return Boolean(env.SHARE_DB && env.SHARE_BUCKET);
}

export const DAY_MILLISECONDS = DAY_MS;
