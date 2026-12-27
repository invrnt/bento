// DELETE /api/telemetry/v1/installs/{hash}: "Delete my sent data" in Bento. Removes every batch of that pseudonym.
import { answer, keyedInstall, validHash } from "../../../../../server/telemetry.js";

export async function onRequestDelete({ params, env }) {
  if (!validHash(params.hash)) return answer(400);
  if (!env.TELEMETRY_DB || !env.TELEMETRY_KEY) return answer(503);
  const install = await keyedInstall(env.TELEMETRY_KEY, params.hash);
  try {
    await env.TELEMETRY_DB.prepare("DELETE FROM batches WHERE install = ?1").bind(install).run();
  } catch {
    return answer(503);
  }
  return answer(204);
}
