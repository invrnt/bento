/** Running build steps: one log file per step, short status lines on the terminal, toolchain lookup. */

import { spawnSync } from "node:child_process";
import { closeSync, openSync, writeSync } from "node:fs";
import { homedir } from "node:os";
import { basename, delimiter, dirname, join } from "node:path";
import { StepError } from "./errors.ts";
import { isFile, mkdirp, readText, splitLines, writeText } from "./util.ts";

export type Env = Record<string, string | undefined>;

// Environment variables whose values are secrets. They are passed to the children that need them but
// never written to logs, reports or the terminal.
export const SECRET_ENV = [
  "BENTO_TELEGRAM_API_HASH",
  "BENTO_UPDATE_SIGNING_KEY",
  "BENTO_ANDROID_KEYSTORE_PASSWORD",
  "BENTO_ANDROID_KEY_PASSWORD",
  "APPLE_APP_SPECIFIC_PASSWORD",
  "APPLE_CERTIFICATE_PASSWORD",
  "WINDOWS_CERTIFICATE_PASSWORD",
  "GH_TOKEN",
  "GITHUB_TOKEN",
] as const;

/**
 * The host the tool runs on. Tests replace members (like `mock.patch` did) to simulate another platform or a
 * missing tool; production code always goes through this object.
 */
export const host = {
  platform: process.platform as string,
  arch: process.arch as string,
  which(command: string, path?: string): string | null {
    return Bun.which(command, { PATH: path ?? process.env.PATH ?? "" });
  },
  findNodeDir(): string | null {
    return findNodeDir();
  },
};

/**
 * A copy of `source` (default: this process's environment) with `directory` first on the search path. Windows names the
 * variable `Path`, and a spread `process.env` keeps that spelling, so this folds every case variant into one `PATH`:
 * setting `PATH` beside `Path` left the child with only `directory`, and `bash` then resolved to System32's WSL stub.
 */
export function envWithPathFirst(directory: string | null, source: Env = process.env): Env {
  const env: Env = {};
  let path: string | undefined;
  for (const [key, value] of Object.entries(source)) {
    if (key.toUpperCase() === "PATH") path ??= value;
    else env[key] = value;
  }
  env.PATH = directory ? directory + delimiter + (path ?? "") : (path ?? "");
  return env;
}

/**
 * How to start `executable`. Windows refuses to spawn a `.cmd` or `.bat` file (npm, npx) directly (EINVAL since Node
 * 20.12.2), so those go through `cmd.exe /d /s /c` with each argument quoted.
 */
export function spawnTarget(executable: string, args: string[], env: Env = process.env): [string, string[], boolean] {
  if (host.platform !== "win32" || !/\.(cmd|bat)$/i.test(executable)) return [executable, args, false];
  const quote = (value: string) => (/^[\w.:\\/=+@-]+$/.test(value) ? value : `"${value.replace(/"/g, '""')}"`);
  const line = [executable, ...args].map(quote).join(" ");
  return [env.ComSpec ?? env.COMSPEC ?? "cmd.exe", ["/d", "/s", "/c", `"${line}"`], true];
}

export function say(message: string): void {
  process.stderr.write(`[bento-release] ${message}\n`);
}

export function redact(text: string, env: Env = process.env): string {
  const values = SECRET_ENV.map((name) => env[name] ?? "")
    .filter((value) => value.length >= 6)
    .sort((a, b) => b.length - a.length);
  for (const value of values) text = text.split(value).join("[redacted]");
  return text;
}

export interface RunOptions {
  cwd?: string;
  env?: Env;
  /** Seconds. */
  timeout?: number;
}

/** Anything that runs build steps (the real Runner, or a fake in tests). */
export interface StepRunner {
  readonly logDir: string;
  run(step: string, command: string[], options?: RunOptions): string;
}

export class Runner implements StepRunner {
  constructor(
    readonly root: string,
    readonly logDir: string,
    readonly env: Env,
  ) {
    mkdirp(logDir);
  }

  /** Runs `command`; output goes to logs/<step>.log (secret values redacted). Throws StepError on failure. */
  run(step: string, command: string[], options: RunOptions = {}): string {
    const timeout = options.timeout ?? 7200;
    const log = join(this.logDir, `${step}.log`);
    const merged: Env = { ...this.env, ...(options.env ?? {}) };
    const first = command[0] as string;
    const executable = host.which(first, merged.PATH) ?? first;
    say(`${step}: ${[basename(first), ...command.slice(1)].join(" ")}`);
    const started = performance.now();
    mkdirp(this.logDir); // a rebuild may have discarded logs/ after the constructor
    // Streamed so a long step can be followed with `tail -f`; secret values are redacted below. Opened for writing,
    // not appending: MSYS programs (Git for Windows' bash) cannot write to an append-only handle, so their output,
    // error messages included, vanished and the first `echo` under `set -e` ended the script.
    const fd = openSync(log, "w");
    writeSync(
      fd,
      `# ${step}\n# cwd: ${options.cwd ?? this.root}\n# cmd: ${command.join(" ")}\n# exe: ${executable}\n\n`,
    );
    let result: ReturnType<typeof spawnSync>;
    try {
      const [file, args, verbatim] = spawnTarget(executable, command.slice(1), merged);
      result = spawnSync(file, args, {
        windowsVerbatimArguments: verbatim,
        cwd: options.cwd ?? this.root,
        env: merged as NodeJS.ProcessEnv,
        stdio: ["inherit", fd, fd],
        timeout: timeout * 1000,
        killSignal: "SIGKILL",
      });
    } finally {
      closeSync(fd);
    }
    const error = result.error as (Error & { code?: string }) | undefined;
    if (error?.code === "ETIMEDOUT") throw new StepError(step, `timed out after ${timeout}s`, log);
    if (error?.code === "ENOENT") throw new StepError(step, `${first} not found`, log);
    if (error) throw new StepError(step, error.message, log);
    const text = readText(log);
    const redacted = redact(text, merged);
    if (redacted !== text) writeText(log, redacted);
    const elapsed = Math.round((performance.now() - started) / 1000);
    if (result.status !== 0) {
      const code = result.status ?? result.signal;
      const tail = splitLines(readText(log)).slice(-15).join("\n");
      say(`${step}: FAILED after ${elapsed}s (exit ${code}); log ${log}\n${tail}`);
      throw new StepError(step, `exit ${code}`, log);
    }
    say(`${step}: ok (${elapsed}s)`);
    return log;
  }
}

export function nodeVersion(node: string): number[] | null {
  const result = spawnSync(node, ["--version"], {
    encoding: "utf8",
    timeout: 30_000,
    stdio: ["ignore", "pipe", "ignore"],
  });
  if (result.error || typeof result.stdout !== "string") return null;
  const parts = result.stdout.trim().replace(/^v/, "").split(".");
  const numbers = parts.map((part) => Number(part));
  return numbers.every((n) => Number.isInteger(n)) && parts.every((p) => p !== "") ? numbers : null;
}

/** A Node.js 22-25 bin directory (desktop packaging refuses 26); BENTO_RELEASE_NODE_DIR wins. */
export function findNodeDir(): string | null {
  const candidates = [
    process.env.BENTO_RELEASE_NODE_DIR ?? "",
    join(homedir(), ".local/share/mise/installs/node/24/bin"),
  ];
  const which = host.which("node");
  if (which) candidates.push(dirname(which));
  for (const directory of candidates) {
    if (!directory) continue;
    for (const name of ["node", "node.exe"]) {
      const node = join(directory, name);
      const version = isFile(node) ? nodeVersion(node) : null;
      const major = version?.[0];
      if (major !== undefined && major >= 22 && major < 26) return directory;
    }
  }
  return null;
}

export function toolVersion(command: string[]): string {
  const result = spawnSync(command[0] as string, command.slice(1), {
    encoding: "utf8",
    timeout: 60_000,
    stdio: ["ignore", "pipe", "pipe"],
  });
  if (result.error) return "unavailable";
  const out = `${result.stdout ?? ""}${result.stderr ?? ""}`.trim();
  return splitLines(out)[0] ?? "unavailable";
}
