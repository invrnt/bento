/** What a test remembers between commands, in a private file of its root. No link, key, name or Telegram id. */

import { createHash, randomBytes } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { stateFile } from "./options";

export type PersonId = "ana" | "beto" | "carlos";
export type DeviceId = "ana-laptop" | "beto-laptop" | "carlos-laptop" | "carlos-second";
export type SpaceKey = "main" | "second" | "third";
export type Result = "FAIL" | "NOT MEASURED" | "PASS";

export interface Measure {
  result: Result;
  note: string;
}

/** Something the engine wrote down about Telegram: a wait, a refusal, a step it left for later. */
export interface Observation {
  kind: "error" | "flood" | "note";
  device: string;
  step: string;
  name: string;
  seconds?: number;
}

export interface SpaceNote {
  creationId: string;
  name: string;
  id?: string;
  ended?: boolean;
}

export interface Timing {
  step: string;
  what: string;
  seconds: number;
}

export interface State {
  version: 1;
  fake: boolean;
  runId: string;
  salt: string;
  startedAt: string;
  engine?: string;
  people: Partial<Record<PersonId, { account?: string; vault: "creating" | "none" | "ours" }>>;
  /** Signed in and accepted, or signed out again by `cleanup`. */
  devices: Partial<Record<DeviceId, "in" | "out">>;
  spaces: Partial<Record<SpaceKey, SpaceNote>>;
  assets: Record<string, string>;
  marks: Record<string, string>;
  steps: Record<string, { result: Result; seconds: number; note: string }>;
  measures: Record<string, Measure>;
  observations: Observation[];
  timings: Timing[];
  admissions: number;
  /** How much of each log was read. */
  logs: Record<string, number>;
}

export function privateFile(path: string, content: string): void {
  // Written aside and renamed: neither a reader nor a crash ever finds half a file.
  const part = `${path}.part`;
  writeFileSync(part, content, { mode: 0o600 });
  chmodSync(part, 0o600);
  renameSync(part, path);
}

export function privateDir(path: string): void {
  mkdirSync(path, { mode: 0o700, recursive: true });
  if (process.platform !== "win32") chmodSync(path, 0o700);
}

export class Store {
  private constructor(
    readonly root: string,
    readonly state: State,
  ) {}

  static exists(root: string): boolean {
    return existsSync(join(root, stateFile));
  }

  static load(root: string): Store {
    return new Store(root, JSON.parse(readFileSync(join(root, stateFile), "utf8")) as State);
  }

  static create(root: string, fake: boolean): Store {
    privateDir(root);
    const store = new Store(root, {
      admissions: 0,
      assets: {},
      devices: {},
      fake,
      logs: {},
      marks: {},
      measures: {},
      observations: [],
      people: {},
      runId: randomBytes(2).toString("hex"),
      salt: randomBytes(16).toString("hex"),
      spaces: {},
      startedAt: new Date().toISOString(),
      steps: {},
      timings: [],
      version: 1,
    });
    store.save();
    return store;
  }

  save(): void {
    privateFile(join(this.root, stateFile), `${JSON.stringify(this.state, null, 2)}\n`);
  }

  /** Tells accounts apart without writing down which they are. */
  accountMark(userId: number): string {
    return createHash("sha256").update(`${this.state.salt}:${userId}`).digest("hex").slice(0, 16);
  }

  measure(id: string, result: Result, note: string): void {
    this.state.measures[id] = { note, result };
    this.save();
  }

  timing(step: string, what: string, milliseconds: number): void {
    const seconds = Math.round(milliseconds / 100) / 10;
    this.state.timings = this.state.timings.filter((timing) => timing.step !== step || timing.what !== what);
    this.state.timings.push({ seconds, step, what });
    this.save();
  }

  mark(name: string): void {
    this.state.marks[name] = new Date().toISOString();
    this.save();
  }
}
