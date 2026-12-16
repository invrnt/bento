import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DownloadManager, type DownloadManagerOptions, safeFileName } from "../src/main/downloads";
import type { DownloadEntry } from "../src/shared/contracts";

const roots: string[] = [];

afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function tempDirectory(): Promise<string> {
  const root = await mkdtemp(path.join(os.tmpdir(), "bento-downloads-"));
  roots.push(root);
  return root;
}

function bodyResponse(chunks: string[], init: ResponseInit = {}): Response {
  const encoder = new TextEncoder();
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      controller.close();
    },
  });
  return new Response(stream, init);
}

async function fixture(overrides: Partial<DownloadManagerOptions> = {}) {
  const directory = await tempDirectory();
  const snapshots: DownloadEntry[][] = [];
  const bodies: Record<string, string> = { a1: "hello", a2: "world!", a3: "third" };
  const client = {
    apiFetch: vi.fn(async (pathname: string) => {
      const id = decodeURIComponent(pathname.split("/")[3]);
      const body = bodies[id];
      if (body === undefined) return new Response("{}", { status: 404 });
      return bodyResponse([body.slice(0, 2), body.slice(2)], { headers: { "Content-Length": String(body.length) } });
    }),
  };
  const manager = new DownloadManager({
    client,
    downloadsDirectory: () => directory,
    askWhereToSave: () => false,
    chooseFile: vi.fn(async () => null),
    chooseDirectory: vi.fn(async () => null),
    showItemInFolder: vi.fn(),
    onChange: (entries) => snapshots.push(entries),
    progressIntervalMs: 0,
    ...overrides,
  });
  const settled = () =>
    vi.waitFor(() => {
      expect(manager.entries.every((entry) => ["completed", "failed", "cancelled"].includes(entry.state))).toBe(true);
    });
  return { client, directory, manager, settled, snapshots };
}

describe("DownloadManager", () => {
  it("saves several files to the Downloads folder and reports progress", async () => {
    const { client, directory, manager, settled, snapshots } = await fixture();

    const result = await manager.start({
      items: [
        { assetId: "a1", name: "one.txt" },
        { assetId: "a2", name: "two.txt", sizeBytes: 6 },
      ],
    });
    await settled();

    expect(result).toEqual({ canceled: false, started: 2 });
    expect(client.apiFetch).toHaveBeenCalledWith("/api/assets/a1/download", expect.anything());
    expect(await readFile(path.join(directory, "one.txt"), "utf8")).toBe("hello");
    expect(await readFile(path.join(directory, "two.txt"), "utf8")).toBe("world!");
    expect((await readdir(directory)).sort()).toEqual(["one.txt", "two.txt"]);
    expect(manager.entries.map((entry) => [entry.state, entry.receivedBytes, entry.totalBytes])).toEqual([
      ["completed", 5, 5],
      ["completed", 6, 6],
    ]);
    const states = new Set(snapshots.flat().map((entry) => entry.state));
    expect(states).toEqual(new Set(["queued", "preparing", "downloading", "completed"]));
  });

  it("never replaces an existing file and keeps parallel names apart", async () => {
    const { directory, manager, settled } = await fixture();
    await writeFile(path.join(directory, "photo.jpg"), "old");

    await manager.start({
      items: [
        { assetId: "a1", name: "photo.jpg" },
        { assetId: "a2", name: "photo.jpg" },
      ],
    });
    await settled();

    expect(await readFile(path.join(directory, "photo.jpg"), "utf8")).toBe("old");
    expect((await readdir(directory)).sort()).toEqual(["photo (2).jpg", "photo (3).jpg", "photo.jpg"]);
    expect(manager.entries.map((entry) => entry.name).sort()).toEqual(["photo (2).jpg", "photo (3).jpg"]);
  });

  it("reports a failure and leaves no partial file", async () => {
    const { directory, manager, settled } = await fixture();

    await manager.start({ items: [{ assetId: "missing", name: "gone.txt" }] });
    await settled();

    expect(manager.entries[0]).toMatchObject({ state: "failed", error: "not_found" });
    expect(await readdir(directory)).toEqual([]);
  });

  it("asks for the path of a single file when the preference is on", async () => {
    const elsewhere = await tempDirectory();
    const chooseFile = vi.fn(async () => path.join(elsewhere, "renamed.txt"));
    const { directory, manager, settled } = await fixture({ askWhereToSave: () => true, chooseFile });

    await manager.start({ items: [{ assetId: "a1", name: "one.txt" }] });
    await settled();

    expect(chooseFile).toHaveBeenCalledWith(path.join(directory, "one.txt"));
    expect(await readFile(path.join(elsewhere, "renamed.txt"), "utf8")).toBe("hello");
    expect(manager.entries[0].name).toBe("renamed.txt");
  });

  it("asks for one folder when several files are downloaded and stops when canceled", async () => {
    const elsewhere = await tempDirectory();
    const chooseDirectory = vi.fn().mockResolvedValueOnce(null).mockResolvedValueOnce(elsewhere);
    const { client, manager, settled } = await fixture({ askWhereToSave: () => true, chooseDirectory });
    const items = [
      { assetId: "a1", name: "one.txt" },
      { assetId: "a3", name: "three.txt" },
    ];

    expect(await manager.start({ items })).toEqual({ canceled: true, started: 0 });
    expect(client.apiFetch).not.toHaveBeenCalled();

    await manager.start({ items });
    await settled();
    expect((await readdir(elsewhere)).sort()).toEqual(["one.txt", "three.txt"]);
  });

  it("cancels a running download and removes its partial file", async () => {
    const client = {
      apiFetch: vi.fn(async (_pathname: string, init?: RequestInit) => {
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(new TextEncoder().encode("partial"));
            init?.signal?.addEventListener("abort", () => controller.error(new Error("aborted")));
          },
        });
        return new Response(stream, { headers: { "Content-Length": "100" } });
      }),
    };
    const { directory, manager, settled } = await fixture({ client });

    await manager.start({ items: [{ assetId: "a1", name: "big.bin" }] });
    await vi.waitFor(() => expect(manager.entries[0].receivedBytes).toBe(7));
    manager.cancel(manager.entries[0].id);
    await settled();

    expect(manager.entries[0].state).toBe("cancelled");
    expect(await readdir(directory)).toEqual([]);
  });

  it("shows completed files in their folder and clears finished entries", async () => {
    const showItemInFolder = vi.fn();
    const { directory, manager, settled } = await fixture({ showItemInFolder });

    await manager.start({ items: [{ assetId: "a1", name: "one.txt" }] });
    await settled();
    manager.showInFolder(manager.entries[0].id);
    manager.clear();

    expect(showItemInFolder).toHaveBeenCalledWith(path.join(directory, "one.txt"));
    expect(manager.entries).toEqual([]);
  });
});

describe("safeFileName", () => {
  it("makes vault names safe on every desktop OS", () => {
    expect(safeFileName("report.pdf")).toBe("report.pdf");
    expect(safeFileName("../../etc/passwd")).toBe("_._.._etc_passwd");
    expect(safeFileName('a<b>:c"d|e?f*g.txt')).toBe("a_b__c_d_e_f_g.txt");
    expect(safeFileName("CON.txt")).toBe("_CON.txt");
    expect(safeFileName("name. ")).toBe("name");
    expect(safeFileName(".hidden")).toBe("_hidden");
    expect(safeFileName("")).toBe("download");
    const long = safeFileName(`${"x".repeat(300)}.pdf`);
    expect(long.length).toBe(200);
    expect(long.endsWith(".pdf")).toBe(true);
  });
});
