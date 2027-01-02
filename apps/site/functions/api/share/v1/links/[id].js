// GET /api/share/v1/links/{id}: the encrypted photo, or the manifest (part 0) of an album or video, for the page at
// /s/ to decrypt. DELETE /api/share/v1/links/{id}: the sender removes the link, with every part, by its deletion token.
import {
  answer,
  bearerToken,
  configured,
  deleteKeys,
  error,
  isLinkId,
  linkKeys,
  liveLink,
  objectKey,
  partKey,
  serveObject,
  sha256Hex,
} from "../../../../../server/share.js";

export async function onRequestGet({ params, env }) {
  if (!configured(env)) return error(503, "unavailable");
  try {
    const { row, response } = await liveLink(env, params.id);
    if (response) return response;
    const object = await env.SHARE_BUCKET.get(row.parts > 0 ? partKey(row.id, 0) : objectKey(row.id));
    if (!object) return error(404, "not_found");
    return serveObject(object, row, row.parts > 0 ? { "Bento-Parts": String(row.parts) } : {});
  } catch {
    return error(503, "unavailable");
  }
}

export async function onRequestDelete({ params, request, env }) {
  if (!configured(env)) return error(503, "unavailable");
  const token = bearerToken(request);
  if (!token) return error(401, "unauthorized");
  if (!isLinkId(params.id)) return answer(204);
  try {
    const row = await env.SHARE_DB.prepare("SELECT delete_hash, parts FROM links WHERE id = ?1")
      .bind(params.id)
      .first();
    // Already gone (expired and cleaned, or deleted before): the sender's wish is met.
    if (!row) return answer(204);
    if (row.delete_hash !== (await sha256Hex(token))) return error(403, "forbidden");
    await deleteKeys(env, linkKeys(params.id, row.parts ?? 0));
    await env.SHARE_DB.batch([
      env.SHARE_DB.prepare("DELETE FROM links WHERE id = ?1").bind(params.id),
      env.SHARE_DB.prepare("DELETE FROM reports WHERE link_id = ?1").bind(params.id),
      env.SHARE_DB.prepare("DELETE FROM link_parts WHERE link_id = ?1").bind(params.id),
    ]);
    return answer(204);
  } catch {
    return error(503, "unavailable");
  }
}
