/**
 * The manual pass of shared spaces on real Telegram, with test accounts only. What to do, step by step: README.md.
 *
 *   BENTO_ENGINE_BIN_DIR=<dir> bun scripts/spaces-real-telegram/run.ts signin --root <dir> --yes-these-are-test-accounts
 */

import { closeSync, existsSync, openSync, readFileSync, rmSync, writeSync } from "node:fs";
import { join } from "node:path";
import { engineBinary, run as runCommand } from "../lib/engine";
import { cleanUp } from "./cleanup";
import { Fleet, Postponed } from "./fleet";
import { Journeys, NotMeasured } from "./journeys";
import { checkRoot, type Options, parseOptions, Refused, realPath, telegramApplication, usage } from "./options";
import { answer, questions } from "./questions";
import { writeReport } from "./report";
import { sanitize, say, sayPath } from "./sanitize";
import { signIn } from "./signin";
import { type DeviceId, Store } from "./state";

process.umask(0o077);

/** The engine starts on this computer. Whether Telegram takes it, only `signin` can tell. */
function checkEngine(store: Store): void {
  let binary: string;
  try {
    binary = engineBinary("bento-sidecar");
  } catch {
    throw new Refused("There is no bento-sidecar in BENTO_ENGINE_BIN_DIR: README.md says how to download one");
  }
  const probe = runCommand([binary, "probe", "runtime"], {
    cwd: store.root,
    env: { DATA_DIR: join(store.root, "probe"), PATH: process.env.PATH },
  });
  const version = /"version"\s*:\s*"([\w.+-]+)"/.exec(probe.stdout)?.[1];
  if (probe.code !== 0 || !version) {
    const missing = /lib[\w.+-]+\.so[\w.]*/.exec(probe.stderr)?.[0];
    throw new Refused(
      `This bento-sidecar does not start here${missing ? `: it needs ${missing}` : ""}. Is it executable, and for this system?`,
    );
  }
  store.state.engine = version;
  store.save();
}

/** One command at a time on a root: two would answer each other's requests. */
function lock(root: string): () => void {
  const path = join(root, "running.pid");
  if (existsSync(path)) {
    const pid = Number(readFileSync(path, "utf8"));
    let alive = pid > 0;
    try {
      process.kill(pid, 0);
    } catch {
      alive = false;
    }
    if (alive) throw new Refused("Another command of this test is running");
    rmSync(path, { force: true });
  }
  const file = openSync(path, "wx", 0o600);
  writeSync(file, String(process.pid));
  closeSync(file);
  return () => rmSync(path, { force: true });
}

function printStatus(store: Store): void {
  const { devices, measures, people, spaces, steps } = store.state;
  say(
    `Devices: ${
      Object.entries(devices)
        .map(([id, state]) => `${id} ${state}`)
        .join(", ") || "none"
    }`,
  );
  say(
    `Vaults: ${
      Object.entries(people)
        .map(([id, { vault }]) => `${id} ${vault}`)
        .join(", ") || "none"
    }`,
  );
  say(
    `Spaces: ${
      Object.entries(spaces)
        .map(([id, { ended }]) => `${id} ${ended ? "deleted" : "there"}`)
        .join(", ") || "none"
    }`,
  );
  for (const [id, { note, result, seconds }] of Object.entries(steps))
    say(`${result.padEnd(12)} ${id} (${seconds} s) ${note}`);
  say("");
  for (const question of questions)
    say(`${answer(question, measures).result.padEnd(12)} ${question.id}: ${question.asks}`);
}

async function runJourneys(fleet: Fleet, store: Store): Promise<boolean> {
  const { devices, steps } = store.state;
  const needed: DeviceId[] = ["ana-laptop", "carlos-laptop", "carlos-second"];
  if (needed.some((id) => devices[id] !== "in")) throw new Refused("Not every device is signed in: run signin first");
  for (const id of Object.keys(devices) as DeviceId[]) {
    await fleet.start(id);
    await fleet.account(id);
  }
  const journeys = new Journeys(fleet, store);
  const failed = new Set<string>();
  for (const { id, needs, run } of journeys.steps()) {
    if (steps[id] && steps[id].result !== "FAIL") {
      say(`${id}: done before`);
      continue;
    }
    const missing = needs.filter((need) => steps[need]?.result === "FAIL" || !steps[need]);
    if (missing.length > 0) {
      say(`${id}: skipped, it needs ${missing.join(", ")}`);
      failed.add(id);
      continue;
    }
    say(`${id}: starting`);
    fleet.step = id;
    const started = Date.now();
    const finish = (result: "FAIL" | "NOT MEASURED" | "PASS", note: string) => {
      steps[id] = { note: sanitize(note), result, seconds: Math.round((Date.now() - started) / 1000) };
      if (questions.some((question) => question.id === id)) store.measure(id, result, steps[id].note);
      store.save();
      say(`${id}: ${result} (${steps[id].seconds} s) ${note}`);
    };
    try {
      finish("PASS", await run());
    } catch (error) {
      if (error instanceof Postponed) throw error;
      if (error instanceof NotMeasured) {
        finish("NOT MEASURED", error.message);
        continue;
      }
      // Only the first line: what follows is the tail of a log.
      finish("FAIL", (error as Error).message.split("\n")[0] ?? "");
      failed.add(id);
    }
    fleet.watch();
  }
  journeys.conclude();
  return failed.size === 0;
}

async function main(options: Options): Promise<number> {
  checkRoot(options.root);
  const root = realPath(options.root);
  const known = Store.exists(root);
  if (options.command !== "signin" && !known) throw new Refused("There is no test in --root: run signin first");
  if (options.command === "status") {
    printStatus(Store.load(root));
    return 0;
  }
  if (known && Store.load(root).state.fake !== options.fake) {
    throw new Refused(options.fake ? "That root has a test with real accounts" : "That root has a dry run: add --fake");
  }
  if (!options.fake && options.command !== "cleanup" && !options.confirmed) {
    throw new Refused(
      "This creates channels, invites, removes and deletes with every account that signs in. If none of them is the one " +
        "you use, and none has a Bento library, add --yes-these-are-test-accounts",
    );
  }
  const application = options.fake ? {} : telegramApplication(options.telegramEnv);
  const store = known ? Store.load(root) : Store.create(root, options.fake);
  const unlock = lock(root);
  const fleet = new Fleet(store, application);
  const stop = async (code: number) => {
    say("\nStopping the devices…");
    await fleet.stopAll().catch(() => undefined);
    unlock();
    process.exit(code);
  };
  process.once("SIGINT", () => void stop(130));
  process.once("SIGTERM", () => void stop(143));
  try {
    checkEngine(store);
    if (options.command === "signin") {
      const ids: DeviceId[] = [
        "ana-laptop",
        "carlos-laptop",
        "carlos-second",
        ...(options.beto ? ["beto-laptop" as const] : []),
      ];
      await signIn(fleet, store, ids, options.passwordFiles);
      say("\nEvery device is signed in. Next: run");
      return 0;
    }
    if (options.command === "cleanup") return (await cleanUp(fleet, store)) ? 0 : 1;
    let passed = false;
    try {
      passed = await runJourneys(fleet, store);
    } finally {
      if (Object.keys(store.state.steps).length > 0) {
        sayPath("\nReport:", writeReport(store.state, options.reportDir ?? join(root, "report")));
      }
    }
    say(passed ? "Done. Next: cleanup" : "Something failed. Run it again to repeat only that, or go on to cleanup");
    return passed ? 0 : 1;
  } finally {
    await fleet.stopAll().catch(() => undefined);
    unlock();
  }
}

if (import.meta.main) {
  let code = 1;
  try {
    code = await main(parseOptions(process.argv.slice(2)));
  } catch (error) {
    if (error instanceof Refused) {
      // Texts of this script, without anything of the person's.
      console.error(error.message);
      code = error.message === usage ? 2 : 1;
    } else {
      console.error(sanitize((error as Error).message ?? String(error)));
    }
  }
  process.exit(code);
}
