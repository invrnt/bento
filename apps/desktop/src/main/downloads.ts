import { randomBytes } from "node:crypto";
import { type FileHandle, open, rename, stat, unlink } from "node:fs/promises";
import path from "node:path";
import type { DownloadEntry, DownloadRequest, DownloadStartResult } from "../shared/contracts";

export interface DownloadClient {
  apiFetch(pathname: string, init?: RequestInit): Promise<Response>;
}

export interface DownloadManagerOptions {
  client: DownloadClient;
  /** Resolves once the engine answers (or rejects when it never does). */
  waitUntilReady?: () => Promise<void>;
  downloadsDirectory: () => string;
  askWhereToSave: () => boolean;
  /** One file: a native "Save as" dialog. Resolves with the chosen path, or null when canceled. */
  chooseFile: (defaultPath: string) => Promise<string | null>;
  /** Several files: a native folder picker. Resolves with the chosen folder, or null when canceled. */
  chooseDirectory: (defaultPath: string) => Promise<string | null>;
  showItemInFolder: (filePath: string) => void;
  /** Receives the whole list after every change (progress is throttled). */
  onChange: (entries: DownloadEntry[]) => void;
  log?: (message: string, details?: Record<string, unknown>) => void;
  /** Parallel transfers; the rest wait in the queue. */
  concurrency?: number;
  /** Minimum gap between two progress notifications for the same transfer. */
  progressIntervalMs?: number;
  now?: () => number;
}

interface Transfer {
  entry: DownloadEntry;
  assetId: string;
  directory: string;
  /** Set when the person picked this exact path in a save dialog (it already confirmed any replacement). */
  exactPath: string | null;
  controller: AbortController;
  savedPath: string | null;
  lastNotified: number;
}

const MAX_ENTRIES = 100;
const MAX_ITEMS_PER_REQUEST = 500;
const MAX_NAME_ATTEMPTS = 1000;
const MAX_NAME_LENGTH = 200;
const WINDOWS_RESERVED_NAME = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\..*)?$/iu;
const PARTIAL_SUFFIX = ".bentodownload";

/**
 * Saves vault files to the computer from the main process. The renderer only names asset ids and display names; it
 * never supplies a URL or a path. Files go to the system Downloads folder (or where the person chooses, when they
 * asked to be asked), stream through a hidden partial file, and report progress to the renderer.
 */
export class DownloadManager {
  private readonly transfers = new Map<string, Transfer>();
  private readonly queue: Transfer[] = [];
  private readonly reserved = new Set<string>();
  private active = 0;
  private sequence = 0;

  constructor(private readonly options: DownloadManagerOptions) {}

  get entries(): DownloadEntry[] {
    return Array.from(this.transfers.values(), (transfer) => ({ ...transfer.entry }));
  }

  async start(request: DownloadRequest): Promise<DownloadStartResult> {
    const items = request.items.slice(0, MAX_ITEMS_PER_REQUEST);
    if (items.length === 0) return { canceled: false, started: 0 };
    let directory = this.options.downloadsDirectory();
    let exactPath: string | null = null;
    if (this.options.askWhereToSave()) {
      if (items.length === 1) {
        exactPath = await this.options.chooseFile(path.join(directory, safeFileName(items[0].name)));
        if (!exactPath) return { canceled: true, started: 0 };
        directory = path.dirname(exactPath);
      } else {
        const chosen = await this.options.chooseDirectory(directory);
        if (!chosen) return { canceled: true, started: 0 };
        directory = chosen;
      }
    }
    for (const item of items) {
      this.sequence += 1;
      const id = `${Date.now().toString(36)}-${this.sequence}`;
      const transfer: Transfer = {
        entry: {
          id,
          name: exactPath ? path.basename(exactPath) : safeFileName(item.name),
          state: "queued",
          receivedBytes: 0,
          totalBytes: item.sizeBytes ?? null,
        },
        assetId: item.assetId,
        directory,
        exactPath,
        controller: new AbortController(),
        savedPath: null,
        lastNotified: 0,
      };
      this.transfers.set(id, transfer);
      this.queue.push(transfer);
    }
    this.prune();
    this.notify();
    this.pump();
    return { canceled: false, started: items.length };
  }

  cancel(id: string): void {
    const transfer = this.transfers.get(id);
    if (!transfer || !isRunning(transfer.entry.state)) return;
    transfer.controller.abort();
    const queued = this.queue.indexOf(transfer);
    if (queued >= 0) {
      this.queue.splice(queued, 1);
      transfer.entry.state = "cancelled";
      this.notify();
    }
  }

  showInFolder(id: string): void {
    const transfer = this.transfers.get(id);
    if (transfer?.entry.state === "completed" && transfer.savedPath) this.options.showItemInFolder(transfer.savedPath);
  }

  /** Forgets finished transfers (completed, failed or cancelled); running ones stay. */
  clear(): void {
    for (const [id, transfer] of this.transfers) {
      if (!isRunning(transfer.entry.state)) this.transfers.delete(id);
    }
    this.notify();
  }

  /** Aborts everything; called when the app quits. */
  abortAll(): void {
    this.queue.splice(0);
    for (const transfer of this.transfers.values()) transfer.controller.abort();
  }

  private pump(): void {
    const limit = this.options.concurrency ?? 3;
    while (this.active < limit && this.queue.length > 0) {
      const transfer = this.queue.shift()!;
      this.active += 1;
      void this.run(transfer).finally(() => {
        this.active -= 1;
        this.pump();
      });
    }
  }

  private async run(transfer: Transfer): Promise<void> {
    const { entry, controller } = transfer;
    entry.state = "preparing";
    this.notify();
    let handle: FileHandle | null = null;
    let partial: string | null = null;
    try {
      await this.options.waitUntilReady?.();
      if (controller.signal.aborted) throw abortError();
      const response = await this.options.client.apiFetch(
        `/api/assets/${encodeURIComponent(transfer.assetId)}/download`,
        { signal: controller.signal },
      );
      if (!response.ok || !response.body) {
        void response.body?.cancel().catch(() => undefined);
        throw Object.assign(new Error(`download failed (${response.status})`), {
          code: response.status === 404 ? "not_found" : "http_error",
        });
      }
      const length = Number(response.headers.get("content-length"));
      if (Number.isSafeInteger(length) && length >= 0) entry.totalBytes = length;
      partial = path.join(transfer.directory, `.${entry.name}.${randomBytes(4).toString("hex")}${PARTIAL_SUFFIX}`);
      handle = await open(partial, "wx", 0o600);
      entry.state = "downloading";
      this.notify();
      const reader = response.body.getReader();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value?.byteLength) {
          await handle.write(value);
          entry.receivedBytes += value.byteLength;
          this.progress(transfer);
        }
      }
      await handle.close();
      handle = null;
      const target = transfer.exactPath ?? (await this.reserveName(transfer.directory, entry.name));
      try {
        await rename(partial, target);
      } finally {
        this.reserved.delete(target);
      }
      partial = null;
      transfer.savedPath = target;
      entry.name = path.basename(target);
      if (entry.totalBytes === null) entry.totalBytes = entry.receivedBytes;
      entry.state = "completed";
    } catch (error) {
      // The partial file goes before the entry turns cancelled or failed, so a finished entry never has one left.
      await handle?.close().catch(() => undefined);
      handle = null;
      if (partial) await unlink(partial).catch(() => undefined);
      partial = null;
      if (controller.signal.aborted) {
        entry.state = "cancelled";
      } else {
        entry.state = "failed";
        entry.error = errorCode(error);
        this.options.log?.("download failed", { code: entry.error, error: String(error) });
      }
    } finally {
      await handle?.close().catch(() => undefined);
      if (partial) await unlink(partial).catch(() => undefined);
      this.notify();
    }
  }

  /** A free name in `directory`: "name.ext", then "name (2).ext", … Also skips names other transfers hold. */
  private async reserveName(directory: string, name: string): Promise<string> {
    const extension = path.extname(name);
    const stem = extension ? name.slice(0, -extension.length) : name;
    for (let attempt = 1; attempt <= MAX_NAME_ATTEMPTS; attempt += 1) {
      const candidate = path.join(directory, attempt === 1 ? name : `${stem} (${attempt})${extension}`);
      if (this.reserved.has(candidate) || (await exists(candidate))) continue;
      // Another transfer may have taken it while this one waited on the disk.
      if (this.reserved.has(candidate)) continue;
      this.reserved.add(candidate);
      return candidate;
    }
    throw Object.assign(new Error("no free file name"), { code: "name_conflict" });
  }

  private progress(transfer: Transfer): void {
    const now = (this.options.now ?? Date.now)();
    if (now - transfer.lastNotified < (this.options.progressIntervalMs ?? 200)) return;
    transfer.lastNotified = now;
    this.notify();
  }

  private prune(): void {
    if (this.transfers.size <= MAX_ENTRIES) return;
    for (const [id, transfer] of this.transfers) {
      if (this.transfers.size <= MAX_ENTRIES) break;
      if (!isRunning(transfer.entry.state)) this.transfers.delete(id);
    }
  }

  private notify(): void {
    this.options.onChange(this.entries);
  }
}

function isRunning(state: DownloadEntry["state"]): boolean {
  return state === "queued" || state === "preparing" || state === "downloading";
}

async function exists(filePath: string): Promise<boolean> {
  try {
    await stat(filePath);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ENOENT";
  }
}

function abortError(): Error {
  return Object.assign(new Error("aborted"), { name: "AbortError" });
}

function errorCode(error: unknown): string {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "ENOSPC") return "disk_full";
  if (code === "EACCES" || code === "EPERM" || code === "EROFS") return "not_writable";
  if (code === "not_found" || code === "name_conflict") return code;
  return "failed";
}

/** A file name that is safe on every desktop OS; the vault name is only a suggestion. */
export function safeFileName(value: string): string {
  let name = Array.from(value.normalize("NFC"))
    // biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are not allowed in file names
    .map((character) => (/[\u0000-\u001f\u007f/\\:*?"<>|]/u.test(character) ? "_" : character))
    .join("")
    .trim()
    .replace(/[. ]+$/u, "");
  if (name.startsWith(".")) name = `_${name.slice(1)}`;
  if (Array.from(name).length > MAX_NAME_LENGTH) {
    const extension = path.extname(name).slice(0, 20);
    name = `${Array.from(name.slice(0, name.length - extension.length))
      .slice(0, MAX_NAME_LENGTH - extension.length)
      .join("")}${extension}`;
  }
  if (!name || name === "_") return "download";
  if (WINDOWS_RESERVED_NAME.test(name)) return `_${name}`;
  return name;
}
