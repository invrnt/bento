/**
 * Operate on a fake Telegram cloud directory (the development backend shared by local devices) from tooling.
 *
 * The Rust engine owns the on-disk format, so calls go through `bento-sidecar fake-telegram-serve` (started on a free
 * loopback port for the lifetime of this client) and its `/call` endpoint, the same wire protocol remote clients use:
 * bytes are `{"__bytes": base64}`, dataclasses `{"__dc": name, "f": {...}}` and enums `{"__enum": name, "v": value}`.
 */

import { engineBinary, spawnUntilReady } from "./engine";

// biome-ignore lint/suspicious/noExplicitAny: wire values
type Wire = any;

/** Plain JSON from wire values: dataclasses become their fields, enums their value, bytes a Uint8Array. */
export function fromWire(value: Wire): Wire {
  if (Array.isArray(value)) return value.map(fromWire);
  if (value === null || typeof value !== "object") return value;
  if ("__bytes" in value) return new Uint8Array(Buffer.from(value.__bytes, "base64"));
  if ("__enum" in value) return value.v;
  if ("__dt" in value) return value.__dt;
  if ("__tuple" in value) return (value.__tuple as Wire[]).map(fromWire);
  if ("__dict" in value)
    return Object.fromEntries((value.__dict as [Wire, Wire][]).map(([k, v]) => [fromWire(k), fromWire(v)]));
  if ("__dc" in value) return Object.fromEntries(Object.entries(value.f as object).map(([k, v]) => [k, fromWire(v)]));
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, fromWire(v)]));
}

export const wireBytes = (data: Uint8Array) => ({ __bytes: Buffer.from(data).toString("base64") });

export function documentUpload(data: Uint8Array, filename: string, mimeType: string | null = null) {
  return { __dc: "DocumentUpload", f: { source: wireBytes(data), filename, mime_type: mimeType, kind: null } };
}

export class FakeCloudError extends Error {}

export class FakeCloudClient {
  private constructor(
    private readonly url: string,
    private readonly stopServer: () => void,
  ) {}

  /** Serve `directory` on a free loopback port until `close()`. */
  static async open(directory: string): Promise<FakeCloudClient> {
    const server = await spawnUntilReady<{ port: number }>(
      [engineBinary("bento-sidecar"), "fake-telegram-serve", "--dir", directory, "--port", "0"],
      "BENTO_FAKE_TELEGRAM_READY",
      { env: { ...process.env, ENVIRONMENT: "development" }, timeoutMs: 30_000 },
    );
    return new FakeCloudClient(`http://127.0.0.1:${server.ready.port}`, server.stop);
  }

  async call(method: string, args: Wire[] = [], kwargs: Record<string, Wire> = {}): Promise<Wire> {
    const response = await fetch(`${this.url}/call`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ method, args, kwargs, lease: null }),
    });
    const body = (await response.json()) as { result?: Wire; error?: Wire; detail?: Wire };
    if (!response.ok || body.error) {
      throw new FakeCloudError(`${method}: ${JSON.stringify(body.error ?? body.detail ?? body)}`);
    }
    return fromWire(body.result);
  }

  close(): void {
    this.stopServer();
  }
}

/** Run `body` with a client for `directory`, always stopping the temporary server. */
export async function withFakeCloud<T>(directory: string, body: (cloud: FakeCloudClient) => Promise<T>): Promise<T> {
  const cloud = await FakeCloudClient.open(directory);
  try {
    return await body(cloud);
  } finally {
    cloud.close();
  }
}

const MARKER = /^bento:v1:(files|sync|inbox):(vlt_[0-9A-Za-z_-]+)$/;

/** Channel id by vault role (`files`, `sync`, `inbox`) from the markers in the channels' about text. */
export function vaultChannels(dialogs: { id: number; about?: string }[]): Record<string, number> {
  const channels: Record<string, number> = {};
  for (const chat of dialogs) {
    for (const line of (chat.about ?? "").split(/\r?\n/)) {
      const match = MARKER.exec(line.trim());
      if (match) {
        channels[match[1] as string] = chat.id;
        break;
      }
    }
  }
  return channels;
}
