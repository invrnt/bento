/**
 * Shared by the host sides of the Android emulator journeys (feature/*\/e2e/*_host.ts): the remote fake cloud and
 * headless "desktop" devices on the Rust engine, each in its own process group listed in `<root>/pgids`.
 */

import { mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { engineBinary, httpUp, type Spawned, spawnGroup, waitUntil } from "../../../scripts/lib/engine";

export interface HostArgs {
  root: string;
  ports: Record<string, number>;
}

/** `--root <dir>` (required) and `--<name>-port N` for each name in `defaults`. */
export function parseHostArgs(argv: string[], defaults: Record<string, number>): HostArgs {
  let root: string | undefined;
  const ports = { ...defaults };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i] as string;
    const [name, inline] = flag.split("=", 2) as [string, string | undefined];
    const value = inline ?? argv[++i];
    if (value === undefined) throw new Error(`${name} needs a value`);
    if (name === "--root") root = value;
    else {
      const key = /^--(.+)-port$/.exec(name)?.[1];
      if (!key || !(key in ports) || !/^\d+$/.test(value)) throw new Error(`unknown or invalid argument ${flag}`);
      ports[key] = Number(value);
    }
  }
  if (!root) throw new Error("--root is required");
  return { root, ports };
}

export class Host {
  readonly processes: Spawned[] = [];
  private stopping = false;
  readonly pgids: string;
  readonly sidecar = engineBinary("bento-sidecar");
  /** The environment without BENTO_* variables, so the developer's own settings never leak in. */
  readonly base: Record<string, string> = Object.fromEntries(
    Object.entries(process.env).filter(([key, value]) => !key.startsWith("BENTO_") && value !== undefined),
  ) as Record<string, string>;

  constructor(readonly root: string) {
    mkdirSync(root, { recursive: true });
    this.pgids = join(root, "pgids");
    writeFileSync(this.pgids, "");
  }

  start(args: string[], env: Record<string, string>, log: string): Spawned {
    const spawned = spawnGroup([this.sidecar, ...args], { env, log: join(this.root, log), pgids: this.pgids });
    this.processes.push(spawned);
    return spawned;
  }

  async migrate(env: Record<string, string>, log: string): Promise<void> {
    const spawned = spawnGroup([this.sidecar, "migrate"], { env, log: join(this.root, log), pgids: this.pgids });
    const code = await spawned.exited;
    if (code !== 0) throw new Error(`bento-sidecar migrate exited with ${code}; see ${log}`);
  }

  fakeCloud(port: number): Spawned {
    return this.start(
      ["fake-telegram-serve", "--dir", join(this.root, "cloud"), "--port", String(port)],
      this.base,
      "fake.log",
    );
  }

  /** Environment of one headless desktop device of the shared fake account. */
  deviceEnv(name: string, fakePort: number, extra: Record<string, string>): Record<string, string> {
    const data = join(this.root, name);
    mkdirSync(data, { recursive: true });
    return {
      ...this.base,
      BENTO_RUNTIME_MODE: "headless",
      ENVIRONMENT: "development",
      DATA_DIR: data,
      STORAGE_BACKEND: "fake",
      BENTO_FAKE_TELEGRAM_URL: `http://127.0.0.1:${fakePort}`,
      BENTO_FAKE_TELEGRAM_MANUAL_LOGIN: "1",
      EMBEDDINGS_PROVIDER: "disabled",
      ...extra,
    };
  }

  async waitFor(url: string, timeoutMs: number): Promise<void> {
    await waitUntil(() => httpUp(url), { timeoutMs, intervalMs: 500, what: url });
  }

  async stopAll(): Promise<void> {
    await Promise.all(this.processes.map((process) => process.stop(10_000)));
  }

  /** Print the ready line, then run until a process exits (an error; signals are handled by `run`). */
  async serve(readyLine: string): Promise<never> {
    console.log(readyLine);
    await Promise.race(this.processes.map((p) => p.exited));
    if (this.stopping) return new Promise<never>(() => {});
    throw new Error("a sidecar exited; see the host logs");
  }

  /** Run `body`; on any failure stop everything and exit 1. */
  async run(body: () => Promise<never>): Promise<never> {
    for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"] as const) {
      process.once(signal, () => {
        this.stopping = true;
        void this.stopAll().then(() => process.exit(0));
      });
    }
    try {
      return await body();
    } catch (error) {
      console.error(error instanceof Error ? error.message : error);
      await this.stopAll();
      process.exit(1);
    }
  }
}

const canBind = (port: number): Promise<boolean> =>
  new Promise((done) => {
    const server = createServer();
    server.once("error", () => done(false));
    server.listen(port, "127.0.0.1", () => server.close(() => done(true)));
  });

/**
 * A random free 127.0.0.1 port in 20000-31999. The runners boot the emulator before they use it, and below the
 * ephemeral range (32768 and up on Linux) no outgoing connection or `listen(0)` takes it meanwhile.
 */
export async function hostPort(isFree: (port: number) => Promise<boolean> = canBind): Promise<number> {
  for (let attempt = 0; attempt < 100; attempt++) {
    const port = 20_000 + Math.floor(Math.random() * 12_000);
    if (await isFree(port)) return port;
  }
  throw new Error("no free port in 20000-31999");
}

/** For the shell runners: `free-port` prints a free 127.0.0.1 port, `sidecar` the bento-sidecar to run. */
if (import.meta.main) {
  if (process.argv[2] === "free-port") console.log(await hostPort());
  else if (process.argv[2] === "sidecar") console.log(engineBinary("bento-sidecar"));
  else {
    console.error("usage: e2e_host.ts free-port | sidecar");
    process.exit(2);
  }
}
