// PUT /api/share/v1/links/{id}/parts/{n}: the sender uploads one part of an album or video, with its deletion token.
// GET /api/share/v1/links/{id}/parts/{n}: the page at /s/ downloads it once every part is there
// (docs/api/public-links-contract.md § Multi-part links).
import {
  answer,
  bearerToken,
  configured,
  error,
  isLinkId,
  liveLink,
  looksLikeEnvelope,
  MAX_PARTS,
  partKey,
  readBody,
  serveObject,
  sha256Hex,
} from "../../../../../../../server/share.js";

const PART = /^(0|[1-9][0-9]{0,2})$/u;
const partNumber = (value) => (typeof value === "string" && PART.test(value) ? Number(value) : null);

export async function onRequestPut({ params, request, env }) {
  if (!(request.headers.get("Content-Type") ?? "").startsWith("application/octet-stream")) {
    return error(415, "unsupported_media_type");
  }
  if (!configured(env)) return error(503, "unavailable");
  const token = bearerToken(request);
  if (!token) return error(401, "unauthorized");
  const part = partNumber(params.part);
  if (!isLinkId(params.id) || part === null || part >= MAX_PARTS) return error(404, "not_found");
  try {
    const row = await env.SHARE_DB.prepare(
      "SELECT links.delete_hash, links.expires_at, link_parts.size FROM links " +
        "JOIN link_parts ON link_parts.link_id = links.id AND link_parts.part = ?2 WHERE links.id = ?1",
    )
      .bind(params.id, part)
      .first();
    if (!row) return error(404, "not_found");
    if (row.delete_hash !== (await sha256Hex(token))) return error(403, "forbidden");
    if (row.expires_at <= new Date().toISOString()) return error(410, "expired");
    const body = await readBody(request, row.size);
    // Each part must be exactly the size reserved when the link was opened.
    if (body === null || body.byteLength !== row.size) return error(400, "size_mismatch");
    if (!looksLikeEnvelope(body)) return error(400, "invalid_envelope");
    await env.SHARE_BUCKET.put(partKey(params.id, part), body, {
      httpMetadata: { contentType: "application/octet-stream" },
      customMetadata: { expires_at: row.expires_at },
    });
    await env.SHARE_DB.prepare("UPDATE link_parts SET done = 1 WHERE link_id = ?1 AND part = ?2")
      .bind(params.id, part)
      .run();
    return answer(204);
  } catch {
    return error(503, "unavailable");
  }
}

export async function onRequestGet({ params, env }) {
  if (!configured(env)) return error(503, "unavailable");
  const part = partNumber(params.part);
  try {
    const { row, response } = await liveLink(env, params.id);
    if (response) return response;
    if (part === null || part >= row.parts) return error(404, "not_found");
    const object = await env.SHARE_BUCKET.get(partKey(row.id, part));
    if (!object) return error(404, "not_found");
    return serveObject(object, row);
  } catch {
    return error(503, "unavailable");
  }
}
