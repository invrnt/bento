/**
 * Real Bento devices on the Rust engine against one fake Telegram cloud (and optionally a relay), for the smoke
 * scripts. Each `Device` runs `bento-sidecar migrate`, `api` and `worker` with its own `DATA_DIR` and API port; only
 * `BENTO_FAKE_TELEGRAM_DIR` (and `BENTO_RELAY_URL`) are shared, and `BENTO_FAKE_TELEGRAM_ACCOUNT` picks the account a
 * device signs in to. Everything is driven over HTTP.
 */

import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { engineBinary, freePort, type Spawned, spawnGroup, waitUntil } from "./engine";

/** Inherited variables that would leak another configuration into a device. */
const DROPPED_PREFIXES = ["BENTO_", "VITE_"];
const DROPPED = new Set([
  "API_PORT",
  "DATA_DIR",
  "EMBEDDINGS_PROVIDER",
  "ENVIRONMENT",
  "HOME_DIR",
  "HOST",
  "JINA_MODEL_PATH",
  "OCR_PROVIDER",
  "STORAGE_BACKEND",
  "WEB_PORT",
  "WORKER_CONCURRENCY",
]);

/** `base` (default: this process) without Bento settings, plus `values`. */
export function deviceEnviron(
  values: Record<string, string>,
  base: Record<string, string | undefined> = process.env,
): Record<string, string> {
  const environ: Record<string, string> = {};
  for (const [key, value] of Object.entries(base)) {
    if (value === undefined || DROPPED.has(key) || DROPPED_PREFIXES.some((prefix) => key.startsWith(prefix))) continue;
    environ[key] = value;
  }
  return { ...environ, ...values };
}

export class DeviceError extends Error {}

// biome-ignore lint/suspicious/noExplicitAny: the API's JSON
type Json = any;

export interface DeviceOptions {
  name: string;
  root: string;
  cloudDir: string;
  relayUrl?: string;
  port: number;
  webPort?: number;
  manualLogin?: boolean;
  /** Fake account this device's QR signs in to (`ana`, `carlos`, ...); empty: the default account. */
  account?: string;
  /** Settings of this device only, over the ones above (for example `BENTO_SPACES_ENABLED`). */
  extraEnv?: Record<string, string>;
  /** How long an answer of the API may take (default: 30 s). */
  requestTimeoutMs?: number;
}

/** One Bento installation: API + worker processes over a private data directory. */
export class Device {
  readonly name: string;
  readonly root: string;
  readonly cloudDir: string;
  readonly relayUrl: string;
  readonly port: number;
  readonly webPort: number;
  readonly manualLogin: boolean;
  readonly account: string;
  readonly extraEnv: Record<string, string>;
  readonly requestTimeoutMs: number;
  api: Spawned | null = null;
  worker: Spawned | null = null;
  private apiExit: number | null | undefined;
  private workerExit: number | null | undefined;

  constructor(options: DeviceOptions) {
    this.name = options.name;
    this.root = options.root;
    this.cloudDir = options.cloudDir;
    this.relayUrl = options.relayUrl ?? "";
    this.port = options.port;
    this.webPort = options.webPort ?? 5173;
    this.manualLogin = options.manualLogin ?? false;
    this.account = options.account ?? "";
    this.extraEnv = options.extraEnv ?? {};
    this.requestTimeoutMs = options.requestTimeoutMs ?? 30_000;
  }

  get dataDir(): string {
    return join(this.root, "data");
  }

  get logsDir(): string {
    return join(this.root, "logs");
  }

  get baseUrl(): string {
    return `http://127.0.0.1:${this.port}/api`;
  }

  get environ(): Record<string, string> {
    const values: Record<string, string> = {
      STORAGE_BACKEND: "fake",
      ENVIRONMENT: "local",
      BENTO_RUNTIME_MODE: "headless",
      DATA_DIR: this.dataDir,
      API_PORT: String(this.port),
      WEB_PORT: String(this.webPort),
      BENTO_FAKE_TELEGRAM_DIR: this.cloudDir,
      BENTO_RELAY_URL: this.relayUrl,
      OCR_PROVIDER: "disabled",
      EMBEDDINGS_PROVIDER: "disabled",
    };
    if (this.manualLogin) values.BENTO_FAKE_TELEGRAM_MANUAL_LOGIN = "1";
    if (this.account) values.BENTO_FAKE_TELEGRAM_ACCOUNT = this.account;
    return deviceEnviron({ ...values, ...this.extraEnv });
  }

  /** Also after `stop()`: the same installation, opened again. */
  async start(): Promise<Device> {
    this.apiExit = undefined;
    this.workerExit = undefined;
    mkdirSync(this.dataDir, { recursive: true });
    mkdirSync(this.logsDir, { recursive: true });
    const sidecar = engineBinary("bento-sidecar");
    const migrate = Bun.spawnSync([sidecar, "migrate"], { cwd: this.root, env: this.environ, stderr: "pipe" });
    if (migrate.exitCode !== 0) {
      throw new DeviceError(`${this.name}: migrate failed\n${migrate.stderr.toString().slice(-4000)}`);
    }
    this.api = this.spawn("api", [sidecar, "api", "--port", String(this.port)]);
    this.api.exited.then((code) => {
      this.apiExit = code;
    });
    await waitUntil(() => this.apiReady(), {
      timeoutMs: 60_000,
      intervalMs: 100,
      what: `${this.name} API on ${this.port}`,
    });
    this.worker = this.spawn("worker", [sidecar, "worker"]);
    this.worker.exited.then((code) => {
      this.workerExit = code;
    });
    return this;
  }

  async stop(): Promise<void> {
    await this.worker?.stop(15_000);
    await this.api?.stop(15_000);
  }

  assertRunning(): void {
    for (const [role, exit] of [
      ["api", this.apiExit],
      ["worker", this.workerExit],
    ] as const) {
      if (exit !== undefined) throw new DeviceError(`${this.name} ${role} exited with ${exit}\n${this.logTail(role)}`);
    }
  }

  logTail(role: string, lines = 60): string {
    const path = join(this.logsDir, `${role}.log`);
    if (!existsSync(path)) return "";
    return readFileSync(path, "utf8")
      .split("\n")
      .slice(-lines - 1)
      .join("\n");
  }

  private spawn(role: string, command: string[]): Spawned {
    return spawnGroup(command, { cwd: this.root, env: this.environ, log: join(this.logsDir, `${role}.log`) });
  }

  private async apiReady(): Promise<boolean> {
    this.assertRunning();
    try {
      return (await fetch(`${this.baseUrl}/health`, { signal: AbortSignal.timeout(1_000) })).status === 200;
    } catch {
      return false;
    }
  }

  // HTTP

  async request(method: string, path: string, body?: FormData | Json, expect: number[] = [200]): Promise<Response> {
    const headers: Record<string, string> = { "X-Bento-Client": "web" };
    let payload: FormData | string | undefined;
    if (body instanceof FormData) payload = body;
    else if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      payload = JSON.stringify(body);
    }
    const response = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: payload,
      signal: AbortSignal.timeout(this.requestTimeoutMs),
    });
    if (!expect.includes(response.status)) {
      this.assertRunning();
      throw new DeviceError(
        `${this.name} ${method} ${path} -> ${response.status}: ${(await response.text()).slice(0, 2000)}`,
      );
    }
    return response;
  }

  async get(path: string): Promise<Json> {
    return (await this.request("GET", path)).json();
  }

  async post(path: string, body: Json = null): Promise<Json> {
    return (await this.request("POST", path, body)).json();
  }

  /** `POST /account/login/qr`, then poll `GET /account` (the fake approves the QR after ~2 s). */
  async signInWithQr(timeoutMs = 30_000): Promise<Json> {
    const started = await this.post("/account/login/qr");
    if (started.step === "authorized") return started;
    if (started.step !== "qr_pending")
      throw new DeviceError(`${this.name}: unexpected login ${JSON.stringify(started)}`);
    return waitUntil(
      async () => {
        if (this.manualLogin) await this.post("/dev/fake-telegram/approve-login");
        const status = await this.get("/account");
        return status.step === "authorized" ? status : null;
      },
      { timeoutMs, intervalMs: 300, what: `${this.name} QR sign-in` },
    );
  }

  async upload(filename: string, content: Uint8Array, mime: string, mode = "drive"): Promise<Json> {
    const form = new FormData();
    form.set("file", new Blob([content], { type: mime }), filename);
    form.set("mode", mode);
    return (await this.request("POST", "/assets/upload", form)).json();
  }
}

/**
 * A device that both channels of a space refuse believes it only after ten minutes: makes the refusals it wrote down
 * older, so that the next one decides (as `wait_for_end` of `bento-cli/tests/e2e_support/spaces.rs`). For the fake
 * cloud only.
 */
export function ageRefusals(device: Device, spaceId: string): void {
  const database = new Database(join(device.dataDir, "db", "bento.sqlite3"));
  try {
    database.exec("PRAGMA busy_timeout = 5000");
    const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString().replace("Z", "000Z");
    database
      .query("UPDATE space_sync_state SET value = ? WHERE space_id = ? AND key = 'space.access_failures'")
      .run(JSON.stringify({ count: 3, first_at: ago(20), last_at: ago(2) }), spaceId);
  } finally {
    database.close();
  }
}

/** One fake Telegram cloud, an optional relay, and the devices using it. */
export class World {
  readonly devices = new Map<string, Device>();

  constructor(
    readonly root: string,
    readonly relayUrl = "",
  ) {}

  get cloudDir(): string {
    return join(this.root, "fake-telegram");
  }

  async device(
    name: string,
    options: Omit<Partial<DeviceOptions>, "cloudDir" | "name" | "relayUrl"> = {},
  ): Promise<Device> {
    const device = new Device({
      name,
      root: options.root ?? join(this.root, name),
      cloudDir: this.cloudDir,
      relayUrl: this.relayUrl,
      port: options.port ?? (await freePort()),
      webPort: options.webPort,
      manualLogin: options.manualLogin,
      account: options.account,
      extraEnv: options.extraEnv,
      requestTimeoutMs: options.requestTimeoutMs,
    });
    this.devices.set(name, device);
    await device.start();
    return device;
  }

  /** A device of `person`'s own account, named `<person>-<device>`, with its data under `<root>/<person>/<device>`. */
  personDevice(
    person: string,
    device: string,
    options: Pick<DeviceOptions, "extraEnv" | "webPort"> & { port?: number } = {},
  ): Promise<Device> {
    return this.device(`${person}-${device}`, { ...options, account: person, root: join(this.root, person, device) });
  }

  async stop(): Promise<void> {
    await Promise.all([...this.devices.values()].map((device) => device.stop().catch(() => undefined)));
  }
}

export const DOCUMENT_BYTES = new TextEncoder().encode(
  Array.from(
    { length: 200 },
    (_, index) => `factura e2e linea ${String(index).padStart(5, "0")} total 123.45 COP\n`,
  ).join(""),
);

export const TERMINAL_PAIRING_STATES = new Set(["completed", "rejected", "failed", "expired", "cancelled"]);

export function waitForVaultReady(device: Device, timeoutMs = 40_000): Promise<Json> {
  return waitUntil(
    async () => {
      const status = await device.get("/vault");
      return status.state === "ready" ? status : null;
    },
    { timeoutMs, intervalMs: 200, what: `${device.name} vault ready` },
  );
}

export function waitForPairing(device: Device, pairingId: string, states: string[], timeoutMs = 30_000): Promise<Json> {
  return waitUntil(
    async () => {
      const pairing = await device.get(`/pairing/${pairingId}`);
      if (states.includes(pairing.state)) return pairing;
      if (TERMINAL_PAIRING_STATES.has(pairing.state)) {
        throw new DeviceError(`${device.name} pairing ${pairingId} ended as ${pairing.state}: ${pairing.error}`);
      }
      return null;
    },
    { timeoutMs, intervalMs: 200, what: `${device.name} pairing in ${[...states].sort()}` },
  );
}

/** Host shows a code; the guest types it; both see the same emojis; the host approves; both complete. */
export async function pairOverRelay(host: Device, guest: Device): Promise<[Json, Json]> {
  const hosted = await host.post("/pairing/host");
  if (hosted.transport !== "relay" || !hosted.code)
    throw new DeviceError(`unexpected pairing ${JSON.stringify(hosted)}`);
  const joined = await guest.post("/pairing/join", { code: hosted.code });
  const hostView = await waitForPairing(host, hosted.id, ["awaiting_approval"]);
  const guestView = await waitForPairing(guest, joined.id, ["awaiting_approval"]);
  if (JSON.stringify(hostView.sas) !== JSON.stringify(guestView.sas)) throw new DeviceError("pairing SAS mismatch");
  await host.post(`/pairing/${hosted.id}/approve`);
  return [
    await waitForPairing(host, hosted.id, ["completed"], 40_000),
    await waitForPairing(guest, joined.id, ["completed"], 40_000),
  ];
}
