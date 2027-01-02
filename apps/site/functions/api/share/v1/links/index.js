// POST /api/share/v1/links: store one encrypted photo, or open a multi-part link (album or video) whose parts the
// sender then uploads with PUT .../parts/<n>; either way answer with the link id and deletion token
// (docs/api/public-links-contract.md, server/share.js).
import {
  answer,
  BYTES_PER_DAY,
  clientSubject,
  configured,
  DAY_MILLISECONDS,
  error,
  keyedSubject,
  LINKS_PER_DAY,
  looksLikeEnvelope,
  MAX_LINK_BYTES,
  newDeleteToken,
  newLinkId,
  objectKey,
  parsePartPlan,
  parseTtlDays,
  pruneExpired,
  readBody,
  STORAGE_CAP,
  sha256Hex,
} from "../../../../../server/share.js";

const MAX_PLAN = 8 * 1024;

export async function onRequestPost({ request, env }) {
  const type = request.headers.get("Content-Type") ?? "";
  const multipart = type.startsWith("application/json");
  if (!multipart && !type.startsWith("application/octet-stream")) return error(415, "unsupported_media_type");
  const ttlDays = parseTtlDays(new URL(request.url).searchParams.get("ttl_days"));
  if (ttlDays === null) return error(400, "invalid_ttl");
  if (!configured(env)) return error(503, "unavailable");

  let body = null;
  let sizes = null;
  if (multipart) {
    const text = await readBody(request, MAX_PLAN);
    if (text === null) return error(413, "too_large");
    try {
      sizes = parsePartPlan(JSON.parse(new TextDecoder().decode(text)));
    } catch {
      sizes = null;
    }
    if (sizes === null) return error(400, "invalid_parts");
    if (sizes.reduce((sum, size) => sum + size, 0) > MAX_LINK_BYTES) return error(413, "too_large");
  } else {
    body = await readBody(request);
    if (body === null) return error(413, "too_large");
    if (!looksLikeEnvelope(body)) return error(400, "invalid_envelope");
  }
  const size = sizes ? sizes.reduce((sum, part) => sum + part, 0) : body.byteLength;

  const now = new Date();
  const day = now.toISOString().slice(0, 10);
  try {
    // Uploads do the cleaning: expired links go before the storage cap is checked.
    await pruneExpired(env, now);
    const subject = await keyedSubject(env, "quota", day, clientSubject(request));
    const used = await env.SHARE_DB.prepare("SELECT links, bytes FROM quota WHERE subject = ?1 AND day = ?2")
      .bind(subject, day)
      .first();
    if (used && (used.links >= LINKS_PER_DAY || used.bytes + size > BYTES_PER_DAY)) {
      return error(429, "daily_limit", { "Retry-After": String(secondsToTomorrow(now)) });
    }
    const stored = await env.SHARE_DB.prepare("SELECT COALESCE(SUM(size), 0) AS bytes FROM links").first();
    // A first upload bigger than the whole daily budget is refused too.
    if (!used && size > BYTES_PER_DAY)
      return error(429, "daily_limit", { "Retry-After": String(secondsToTomorrow(now)) });
    if ((stored?.bytes ?? 0) + size > STORAGE_CAP) return error(507, "storage_full");

    const id = newLinkId();
    const token = newDeleteToken();
    const expiresAt = new Date(now.getTime() + ttlDays * DAY_MILLISECONDS).toISOString();
    if (body) {
      await env.SHARE_BUCKET.put(objectKey(id), body, {
        httpMetadata: { contentType: "application/octet-stream" },
        customMetadata: { expires_at: expiresAt },
      });
    }
    // The parts' sizes are reserved now, so the daily budget and the storage cap hold before any byte arrives.
    await env.SHARE_DB.batch([
      env.SHARE_DB.prepare(
        "INSERT INTO links (id, delete_hash, size, created_at, expires_at, parts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
      ).bind(id, await sha256Hex(token), size, now.toISOString(), expiresAt, sizes ? sizes.length : 0),
      ...(sizes ?? []).map((partSize, part) =>
        env.SHARE_DB.prepare("INSERT INTO link_parts (link_id, part, size) VALUES (?1, ?2, ?3)").bind(
          id,
          part,
          partSize,
        ),
      ),
      env.SHARE_DB.prepare(
        "INSERT INTO quota (subject, day, links, bytes) VALUES (?1, ?2, 1, ?3) " +
          "ON CONFLICT (subject, day) DO UPDATE SET links = links + 1, bytes = bytes + excluded.bytes",
      ).bind(subject, day, size),
    ]);
    const created = { id, delete_token: token, expires_at: expiresAt, size };
    if (sizes) created.parts = sizes.length;
    return answer(201, created);
  } catch {
    return error(503, "unavailable");
  }
}

function secondsToTomorrow(now) {
  const tomorrow = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + 1);
  return Math.max(60, Math.ceil((tomorrow - now.getTime()) / 1000));
}
