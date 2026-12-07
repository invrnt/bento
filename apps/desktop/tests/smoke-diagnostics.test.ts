import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  API_PORT_REPORTED,
  apiStartupMs,
  findLogFiles,
  formatLogDiagnostics,
  redactDiagnostic,
  tailLines,
} from "../scripts/smoke-diagnostics.mjs";

const temporary: string[] = [];

async function temporaryDirectory(prefix: string): Promise<string> {
  const directory = await mkdtemp(path.join(os.tmpdir(), prefix));
  temporary.push(directory);
  return directory;
}

/** A smoke profile with a desktop log next to files that are not logs (data journal, Chromium state). */
async function profileWithLog(content: string): Promise<string> {
  const profile = await temporaryDirectory("bento-smoke-profile-");
  await mkdir(path.join(profile, "logs"), { recursive: true });
  await mkdir(path.join(profile, "bento-data", "journal"), { recursive: true });
  await writeFile(path.join(profile, "logs", "desktop.jsonl"), content);
  await writeFile(path.join(profile, "bento-data", "journal", "manifest-events.jsonl"), "{}\n");
  await writeFile(path.join(profile, "Preferences"), "{}");
  return profile;
}

afterEach(async () => {
  for (const directory of temporary.splice(0)) await rm(directory, { recursive: true, force: true });
});

describe("packaged smoke diagnostics", () => {
  it("finds only log files: the profile's logs directory and, on macOS, ~/Library/Logs/Bento", async () => {
    const profile = await profileWithLog("{}\n");
    const home = await temporaryDirectory("bento-smoke-home-");
    await mkdir(path.join(home, "Library", "Logs", "Bento"), { recursive: true });
    await writeFile(path.join(home, "Library", "Logs", "Bento", "desktop.jsonl"), "{}\n");
    const profileLog = path.join(profile, "logs", "desktop.jsonl");
    const macLog = path.join(home, "Library", "Logs", "Bento", "desktop.jsonl");

    expect(await findLogFiles(profile, { platform: "win32", home })).toEqual([profileLog]);
    expect(await findLogFiles(profile, { platform: "darwin", home })).toEqual([profileLog, macLog].sort());
    expect(await findLogFiles(path.join(profile, "missing"), { platform: "linux" })).toEqual([]);
  });

  it("prints the redacted tail of each log file", async () => {
    const token = "unguessable-per-launch-token-1234567890-abcdefgh";
    const lines = Array.from({ length: 200 }, (_, index) => `line ${index}`);
    lines.push(`Authorization: Bearer ${token}`, `GET /api/x?token=${token}`, `leaked ${token} in a traceback`);
    const profile = await profileWithLog(`${lines.join("\n")}\n`);

    const output = await formatLogDiagnostics(await findLogFiles(profile, { platform: "linux" }), 5);
    expect(output).toContain("desktop.jsonl (last 5 lines)");
    expect(output).toContain("line 199");
    expect(output).not.toContain("line 197");
    expect(output).not.toContain(token);
    expect(output).toContain("Bearer [REDACTED]");
    expect(output).toContain("?token=[REDACTED]");
    expect(output).toContain("leaked [REDACTED] in a traceback");
    expect(await formatLogDiagnostics([])).toMatch(/No desktop log files/u);
  });

  it("redacts long opaque values and keeps ordinary diagnostics", () => {
    expect(redactDiagnostic("key AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= end")).toBe("key [REDACTED] end");
    const ready = '{"message":"sidecar output","context":{"output":"BENTO_API_READY {\\"port\\":5}"}}';
    expect(redactDiagnostic(ready)).toBe(ready);
    expect(tailLines("a\nb\r\nc\n", 2)).toEqual(["b", "c"]);
  });

  it("reads the last API startup time from desktop.jsonl", () => {
    const entry = (message: string, context: unknown): string =>
      JSON.stringify({ timestamp: "2026-12-07T00:00:00.000Z", level: "info", message, context });
    const log = [
      entry(API_PORT_REPORTED, { elapsedMs: 9_000 }),
      "not json",
      entry("sidecar output", { command: "api", output: "x" }),
      entry(API_PORT_REPORTED, { elapsedMs: 1_250 }),
    ].join("\n");
    expect(apiStartupMs(log)).toBe(1_250);
    expect(apiStartupMs(entry("sidecar started", { command: "api" }))).toBeNull();
  });
});
