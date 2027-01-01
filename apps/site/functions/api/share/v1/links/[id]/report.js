// POST /api/share/v1/links/{id}/report: someone who opened the link reports it from the page at /s/.
// After REPORTS_TO_HIDE distinct reporters the photo stops being served until a maintainer reviews it
// (docs/dev/site.md § Public links).
import {
  answer,
  clientSubject,
  configured,
  error,
  keyedSubject,
  liveLink,
  REASONS,
  REPORTS_TO_HIDE,
} from "../../../../../../server/share.js";

const MAX_BODY = 256;

export async function onRequestPost({ params, request, env }) {
  const origin = request.headers.get("Origin");
  if (origin === null || origin !== new URL(request.url).origin) return error(403, "forbidden");
  if (!(request.headers.get("Content-Type") ?? "").startsWith("application/json")) {
    return error(415, "unsupported_media_type");
  }
  const text = await request.text();
  let reason = null;
  try {
    if (text.length <= MAX_BODY) reason = JSON.parse(text)?.reason ?? null;
  } catch {
    reason = null;
  }
  if (!REASONS.includes(reason)) return error(400, "invalid_reason");
  if (!configured(env)) return error(503, "unavailable");
  try {
    const { row, response } = await liveLink(env, params.id);
    // A link already hidden or expired needs no more reports; answer as if it counted.
    if (response) return response.status === 410 ? answer(202) : response;
    const now = new Date();
    // Keyed without the day, so the same person counts once per link however many days they report.
    const subject = await keyedSubject(env, "report", row.id, clientSubject(request));
    await env.SHARE_DB.prepare(
      "INSERT OR IGNORE INTO reports (link_id, subject, reason, created_at) VALUES (?1, ?2, ?3, ?4)",
    )
      .bind(row.id, subject, reason, now.toISOString())
      .run();
    await env.SHARE_DB.prepare(
      "UPDATE links SET hidden = 1 WHERE id = ?1 AND (SELECT COUNT(*) FROM reports WHERE link_id = ?1) >= ?2",
    )
      .bind(row.id, REPORTS_TO_HIDE)
      .run();
    return answer(202);
  } catch {
    return error(503, "unavailable");
  }
}
