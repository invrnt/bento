/** Shared fixtures: throwaway SSH keys and minimal git repositories in temporary directories. */

import { afterEach, beforeEach } from "bun:test";
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { host } from "../src/runner.ts";
import * as versioning from "../src/versioning.ts";

export const RELEASE_DIR = resolve(import.meta.dir, "..");
export const REPO = resolve(RELEASE_DIR, "..", "..");

// The repository files a version fixture copies (every version site, VERSION, CHANGELOG, Android and engine sources).
export const FIXTURE_FILES = [
  ...new Set([
    ...versioning.SITES.map((site) => site.path),
    "VERSION",
    "CHANGELOG.md",
    versioning.ANDROID_GRADLE,
    versioning.ENGINE_VERSION_SOURCE,
  ]),
].sort();

// The repository's current product version: fixtures copy the real manifests, so tests that build or bump them
// must use it instead of a literal that goes stale with every release.
export const REPO_VERSION = versioning.readVersion(REPO);

export const HAVE_SSH_KEYGEN = Bun.which("ssh-keygen") !== null;

export const FIXTURE_CHANGELOG = `# Changelog

## [Unreleased]

### Added

- **Desktop:** something worth releasing.

[unreleased]: https://github.com/invrnt/bento/commits/main
`;

const GIT_ENV = {
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_AUTHOR_NAME: "Test",
  GIT_AUTHOR_EMAIL: "test@example.invalid",
  GIT_COMMITTER_NAME: "Test",
  GIT_COMMITTER_EMAIL: "test@example.invalid",
};

/** A per-test temporary directory, environment snapshot and `host` snapshot, restored afterwards. */
export class TempDir {
  tmp = "";
  private savedEnv: Record<string, string | undefined> = {};
  private savedHost = { ...host };

  constructor() {
    beforeEach(() => {
      this.tmp = mkdtempSync(join(tmpdir(), "bento-release-test-"));
      this.savedEnv = { ...process.env };
      this.savedHost = { ...host };
      // Isolate git from the developer's own configuration (signing keys, hooks, templates).
      Object.assign(process.env, GIT_ENV);
    });
    afterEach(() => {
      for (const key of Object.keys(process.env)) if (!(key in this.savedEnv)) delete process.env[key];
      Object.assign(process.env, this.savedEnv);
      Object.assign(host, this.savedHost);
      rmSync(this.tmp, { recursive: true, force: true });
    });
  }

  path(...parts: string[]): string {
    return join(this.tmp, ...parts);
  }

  /** A throwaway, passphrase-less Ed25519 key that exists only inside this test's temp dir. */
  sshKey(name = "release"): string {
    const key = this.path("keys", name);
    mkdirSync(dirname(key), { recursive: true });
    run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "throwaway-test-key", "-f", key]);
    return key;
  }

  versionFixture(): string {
    const root = this.path("repo");
    for (const relative of FIXTURE_FILES) {
      const target = join(root, relative);
      mkdirSync(dirname(target), { recursive: true });
      copyFileSync(join(REPO, relative), target);
    }
    // The real CHANGELOG changes with every release; the fixture is always "about to release".
    writeFileSync(join(root, "CHANGELOG.md"), FIXTURE_CHANGELOG);
    return root;
  }

  gitFixture(): string {
    const root = this.versionFixture();
    git(root, "init", "-q", "-b", "main");
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "fixture");
    return root;
  }
}

export function run(
  command: string[],
  options: { cwd?: string; env?: Record<string, string | undefined> } = {},
): string {
  const result = spawnSync(command[0] as string, command.slice(1), {
    cwd: options.cwd,
    env: (options.env ?? process.env) as NodeJS.ProcessEnv,
    encoding: "utf8",
  });
  if (result.status !== 0) throw new Error(`${command.join(" ")} failed: ${result.stderr}`);
  return result.stdout;
}

export function git(root: string, ...args: string[]): string {
  return run(["git", "-C", root, ...args]).trim();
}

export function write(directory: string, names: string[]): void {
  mkdirSync(directory, { recursive: true });
  for (const name of names) writeFileSync(join(directory, name), `content of ${name}`);
}

export function writeFile(path: string, content: string | Uint8Array): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
}

export function makeExecutable(path: string, content: string): void {
  writeFile(path, content);
  chmodSync(path, 0o755);
}

/** Expects `fn` to throw an instance of `type`; returns the error message. */
export function throwsType(fn: () => unknown, type: new (...args: never[]) => Error): string {
  try {
    fn();
  } catch (error) {
    if (error instanceof type) return error.message;
    throw new Error(`expected ${type.name}, got ${(error as Error)?.name}: ${(error as Error)?.message}`);
  }
  throw new Error(`expected ${type.name} to be thrown`);
}

/** A stand-in for `gh release view/create` that records every call in $FAKE_GH_STATE. */
export const FAKE_GH = `
const fs = require("node:fs");
const path = require("node:path");
const statePath = process.env.FAKE_GH_STATE;
const state = fs.existsSync(statePath) ? JSON.parse(fs.readFileSync(statePath, "utf8")) : { calls: [], releases: {} };
const args = process.argv.slice(2);
state.calls.push(args);
let code = 0;
const isFile = (p) => { try { return fs.statSync(p).isFile(); } catch { return false; } };
if (args[0] === "release" && args[1] === "view") {
  const tag = args[2];
  if (!(tag in state.releases)) code = 1;
  else if (args.includes("--json")) console.log(JSON.stringify({ assets: state.releases[tag] }));
} else if (args[0] === "release" && args[1] === "create") {
  const tag = args[2];
  const files = args.slice(3).filter((a) => isFile(a) && !a.endsWith(".md"));
  state.releases[tag] = files.map((f) => ({ name: path.basename(f).replaceAll(" ", "."), size: fs.statSync(f).size }));
  if (process.env.FAKE_GH_DROP_ONE) state.releases[tag].pop();
}
fs.writeFileSync(statePath, JSON.stringify(state));
process.exit(code);
`;

/** Puts a fake `gh` (the given script, run by this Bun) first on PATH; TempDir restores the environment. */
export function installFakeGh(t: TempDir, script = FAKE_GH): { state: string; calls: () => string[][] } {
  const bin = t.path("bin");
  makeExecutable(join(bin, "gh"), `#!${process.execPath}\n${script}`);
  const state = t.path("gh-state.json");
  process.env.PATH = `${bin}:${process.env.PATH}`;
  process.env.FAKE_GH_STATE = state;
  const calls = (): string[][] => {
    try {
      return JSON.parse(readFileSync(state, "utf8")).calls;
    } catch {
      return [];
    }
  };
  return { state, calls };
}
