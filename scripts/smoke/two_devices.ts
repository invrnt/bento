/**
 * Boot two (or more) local Bento devices against the fake Telegram cloud for manual UI testing.
 *
 *     bun scripts/smoke/two_devices.ts                 # fresh devices a and b
 *     bun scripts/smoke/two_devices.ts --setup paired  # a has a vault, b is paired
 *     bun scripts/smoke/two_devices.ts --web           # also start one Vite per device
 *
 * Every device runs the Rust engine (`bento-sidecar migrate`, `api`, `worker`) with its own data directory under
 * `<root>/<name>/data` and its own API port; all of them share `<root>/fake-telegram` and, unless `--no-relay`, a
 * local pairing relay double (scripts/lib/relay-double.ts). State is kept between runs (use `--reset` to start over).
 * Ctrl+C stops everything.
 *
 * Helpers for a cloud that is already running (same `--root`):
 *
 *     two_devices.ts fault flood_wait 90   # every device gets FLOOD_WAIT for 90 s (Activity shows it after 60 s)
 *     two_devices.ts fault network 30      # Telegram unreachable for 30 s
 *     two_devices.ts fault clear
 *     two_devices.ts inbox ~/Pictures/foto.jpg   # "forward" a file to the Bento · Bandeja channel
 */

import { existsSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:net";
import { homedir } from "node:os";
import { basename, join, relative, resolve } from "node:path";
import { parseArgs } from "node:util";
import { type Device, DOCUMENT_BYTES, pairOverRelay, World, waitForPairing, waitForVaultReady } from "../lib/devices";
import { REPO_ROOT, type Spawned, sleep, spawnGroup, waitUntil } from "../lib/engine";
import { documentUpload, vaultChannels, withFakeCloud } from "../lib/fake-cloud";
import { type RelayDouble, startRelayDouble } from "../lib/relay-double";
import { SEED_FILES } from "../seed/main";

const NAMES = "abcde";
const PHOTO_BYTES = SEED_FILES[1]?.content as Uint8Array;
export const FAULTS = ["flood_wait", "network", "clear"];

export class UsageError extends Error {}

export const expandUser = (path: string) => (path.startsWith("~") ? join(homedir(), path.slice(1)) : path);

export function integer(name: string, value: string | undefined, fallback: number, max?: number): number {
  if (value === undefined) return fallback;
  if (!/^-?\d+$/.test(value)) throw new UsageError(`argument ${name}: invalid int value: '${value}'`);
  const parsed = Number(value);
  if (max !== undefined && (parsed < 1 || parsed > max)) {
    throw new UsageError(
      `argument ${name}: invalid choice: ${parsed} (choose from ${Array.from({ length: max }, (_, i) => i + 1).join(", ")})`,
    );
  }
  return parsed;
}

export function choice(name: string, value: string | undefined, choices: string[], fallback: string): string {
  if (value === undefined) return fallback;
  if (!choices.includes(value)) {
    throw new UsageError(
      `argument ${name}: invalid choice: '${value}' (choose from ${choices.map((c) => `'${c}'`).join(", ")})`,
    );
  }
  return value;
}

export interface UpOptions {
  root: string;
  reset: boolean;
  devices: number;
  apiPort: number;
  webPort: number;
  relayUrl: string | null;
  noRelay: boolean;
  manualLogin: boolean;
  setup: string;
  web: boolean;
}

export type Command =
  | { command: "up"; options: UpOptions }
  | { command: "fault"; root: string; kind: string; seconds: number }
  | { command: "inbox"; root: string; file: string };

export function parse(argv: string[]): Command {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      root: { type: "string" },
      reset: { type: "boolean", default: false },
      devices: { type: "string" },
      "api-port": { type: "string" },
      "web-port": { type: "string" },
      "relay-url": { type: "string" },
      "no-relay": { type: "boolean", default: false },
      "manual-login": { type: "boolean", default: false },
      setup: { type: "string" },
      web: { type: "boolean", default: false },
    },
  });
  const root = resolve(expandUser(values.root ?? join(REPO_ROOT, "data", "dev", "smoke")));
  const [command, ...rest] = positionals;
  if (command === "fault") {
    const kind = choice("kind", rest[0], FAULTS, "");
    if (!kind) throw new UsageError("the following arguments are required: kind");
    const seconds = rest[1] === undefined ? 60.0 : Number(rest[1]);
    if (Number.isNaN(seconds)) throw new UsageError(`argument seconds: invalid float value: '${rest[1]}'`);
    return { command: "fault", root, kind, seconds };
  }
  if (command === "inbox") {
    if (!rest[0]) throw new UsageError("the following arguments are required: file");
    return { command: "inbox", root, file: rest[0] };
  }
  if (command !== undefined)
    throw new UsageError(`argument command: invalid choice: '${command}' (choose from 'fault', 'inbox')`);
  return {
    command: "up",
    options: {
      root,
      reset: values.reset as boolean,
      devices: integer("--devices", values.devices, 2, NAMES.length),
      apiPort: integer("--api-port", values["api-port"], 8000),
      webPort: integer("--web-port", values["web-port"], 5173),
      relayUrl: values["relay-url"] ?? null,
      noRelay: values["no-relay"] as boolean,
      manualLogin: values["manual-login"] as boolean,
      setup: choice("--setup", values.setup, ["none", "vault", "paired"], "none"),
      web: values.web as boolean,
    },
  };
}

export function portFree(port: number): Promise<boolean> {
  return new Promise((done) => {
    const probe = createServer();
    probe.once("error", () => done(false));
    probe.listen(port, "127.0.0.1", () => probe.close(() => done(true)));
  });
}

export async function busyPorts(ports: [number, number][], web: boolean): Promise<number[]> {
  const busy: number[] = [];
  for (const pair of ports) for (const port of pair.slice(0, web ? 2 : 1)) if (!(await portFree(port))) busy.push(port);
  return busy;
}

export function shown(path: string): string {
  const rel = relative(REPO_ROOT, path);
  return rel.startsWith("..") || resolve(REPO_ROOT, rel) !== resolve(path) ? path : rel;
}

export function startWeb(device: Device): Spawned {
  if (!existsSync(join(REPO_ROOT, "apps", "web", "node_modules"))) {
    throw new UsageError("apps/web/node_modules is missing: run `npm --prefix apps/web ci` first");
  }
  return spawnGroup(
    ["npm", "--prefix", "apps/web", "run", "dev", "--", "--port", String(device.webPort), "--strictPort"],
    {
      cwd: REPO_ROOT,
      env: { ...process.env, VITE_API_BASE_URL: device.baseUrl },
      log: join(device.logsDir, "web.log"),
    },
  );
}

/** Resolves when SIGINT or SIGTERM arrives; a device process that exits rejects instead. */
export async function waitForever(world: World): Promise<void> {
  let interrupted = false;
  const stop = () => {
    interrupted = true;
  };
  process.once("SIGINT", stop);
  process.once("SIGTERM", stop);
  while (!interrupted) {
    await sleep(1_000);
    for (const device of world.devices.values()) device.assertRunning();
  }
}

export async function fault(root: string, kind: string, seconds: number): Promise<number> {
  await withFakeCloud(join(root, "fake-telegram"), async (cloud) => {
    if (kind === "clear") {
      await cloud.call("clear_fault");
      console.log("Fault cleared");
    } else {
      await cloud.call("inject_fault", [kind], { seconds });
      console.log(`Injected ${kind} for ${seconds.toFixed(0)} s`);
    }
  });
  return 0;
}

async function inbox(root: string, file: string): Promise<number> {
  const path = expandUser(file);
  if (!existsSync(path) || !statSync(path).isFile()) {
    console.log(`Not a file: ${path}`);
    return 1;
  }
  return withFakeCloud(join(root, "fake-telegram"), async (cloud) => {
    const inboxId = vaultChannels(await cloud.call("dialogs")).inbox;
    if (inboxId === undefined) {
      console.log("No vault in this fake cloud yet: create one first");
      return 1;
    }
    const message = await cloud.call("post_message", [inboxId], {
      document: documentUpload(new Uint8Array(readFileSync(path)), basename(path)),
    });
    console.log(`Posted ${basename(path)} to Bento · Bandeja (message ${message.id})`);
    return 0;
  });
}

/** Sign a in and create the vault (once); optionally pair b. Returns a fresh recovery code when one was made. */
async function prepare(world: World, setup: string): Promise<string | null> {
  if (setup === "none") return null;
  const devices = [...world.devices.values()];
  const host = devices[0] as Device;
  let recovery: string | null = null;
  if ((await host.get("/vault")).state !== "ready") {
    if ((await host.get("/account")).step !== "authorized") await host.signInWithQr();
    recovery = (await host.post("/vault")).recovery_code;
    await host.upload("factura-demo.txt", DOCUMENT_BYTES, "text/plain");
    await host.upload("playa-demo.jpg", PHOTO_BYTES, "image/jpeg", "photos");
  }
  const guest = devices[1];
  if (setup === "paired" && guest) {
    if ((await guest.get("/vault")).state !== "ready") {
      if (world.relayUrl) await pairOverRelay(host, guest);
      else await pairThroughSyncChannel(host, guest);
      await waitForVaultReady(guest);
    }
  }
  return recovery;
}

async function pairThroughSyncChannel(host: Device, guest: Device): Promise<void> {
  if ((await guest.get("/account")).step !== "authorized") await guest.signInWithQr();
  const asked = await guest.post("/pairing/request");
  const requests = await waitUntil(
    async () => {
      const items = (await host.get("/pairing/requests")).items;
      return items?.length ? items : null;
    },
    { timeoutMs: 30_000, intervalMs: 200, what: "pair_request" },
  );
  const request = requests[0];
  await host.post(`/pairing/requests/${request.id}/review`);
  await waitForPairing(guest, asked.id, ["awaiting_approval"]);
  await host.post(`/pairing/requests/${request.id}/approve`);
  await waitForPairing(guest, asked.id, ["completed"], 40_000);
}

function printSummary(world: World, relayUrl: string, recovery: string | null, webStarted: boolean): void {
  const relay = relayUrl || "none (pairing uses the Telegram Sync channel)";
  console.log(`\nFake Telegram cloud: ${shown(world.cloudDir)}\nRelay: ${relay}\n`);
  for (const device of world.devices.values()) {
    const ui = `http://127.0.0.1:${device.webPort}`;
    console.log(`  ${device.name}  API ${device.baseUrl}  UI ${ui}  logs ${shown(device.logsDir)}`);
    if (!webStarted) {
      console.log(
        `     VITE_API_BASE_URL=${device.baseUrl} npm --prefix apps/web run dev -- --port ${device.webPort} --strictPort`,
      );
    }
  }
  if (recovery) console.log(`\nRecovery code of the new vault: ${recovery}`);
  console.log("\nPress Ctrl+C to stop. Faults: two_devices.ts fault flood_wait 90 | network 30 | clear\n");
}

async function up(options: UpOptions): Promise<number> {
  if (options.reset && existsSync(options.root)) rmSync(options.root, { recursive: true, force: true });
  const ports = Array.from(
    { length: options.devices },
    (_, i) => [options.apiPort + i, options.webPort + i] as [number, number],
  );
  const busy = await busyPorts(ports, options.web);
  if (busy.length) {
    console.log(`Ports already in use: ${busy.join(", ")} (stop the other instance or pass --api-port/--web-port)`);
    return 1;
  }
  let relay: RelayDouble | null = null;
  let relayUrl = "";
  if (options.relayUrl && !options.noRelay) relayUrl = options.relayUrl;
  else if (!options.noRelay) {
    relay = await startRelayDouble();
    relayUrl = relay.url;
  }
  const world = new World(options.root, relayUrl);
  const web: Spawned[] = [];
  // Ctrl+C while starting must still stop what was started.
  let interrupted = false;
  const onSignal = () => {
    interrupted = true;
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  try {
    for (const [index, [apiPort, webPort]] of ports.entries()) {
      if (interrupted) break;
      const name = NAMES[index] as string;
      console.log(`Starting device ${name} ...`);
      await world.device(name, { port: apiPort, webPort, manualLogin: options.manualLogin && index > 0 });
    }
    if (!interrupted) {
      const recovery = await prepare(world, options.setup);
      if (options.web) for (const device of world.devices.values()) web.push(startWeb(device));
      printSummary(world, relayUrl, recovery, web.length > 0);
      process.off("SIGINT", onSignal);
      process.off("SIGTERM", onSignal);
      await waitForever(world);
    }
  } finally {
    console.log("\nStopping ...");
    await Promise.all(web.map((process) => process.stop(10_000)));
    await world.stop();
    await relay?.stop();
  }
  return 0;
}

export async function main(argv = process.argv.slice(2)): Promise<number> {
  let parsed: Command;
  try {
    parsed = parse(argv);
  } catch (error) {
    console.error(`two_devices.ts: error: ${(error as Error).message}`);
    return 2;
  }
  if (parsed.command === "fault") return fault(parsed.root, parsed.kind, parsed.seconds);
  if (parsed.command === "inbox") return inbox(parsed.root, parsed.file);
  return up(parsed.options);
}

if (import.meta.main) process.exit(await main());
