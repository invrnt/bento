/**
 * `make seed`: add two demo assets (a Drive text file and a Photos JPEG) to the local library in `data/`.
 *
 * Runs the Rust engine headless (`bento-sidecar api --ephemeral --migrate`, worker in process) and uploads through
 * the same HTTP endpoint the apps use, then waits until search finds the text file.
 */

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { engineBinary, REPO_ROOT, spawnUntilReady, waitUntil } from "../lib/engine";

export interface SeedFile {
  content: Uint8Array;
  filename: string;
  mimeType: string;
  mode: "drive" | "photos";
}

const bytes = (...parts: (string | number[])[]) =>
  new Uint8Array(parts.flatMap((part) => (typeof part === "string" ? [...Buffer.from(part, "latin1")] : part)));

export const SEED_FILES: SeedFile[] = [
  {
    filename: "factura-demo-bento.txt",
    mimeType: "text/plain",
    content: new TextEncoder().encode("Factura demo Bento\nCliente: Ada Lovelace\nTotal: 42.00\n"),
    mode: "drive",
  },
  {
    filename: "foto-playa-demo.jpg",
    mimeType: "image/jpeg",
    content: bytes(
      "\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x01\x00H\x00H\x00\x00",
      "\xff\xdb\x00C\x00",
      new Array(64).fill(0x08),
      "\xff\xc0\x00\x11\x08\x00\x01\x00\x01\x03\x01\x11\x00\x02\x11\x01\x03\x11\x01",
      "\xff\xc4\x00\x14\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08",
      "\xff\xc4\x00\x14\x10\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
      "\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00?\x00\xbf\xff\xd9",
    ),
    mode: "photos",
  },
];

export async function seed(root = REPO_ROOT): Promise<string[]> {
  const dataDir = join(root, "data");
  mkdirSync(join(dataDir, "cache", "seed"), { recursive: true });
  const api = await spawnUntilReady<{ port: number }>(
    [engineBinary("bento-sidecar"), "api", "--ephemeral", "--migrate"],
    "BENTO_API_READY",
    {
      cwd: root,
      env: { ...process.env, STORAGE_BACKEND: "local", DATA_DIR: dataDir, BENTO_RUNTIME_MODE: "headless" },
      log: join(dataDir, "cache", "seed", "api.log"),
      timeoutMs: 60_000,
    },
  );
  const base = `http://127.0.0.1:${api.ready.port}/api`;
  try {
    const ids: string[] = [];
    for (const file of SEED_FILES) {
      const form = new FormData();
      form.set("file", new Blob([file.content], { type: file.mimeType }), file.filename);
      form.set("mode", file.mode);
      const response = await fetch(`${base}/assets/upload`, {
        method: "POST",
        body: form,
        headers: { "X-Bento-Client": "web" },
      });
      if (!response.ok) throw new Error(`upload ${file.filename}: HTTP ${response.status} ${await response.text()}`);
      ids.push(((await response.json()) as { id: string }).id);
    }
    await waitUntil(
      async () => {
        const response = await fetch(`${base}/search?q=Lovelace`);
        return response.ok && JSON.stringify(await response.json()).includes(ids[0] as string);
      },
      { timeoutMs: 60_000, intervalMs: 250, what: "the demo text file to be indexed" },
    );
    return ids;
  } finally {
    api.stop();
  }
}

if (import.meta.main) {
  const ids = await seed();
  console.log(`Seed complete: ${ids.length} demo assets available (${ids.join(", ")}).`);
}
