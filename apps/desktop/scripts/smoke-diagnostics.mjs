import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

/** Lines of each log file the packaged smoke prints when a run fails. */
export const DIAGNOSTIC_TAIL_LINES = 120;
/** Written by `SidecarSupervisor` (src/main/sidecars.ts) once the API sidecar announced its port. */
export const API_PORT_REPORTED = "desktop api reported its port";

/**
 * Log files a packaged run writes: everything under a `logs` directory of the smoke profile (Electron keeps
 * `desktop.jsonl`, with the sidecars' stdout and stderr, in `<userData>/logs` on Windows and Linux) and, on macOS,
 * `~/Library/Logs/<productName>`, which `app.setAppLogsPath()` uses whatever the user data directory is.
 */
export async function findLogFiles(profile, { platform = process.platform, home, productName = "Bento" } = {}) {
  const files = [];
  try {
    for (const entry of await readdir(profile, { withFileTypes: true, recursive: true })) {
      const directory = entry.parentPath ?? entry.path;
      if (entry.isFile() && directory.split(/[\\/]/u).includes("logs")) files.push(join(directory, entry.name));
    }
  } catch {}
  if (platform === "darwin" && home) {
    const macLogs = join(home, "Library", "Logs", productName);
    try {
      for (const entry of await readdir(macLogs, { withFileTypes: true })) {
        if (entry.isFile()) files.push(join(macLogs, entry.name));
      }
    } catch {}
  }
  return files.sort();
}

/**
 * Defence in depth for text printed to a public CI log. The desktop log is redacted when written (tokens, keys,
 * secret settings); this also masks bearer values, secret query parameters and long opaque values such as
 * per-launch tokens or base64url keys, in case anything slipped through.
 */
export function redactDiagnostic(text) {
  return text
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/giu, "Bearer [REDACTED]")
    .replace(/([?&](?:token|password|secret|api[_-]?hash)=)[^&\s"]+/giu, "$1[REDACTED]")
    .replace(/[A-Za-z0-9_-]{40,}={0,2}/gu, "[REDACTED]");
}

export function tailLines(text, count = DIAGNOSTIC_TAIL_LINES) {
  const lines = text.split(/\r?\n/u);
  if (lines.at(-1) === "") lines.pop();
  return lines.slice(-count);
}

/** Milliseconds the last API start took to report its port, as `desktop.jsonl` records it, or `null`. */
export function apiStartupMs(text) {
  let elapsed = null;
  for (const line of text.split(/\r?\n/u)) {
    try {
      const entry = JSON.parse(line);
      if (entry?.message === API_PORT_REPORTED && Number.isFinite(entry.context?.elapsedMs))
        elapsed = entry.context.elapsedMs;
    } catch {}
  }
  return elapsed;
}

/** The last lines of every log file of a failed run, redacted, as one block for the CI log. */
export async function formatLogDiagnostics(files, count = DIAGNOSTIC_TAIL_LINES) {
  if (!files.length) return "No desktop log files were found in the smoke profile.";
  const sections = [];
  for (const file of files) {
    let text;
    try {
      text = await readFile(file, "utf8");
    } catch (error) {
      sections.push(`--- ${file}: unreadable (${error.code ?? "error"})`);
      continue;
    }
    const lines = tailLines(text, count);
    sections.push(`--- ${file} (last ${lines.length} lines)`, ...lines.map(redactDiagnostic));
  }
  return sections.join("\n");
}
