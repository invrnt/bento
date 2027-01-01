// GET /api/share/v1/links/{id}: the encrypted photo, for the page at /s/ to decrypt.
// DELETE /api/share/v1/links/{id}: the sender removes the link with its deletion token.
import { answer, configured, error, isLinkId, liveLink, objectKey, sha256Hex } from "../../../../../server/share.js";

export async function onRequestGet({ params, env }) {
  if (!configured(env)) return error(503, "unavailable");
  try {
    const { row, response } = await liveLink(env, params.id);
    if (response) return response;
    const object = await env.SHARE_BUCKET.get(objectKey(row.id));
    if (!object) return error(404, "not_found");
    return new Response(object.body, {
      status: 200,
      headers: {
        "Content-Type": "application/octet-stream",
        "Content-Length": String(object.size),
        "Cache-Control": "no-store",
        "X-Content-Type-Options": "nosniff",
        "Cross-Origin-Resource-Policy": "same-origin",
        "Bento-Expires-At": row.expires_at,
      },
    });
  } catch {
    return error(503, "unavailable");
  }
}

export async function onRequestDelete({ params, request, env }) {
  if (!configured(env)) return error(503, "unavailable");
  const token = (request.headers.get("Authorization") ?? "").match(/^Bearer ([A-Za-z0-9_-]{43})$/u)?.[1];
  if (!token) return error(401, "unauthorized");
  if (!isLinkId(params.id)) return answer(204);
  try {
    const row = await env.SHARE_DB.prepare("SELECT delete_hash FROM links WHERE id = ?1").bind(params.id).first();
    // Already gone (expired and cleaned, or deleted before): the sender's wish is met.
    if (!row) return answer(204);
    if (row.delete_hash !== (await sha256Hex(token))) return error(403, "forbidden");
    await env.SHARE_BUCKET.delete(objectKey(params.id));
    await env.SHARE_DB.batch([
      env.SHARE_DB.prepare("DELETE FROM links WHERE id = ?1").bind(params.id),
      env.SHARE_DB.prepare("DELETE FROM reports WHERE link_id = ?1").bind(params.id),
    ]);
    return answer(204);
  } catch {
    return error(503, "unavailable");
  }
}
