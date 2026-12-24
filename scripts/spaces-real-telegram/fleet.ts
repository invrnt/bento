/** The devices of the test, what is asked of them, and what they say while it is waited for. */

import { closeSync, existsSync, openSync, readSync, statSync } from "node:fs";
import { join } from "node:path";
import { type Device, World } from "../lib/devices";
import { sleep } from "../lib/engine";
import { readLogLine } from "./logs";
import { errorName, learn, say } from "./sanitize";
import type { DeviceId, PersonId, Store } from "./state";

// biome-ignore lint/suspicious/noExplicitAny: the API's JSON
export type Json = any;

/** What the engine logs unless it is told otherwise; `RUST_LOG` of the person's shell must not make it say more. */
const logFilter = "info,grammers_mtsender=warn,grammers_mtproto=warn,grammers_client=warn,grammers_session=warn";
const everyStatus = Array.from({ length: 500 }, (_, index) => index + 100);
/** Longer than this is not waited for: the person comes back later. */
export const longestWaitSeconds = 900;

export const people: Record<DeviceId, PersonId> = {
  "ana-laptop": "ana",
  "beto-laptop": "beto",
  "carlos-laptop": "carlos",
  "carlos-second": "carlos",
};

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    readonly reason: string | null,
  ) {
    super(reason ? `${code} (${reason})` : code);
  }
}

/** Telegram asks for more patience than a run has. */
export class Postponed extends Error {}

const tooLong = (seconds: number) =>
  `Telegram asks to wait ${Math.ceil(seconds / 60)} minutes: run the same command after that`;

export async function apiError(response: Response): Promise<ApiError & { retryAfter?: number }> {
  const body: Json = await response.json().catch(() => null);
  const { code, details } = body?.error ?? {};
  const error: ApiError & { retryAfter?: number } = new ApiError(
    response.status,
    errorName(code ?? `http_${response.status}`),
    typeof details?.reason === "string" ? errorName(details.reason) : null,
  );
  if (code === "telegram_flood_wait") error.retryAfter = Number(details?.retry_after_seconds) || 1;
  return error;
}

export class Fleet {
  readonly devices = new Map<DeviceId, Device>();
  private readonly world: World;
  step = "start";

  constructor(
    readonly store: Store,
    private readonly application: Record<string, string>,
  ) {
    this.world = new World(store.root);
  }

  get fake(): boolean {
    return this.store.state.fake;
  }

  /** How long the devices get for what they do on their own. */
  get patienceMs(): number {
    return this.fake ? 120_000 : 600_000;
  }

  get(id: DeviceId): Device {
    const device = this.devices.get(id);
    if (!device) throw new Error(`${id} is not running`);
    return device;
  }

  async start(id: DeviceId): Promise<Device> {
    const known = this.devices.get(id);
    if (known) return known.start();
    const [person, name] = id.split("-") as [PersonId, string];
    const environ: Record<string, string> = {
      BENTO_PARENT_PID: String(process.pid),
      BENTO_PUBLIC_SITE_URL: "https://bento.example",
      BENTO_SPACES_ENABLED: "true",
      RUST_LOG: logFilter,
    };
    if (!this.fake) Object.assign(environ, { STORAGE_BACKEND: "telegram", ...this.application });
    const device = await this.world.device(id, {
      account: person,
      extraEnv: environ,
      requestTimeoutMs: 300_000,
      root: join(this.store.root, person, name),
    });
    this.devices.set(id, device);
    return device;
  }

  /** Closes Bento on a device; `start` opens it again. */
  async stop(id: DeviceId): Promise<void> {
    await this.get(id).stop();
    this.watch();
  }

  async stopAll(): Promise<void> {
    await this.world.stop();
    this.watch();
  }

  // Asking ----------------------------------------------------------------------------------------

  /** The answer of the API, after the waits Telegram asks for; `ApiError` when it refuses. */
  async call(id: DeviceId, method: string, path: string, body?: FormData | Json): Promise<Json> {
    return (await this.fetch(id, method, path, body)).json();
  }

  async fetch(id: DeviceId, method: string, path: string, body?: FormData | Json): Promise<Response> {
    for (;;) {
      let response: Response;
      try {
        response = await this.get(id).request(method, path, body, everyStatus);
      } catch (error) {
        this.get(id).assertRunning();
        throw new ApiError(0, (error as Error).name === "TimeoutError" ? "no_answer_in_time" : "no_answer", null);
      }
      if (response.ok) return response;
      const error = await apiError(response);
      if (error.retryAfter === undefined) throw error;
      this.note({ kind: "flood", name: "api_answer", seconds: error.retryAfter }, id);
      await this.patience(error.retryAfter);
    }
  }

  private async patience(seconds: number): Promise<void> {
    if (seconds > longestWaitSeconds) throw new Postponed(tooLong(seconds));
    say(`  Telegram asks to wait ${seconds} s; waiting`);
    await sleep((seconds + 2) * 1000);
  }

  /** The user id of the account a device is signed in to. Everything that names it is masked from here on. */
  async account(id: DeviceId): Promise<number> {
    const { account } = await this.call(id, "GET", "/account");
    if (!account) throw new ApiError(0, "telegram_not_authorized", null);
    learn(account.user_id, account.display_name, account.username, account.phone_masked);
    return account.user_id;
  }

  // Waiting ---------------------------------------------------------------------------------------

  /**
   * Polls `probe` until it finds something. `wake`: devices whose worker is told to look at its spaces now and not at
   * its next tick; it changes nothing. A wait Telegram asked for makes the deadline later.
   */
  async until<T>(
    what: string,
    probe: () => Promise<T | null | undefined | false>,
    { every = 1_000, timeoutMs = this.patienceMs, wake = [] as DeviceId[] } = {},
  ): Promise<T> {
    let deadline = Date.now() + timeoutMs;
    const wakeEvery = this.fake ? 1_500 : 10_000;
    let [woken, watched, told] = [0, 0, Date.now()];
    let last: unknown = null;
    for (;;) {
      try {
        const found = await probe();
        if (found) return found;
      } catch (error) {
        if (!(error instanceof ApiError)) throw error;
        last = error.message;
      }
      const now = Date.now();
      if (now - watched > 2_000) {
        const asked = this.watch();
        if (asked > longestWaitSeconds) throw new Postponed(tooLong(asked));
        deadline += asked * 1000;
        watched = now;
      }
      if (now > deadline) {
        throw new Error(
          `nothing after ${Math.round(timeoutMs / 1000)} s of waiting for ${what}${last ? `: ${last}` : ""}`,
        );
      }
      if (now - told > 60_000) {
        say(`  still waiting for ${what}`);
        told = now;
      }
      if (now - woken > wakeEvery) {
        await Promise.all(wake.map((id) => this.wake(id)));
        woken = now;
      }
      await sleep(every);
    }
  }

  private async wake(id: DeviceId): Promise<void> {
    await this.get(id)
      .request("PATCH", "/spaces/none", { notify: true }, everyStatus)
      .catch(() => undefined);
  }

  // Watching --------------------------------------------------------------------------------------

  private note(found: { kind: "error" | "flood" | "note"; name: string; seconds?: number }, device: string): void {
    this.store.state.observations.push({ ...found, device, step: this.step });
  }

  /** Reads what the logs gained; returns the seconds Telegram asked to wait in it. */
  watch(): number {
    let seconds = 0;
    for (const [id, device] of this.devices) {
      for (const role of ["api", "worker"]) {
        const path = join(device.logsDir, `${role}.log`);
        for (const line of this.newLines(path, `${id}/${role}`)) {
          const found = readLogLine(line);
          if (!found) continue;
          this.note(found, id);
          if (found.kind === "flood") seconds += found.seconds ?? 0;
        }
      }
    }
    this.store.save();
    return seconds;
  }

  private newLines(path: string, key: string): string[] {
    if (!existsSync(path)) return [];
    const { logs } = this.store.state;
    const from = logs[key] ?? 0;
    const size = statSync(path).size;
    if (size <= from) return [];
    const buffer = Buffer.alloc(size - from);
    const file = openSync(path, "r");
    try {
      readSync(file, buffer, 0, buffer.length, from);
    } finally {
      closeSync(file);
    }
    const whole = buffer.lastIndexOf(10) + 1;
    logs[key] = from + whole;
    return buffer.subarray(0, whole).toString("utf8").split("\n");
  }
}
