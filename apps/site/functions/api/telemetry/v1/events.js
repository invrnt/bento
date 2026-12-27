// POST /api/telemetry/v1/events: one batch of usage statistics from a Bento engine (see server/telemetry.js).
import {
  answer,
  keyedInstall,
  MAX_BATCHES_PER_DAY,
  parseBatch,
  pruneOld,
  readLimited,
} from "../../../../server/telemetry.js";

export async function onRequestPost({ request, env, waitUntil }) {
  if (!(request.headers.get("Content-Type") ?? "").startsWith("application/json")) return answer(415);
  const text = await readLimited(request);
  if (text === null) return answer(413);
  let batch;
  try {
    batch = parseBatch(JSON.parse(text));
  } catch {
    batch = null;
  }
  if (batch === null) return answer(400);
  // Not set up yet: the engine retries later and drops the batch after a few tries.
  if (!env.TELEMETRY_DB || !env.TELEMETRY_KEY) return answer(503);

  const install = await keyedInstall(env.TELEMETRY_KEY, batch.install);
  try {
    // One statement: the insert happens only while the pseudonym has fewer than MAX_BATCHES_PER_DAY rows that day.
    await env.TELEMETRY_DB.prepare(
      "INSERT INTO batches (install, day, received_at, app_version, channel, platform, runtime, os_major, arch, events) " +
        "SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 " +
        "WHERE (SELECT COUNT(*) FROM batches WHERE install = ?1 AND day = ?2) < ?11",
    )
      .bind(
        install,
        batch.day,
        new Date().toISOString(),
        batch.app_version,
        batch.channel,
        batch.platform,
        batch.runtime,
        batch.os_major,
        batch.arch,
        JSON.stringify(batch.events),
        MAX_BATCHES_PER_DAY,
      )
      .run();
  } catch {
    return answer(503);
  }
  if (Math.random() < 0.01 && typeof waitUntil === "function") waitUntil(pruneOld(env.TELEMETRY_DB).catch(() => {}));
  return answer(202);
}
