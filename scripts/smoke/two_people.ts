/**
 * Boot one local Bento instance per person against one fake Telegram cloud with several accounts.
 *
 *     bun scripts/smoke/two_people.ts                     # ana and carlos, signed out
 *     bun scripts/smoke/two_people.ts --setup vaults      # each signs in, has a vault
 *     bun scripts/smoke/two_people.ts --people 4 --web    # ana, carlos, beto, dani + UIs
 *
 * Each person's instance runs the Rust engine (`bento-sidecar migrate`, `api`, `worker`) with its own data directory
 * under `<root>/<person>/laptop/data`, its own API port and `BENTO_FAKE_TELEGRAM_ACCOUNT=<person>`, so its QR signs in
 * to that person's account. All of them share `<root>/fake-telegram`. No relay. State is kept between runs (use
 * `--reset` to start over). Ctrl+C stops everything.
 *
 * Helpers for a cloud that is already running (same `--root`):
 *
 *     two_people.ts people                # accounts and the channels each one is in
 *     two_people.ts fault flood_wait 90   # every instance gets FLOOD_WAIT for 90 s
 *     two_people.ts fault network 30      # Telegram unreachable for 30 s
 *     two_people.ts fault clear
 */

import { existsSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { type Device, World } from "../lib/devices";
import { REPO_ROOT, type Spawned } from "../lib/engine";
import { withFakeCloud } from "../lib/fake-cloud";
import {
  busyPorts,
  choice,
  expandUser,
  FAULTS,
  fault,
  integer,
  shown,
  startWeb,
  UsageError,
  waitForever,
} from "./two_devices";

/** The fake cloud's seeded accounts, in order (apps/engine/crates/bento-adapters/src/fake_telegram/people.rs). */
export const PEOPLE = ["ana", "carlos", "beto", "dani"];
const NAMES: Record<string, string> = {
  ana: "Ana Demo",
  carlos: "Carlos Ruiz",
  beto: "Beto Gómez",
  dani: "Dani Torres",
};
const DEVICE = "laptop";

export interface UpOptions {
  root: string;
  reset: boolean;
  people: number;
  apiPort: number;
  webPort: number;
  setup: string;
  web: boolean;
}

export type Command =
  | { command: "up"; options: UpOptions }
  | { command: "people"; root: string }
  | { command: "fault"; root: string; kind: string; seconds: number };

export function parse(argv: string[]): Command {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      root: { type: "string" },
      reset: { type: "boolean", default: false },
      people: { type: "string" },
      "api-port": { type: "string" },
      "web-port": { type: "string" },
      setup: { type: "string" },
      web: { type: "boolean", default: false },
    },
  });
  const root = resolve(expandUser(values.root ?? join(REPO_ROOT, "data", "dev", "smoke-people")));
  const [command, ...rest] = positionals;
  if (command === "people") return { command: "people", root };
  if (command === "fault") {
    const kind = choice("kind", rest[0], FAULTS, "");
    if (!kind) throw new UsageError("the following arguments are required: kind");
    const seconds = rest[1] === undefined ? 60.0 : Number(rest[1]);
    if (Number.isNaN(seconds)) throw new UsageError(`argument seconds: invalid float value: '${rest[1]}'`);
    return { command: "fault", root, kind, seconds };
  }
  if (command !== undefined)
    throw new UsageError(`argument command: invalid choice: '${command}' (choose from 'people', 'fault')`);
  return {
    command: "up",
    options: {
      root,
      reset: values.reset as boolean,
      people: integer("--people", values.people, 2, PEOPLE.length),
      apiPort: integer("--api-port", values["api-port"], 8000),
      webPort: integer("--web-port", values["web-port"], 5173),
      setup: choice("--setup", values.setup, ["none", "signed-in", "vaults"], "none"),
      web: values.web as boolean,
    },
  };
}

/** Sign each person in (once); with `vaults` also create their vault. Returns new recovery codes by device. */
async function prepare(world: World, setup: string): Promise<Map<string, string>> {
  const recovery = new Map<string, string>();
  if (setup === "none") return recovery;
  for (const device of world.devices.values()) {
    if ((await device.get("/account")).step !== "authorized") await device.signInWithQr();
    if (setup === "vaults" && (await device.get("/vault")).state === "no_vault") {
      recovery.set(device.name, (await device.post("/vault")).recovery_code);
    }
  }
  return recovery;
}

async function printSummary(world: World, recovery: Map<string, string>, webStarted: boolean): Promise<void> {
  console.log(`\nFake Telegram cloud: ${shown(world.cloudDir)}\nRelay: none\n`);
  for (const device of world.devices.values()) {
    const status = await device.get("/account");
    const account =
      status.step === "authorized"
        ? `${status.account.display_name} (${status.account.user_id})`
        : `signed out; its QR signs in to ${NAMES[device.account] ?? device.account}`;
    const ui = `http://127.0.0.1:${device.webPort}`;
    console.log(`  ${device.name}  ${account}\n     API ${device.baseUrl}  UI ${ui}  logs ${shown(device.logsDir)}`);
    if (!webStarted) {
      console.log(
        `     VITE_API_BASE_URL=${device.baseUrl} npm --prefix apps/web run dev -- --port ${device.webPort} --strictPort`,
      );
    }
    if (recovery.has(device.name)) console.log(`     Recovery code of the new vault: ${recovery.get(device.name)}`);
  }
  console.log("\nPress Ctrl+C to stop. Accounts: two_people.ts people. Faults: two_people.ts fault ...\n");
}

async function people(root: string): Promise<number> {
  const cloudDir = join(root, "fake-telegram");
  if (!existsSync(join(cloudDir, "cloud.json"))) {
    console.log(`No fake cloud under ${shown(cloudDir)} yet: start the instances first`);
    return 1;
  }
  await withFakeCloud(cloudDir, async (cloud) => {
    for (const person of await cloud.call("people")) {
      console.log(`${person.short.padEnd(8)} ${person.user_id}  ${person.name}  ${person.phone}`);
      const dialogs: { id: number; title: string; kind: string; role: string | null; pending_join_requests: number }[] =
        await cloud.call("dialogs", [], { actor: person.user_id });
      const channels = dialogs.filter((chat) => chat.kind === "channel");
      for (const chat of channels) {
        const requests = chat.pending_join_requests ? `, ${chat.pending_join_requests} join requests` : "";
        console.log(`    ${chat.id}  ${chat.title}  (${chat.role || "member"}${requests})`);
      }
      if (!channels.length) console.log("    no channels");
    }
  });
  return 0;
}

async function up(options: UpOptions): Promise<number> {
  if (options.reset && existsSync(options.root)) rmSync(options.root, { recursive: true, force: true });
  const ports = Array.from(
    { length: options.people },
    (_, i) => [options.apiPort + i, options.webPort + i] as [number, number],
  );
  const busy = await busyPorts(ports, options.web);
  if (busy.length) {
    console.log(`Ports already in use: ${busy.join(", ")} (stop the other instance or pass --api-port/--web-port)`);
    return 1;
  }
  const world = new World(options.root);
  const web: Spawned[] = [];
  let interrupted = false;
  const onSignal = () => {
    interrupted = true;
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  try {
    for (const [index, [apiPort, webPort]] of ports.entries()) {
      if (interrupted) break;
      const name = PEOPLE[index] as string;
      console.log(`Starting ${name} ...`);
      await world.personDevice(name, DEVICE, { port: apiPort, webPort });
    }
    if (!interrupted) {
      const recovery = await prepare(world, options.setup);
      if (options.web) for (const device of world.devices.values()) web.push(startWeb(device as Device));
      await printSummary(world, recovery, web.length > 0);
      process.off("SIGINT", onSignal);
      process.off("SIGTERM", onSignal);
      await waitForever(world);
    }
  } finally {
    console.log("\nStopping ...");
    await Promise.all(web.map((process) => process.stop(10_000)));
    await world.stop();
  }
  return 0;
}

export async function main(argv = process.argv.slice(2)): Promise<number> {
  let parsed: Command;
  try {
    parsed = parse(argv);
  } catch (error) {
    console.error(`two_people.ts: error: ${(error as Error).message}`);
    return 2;
  }
  if (parsed.command === "fault") return fault(parsed.root, parsed.kind, parsed.seconds);
  if (parsed.command === "people") return people(parsed.root);
  return up(parsed.options);
}

if (import.meta.main) process.exit(await main());
