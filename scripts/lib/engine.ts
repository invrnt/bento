/**
 * Shared helpers for the repo tooling that drives the Rust engine (setup, seed, doctor, smoke, Android host harnesses).
 *
 * Binaries come from `BENTO_ENGINE_BIN_DIR`, else the newest of `apps/engine/target/{release,debug}`, else `$PATH`.
 */

import { type ChildProcess, spawn } from "node:child_process";
import { closeSync, existsSync, mkdirSync, openSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { delimiter, dirname, join, resolve } from "node:path";

export const REPO_ROOT = resolve(import.meta.dir, "../..");
export const ENGINE_TARGET = join(REPO_ROOT, "apps/engine/target");

export type EngineBinary = "bento" | "bento-sidecar";

function onPath(name: string, path = process.env.PATH ?? ""): string | null {
  for (const dir of path.split(delimiter)) {
    if (!dir) continue;
    const candidate = join(dir, name);
    if (existsSync(candidate) && statSync(candidate).isFile()) return candidate;
  }
  return null;
}

/** Absolute path of an engine binary, or throws with a hint to build it. */
export function engineBinary(name: EngineBinary, env: Record<string, string | undefined> = process.env): string {
  const exe = process.platform === "win32" ? `${name}.exe` : name;
  const override = env.BENTO_ENGINE_BIN_DIR;
  if (override) {
    const candidate = join(override, exe);
    if (existsSync(candidate)) return candidate;
    throw new Error(`${exe} not found in BENTO_ENGINE_BIN_DIR=${override}`);
  }
  const built = ["release", "debug"]
    .map((profile) => join(ENGINE_TARGET, profile, exe))
    .filter((candidate) => existsSync(candidate))
    .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  if (built[0]) return built[0];
  const found = onPath(exe, env.PATH);
  if (found) return found;
  throw new Error(`${exe} not found: build it with \`cargo build -p bento-cli --release\` in apps/engine`);
}

/** A free TCP port on 127.0.0.1 (the OS picks it; another process could still take it before use). */
export function freePort(host = "127.0.0.1"): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, host, () => {
      const address = server.address();
      server.close(() => {
        if (address && typeof address === "object") resolvePort(address.port);
        else reject(new Error("no port assigned"));
      });
    });
  });
}

export const sleep = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/** Poll `check` until it returns a truthy value or `timeoutMs` passes. */
export async function waitUntil<T>(
  check: () => T | Promise<T>,
  { timeoutMs = 30_000, intervalMs = 100, what = "condition" } = {},
): Promise<NonNullable<T>> {
  const deadline = Date.now() + timeoutMs;
  let lastError: unknown;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value as NonNullable<T>;
    } catch (error) {
      lastError = error;
    }
    await sleep(intervalMs);
  }
  const reason = lastError instanceof Error ? `: ${lastError.message}` : "";
  throw new Error(`timed out after ${timeoutMs / 1000}s waiting for ${what}${reason}`);
}

/** True when `url` answers with any HTTP status below 500. */
export async function httpUp(url: string, timeoutMs = 2_000): Promise<boolean> {
  try {
    const response = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
    return response.status < 500;
  } catch {
    return false;
  }
}

export interface Spawned {
  child: ChildProcess;
  pid: number;
  /** SIGTERM the whole process group, then SIGKILL after `graceMs`. */
  stop(graceMs?: number): Promise<void>;
  exited: Promise<number | null>;
}

/**
 * Start `command` in its own process group with stdout/stderr appended to `log` (or inherited without one).
 * Group ids are appended to `pgids` when given, so an outer runner can still stop them if this process dies.
 */
export function spawnGroup(
  command: string[],
  options: { env?: Record<string, string | undefined>; cwd?: string; log?: string; pgids?: string } = {},
): Spawned {
  let fd: number | undefined;
  if (options.log) {
    mkdirSync(dirname(options.log), { recursive: true });
    fd = openSync(options.log, "a");
  }
  const [file, ...args] = command;
  if (!file) throw new Error("empty command");
  const child = spawn(file, args, {
    cwd: options.cwd,
    env: options.env as NodeJS.ProcessEnv | undefined,
    detached: process.platform !== "win32",
    stdio: fd === undefined ? ["ignore", "inherit", "inherit"] : ["ignore", fd, fd],
  });
  if (fd !== undefined) closeSync(fd);
  const pid = child.pid;
  if (pid === undefined) throw new Error(`could not start ${file}`);
  if (options.pgids) writeFileSync(options.pgids, `${pid}\n`, { flag: "a" });
  const exited = new Promise<number | null>((done) => child.once("exit", (code) => done(code)));
  let finished = false;
  exited.then(() => {
    finished = true;
  });
  const signalGroup = (signal: NodeJS.Signals) => {
    try {
      if (process.platform === "win32") child.kill(signal);
      else process.kill(-pid, signal);
    } catch {
      // already gone
    }
  };
  return {
    child,
    pid,
    exited,
    async stop(graceMs = 5_000) {
      if (finished) return;
      signalGroup("SIGTERM");
      const timer = sleep(graceMs).then(() => "timeout" as const);
      if ((await Promise.race([exited, timer])) === "timeout") signalGroup("SIGKILL");
      await Promise.race([exited, sleep(1_000)]);
    },
  };
}

/** Spawn `command` and resolve with the JSON after `marker` on its first matching stdout line. */
export function spawnUntilReady<T = Record<string, unknown>>(
  command: string[],
  marker: string,
  options: { env?: Record<string, string | undefined>; cwd?: string; log?: string; timeoutMs?: number } = {},
): Promise<{ child: ChildProcess; ready: T; stop(): void }> {
  const [file, ...args] = command;
  if (!file) throw new Error("empty command");
  const child = spawn(file, args, {
    cwd: options.cwd,
    env: options.env as NodeJS.ProcessEnv | undefined,
    stdio: ["ignore", "pipe", options.log ? openSync(options.log, "a") : "inherit"],
  });
  return new Promise((done, reject) => {
    let buffer = "";
    const timer = setTimeout(() => {
      child.kill("SIGTERM");
      reject(new Error(`${file} did not print ${marker} within ${(options.timeoutMs ?? 30_000) / 1000}s`));
    }, options.timeoutMs ?? 30_000);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`${file} exited with ${code} before printing ${marker}`));
    });
    child.stdout?.on("data", (chunk: Buffer) => {
      buffer += chunk.toString("utf8");
      for (let index = buffer.indexOf("\n"); index >= 0; index = buffer.indexOf("\n")) {
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (line.startsWith(marker)) {
          clearTimeout(timer);
          child.removeAllListeners("exit");
          done({ child, ready: JSON.parse(line.slice(marker.length).trim() || "{}") as T, stop: () => child.kill() });
        }
      }
    });
  });
}

/** Run a short command to completion; returns its exit code and captured output. */
export function run(
  command: string[],
  options: { env?: Record<string, string | undefined>; cwd?: string } = {},
): { code: number; stdout: string; stderr: string } {
  const result = Bun.spawnSync(command, {
    cwd: options.cwd,
    env: options.env as Record<string, string> | undefined,
    stdout: "pipe",
    stderr: "pipe",
  });
  return { code: result.exitCode ?? 1, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}
