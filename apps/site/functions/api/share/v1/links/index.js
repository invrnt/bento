// POST /api/share/v1/links: store one encrypted photo and answer with its link id and deletion token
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
  newDeleteToken,
  newLinkId,
  objectKey,
  parseTtlDays,
  pruneExpired,
  readBody,
  STORAGE_CAP,
  sha256Hex,
} from "../../../../../server/share.js";

export async function onRequestPost({ request, env }) {
  if (!(request.headers.get("Content-Type") ?? "").startsWith("application/octet-stream")) {
    return error(415, "unsupported_media_type");
  }
  const ttlDays = parseTtlDays(new URL(request.url).searchParams.get("ttl_days"));
  if (ttlDays === null) return error(400, "invalid_ttl");
  if (!configured(env)) return error(503, "unavailable");
  const body = await readBody(request);
  if (body === null) return error(413, "too_large");
  if (!looksLikeEnvelope(body)) return error(400, "invalid_envelope");

  const now = new Date();
  const day = now.toISOString().slice(0, 10);
  try {
    // Uploads do the cleaning: expired links go before the storage cap is checked.
    await pruneExpired(env, now);
    const subject = await keyedSubject(env, "quota", day, clientSubject(request));
    const used = await env.SHARE_DB.prepare("SELECT links, bytes FROM quota WHERE subject = ?1 AND day = ?2")
      .bind(subject, day)
      .first();
    if (used && (used.links >= LINKS_PER_DAY || used.bytes + body.byteLength > BYTES_PER_DAY)) {
      return error(429, "daily_limit", { "Retry-After": String(secondsToTomorrow(now)) });
    }
    const stored = await env.SHARE_DB.prepare("SELECT COALESCE(SUM(size), 0) AS bytes FROM links").first();
    if ((stored?.bytes ?? 0) + body.byteLength > STORAGE_CAP) return error(507, "storage_full");

    const id = newLinkId();
    const token = newDeleteToken();
    const expiresAt = new Date(now.getTime() + ttlDays * DAY_MILLISECONDS).toISOString();
    await env.SHARE_BUCKET.put(objectKey(id), body, {
      httpMetadata: { contentType: "application/octet-stream" },
      customMetadata: { expires_at: expiresAt },
    });
    await env.SHARE_DB.batch([
      env.SHARE_DB.prepare(
        "INSERT INTO links (id, delete_hash, size, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)",
      ).bind(id, await sha256Hex(token), body.byteLength, now.toISOString(), expiresAt),
      env.SHARE_DB.prepare(
        "INSERT INTO quota (subject, day, links, bytes) VALUES (?1, ?2, 1, ?3) " +
          "ON CONFLICT (subject, day) DO UPDATE SET links = links + 1, bytes = bytes + excluded.bytes",
      ).bind(subject, day, body.byteLength),
    ]);
    return answer(201, { id, delete_token: token, expires_at: expiresAt, size: body.byteLength });
  } catch {
    return error(503, "unavailable");
  }
}

function secondsToTomorrow(now) {
  const tomorrow = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + 1);
  return Math.max(60, Math.ceil((tomorrow - now.getTime()) / 1000));
}
