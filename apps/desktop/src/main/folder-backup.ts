import { realpath, stat } from "node:fs/promises";
import path from "node:path";
import type { Scheduler } from "./activity";
import type { RedactingLog } from "./redaction";
import type { UploadApiClient } from "./send-to";

/** Folders one "Back up with Bento" hand-off may carry; more are dropped. */
export const MAX_BACKUP_FOLDERS = 32;
const MAX_PATH_LENGTH = 4_096;
/** Explorer starts one process per selected folder: gather a burst into one question. */
const GATHER_MS = 400;

export type FolderBackupFailure =
  | "invalid"
  | "missing"
  | "not_directory"
  | "root"
  | "unreadable"
  | "duplicate"
  | "overlap"
  | "data_dir"
  | "not_ready"
  | "failed";

export interface FolderBackupSummary {
  added: string[];
  failed: { path: string; reason: FolderBackupFailure }[];
}

export interface FolderBackupFileSystem {
  realpath(folder: string): Promise<string>;
  stat(folder: string): Promise<{ isDirectory(): boolean }>;
}

export interface FolderBackupOptions {
  client: UploadApiClient;
  waitUntilReady: () => Promise<void>;
  /** Asks the person; nothing is backed up unless this resolves `true`. */
  confirm: (folders: string[]) => Promise<boolean>;
  onComplete: (summary: FolderBackupSummary) => void;
  log?: RedactingLog;
  fs?: FolderBackupFileSystem;
  schedule?: Scheduler;
  gatherMs?: number;
}

const defaultFileSystem: FolderBackupFileSystem = { realpath, stat };

/** Canonical, de-duplicated folders; the engine still checks overlaps, its data dir and readability. */
export async function validateBackupFolders(
  candidates: readonly unknown[],
  fs: FolderBackupFileSystem = defaultFileSystem,
): Promise<{ accepted: string[]; failed: FolderBackupSummary["failed"] }> {
  const accepted: string[] = [];
  const failed: FolderBackupSummary["failed"] = [];
  for (const candidate of candidates.slice(0, MAX_BACKUP_FOLDERS)) {
    if (
      typeof candidate !== "string" ||
      candidate.length === 0 ||
      candidate.length > MAX_PATH_LENGTH ||
      candidate.includes("\0") ||
      !path.isAbsolute(candidate)
    ) {
      failed.push({ path: typeof candidate === "string" ? candidate.slice(0, 200) : "", reason: "invalid" });
      continue;
    }
    let canonical: string;
    try {
      canonical = await fs.realpath(path.resolve(candidate));
      if (!(await fs.stat(canonical)).isDirectory()) {
        failed.push({ path: candidate, reason: "not_directory" });
        continue;
      }
    } catch {
      failed.push({ path: candidate, reason: "missing" });
      continue;
    }
    if (canonical === path.parse(canonical).root) {
      failed.push({ path: candidate, reason: "root" });
      continue;
    }
    if (!accepted.includes(canonical)) accepted.push(canonical);
  }
  return { accepted, failed };
}

/** Maps a rejected `POST /api/backup/sources` (`backup_source_invalid` + `details.reason`) to a failure. */
export function backupFailureReason(body: unknown): FolderBackupFailure {
  const error = (body as { error?: unknown } | null)?.error ?? body;
  const details = (error as { details?: { reason?: unknown } } | null)?.details;
  const reason = String(details?.reason ?? (error as { code?: unknown } | null)?.code ?? "").toLowerCase();
  if (reason === "duplicate") return "duplicate";
  if (reason === "overlap") return "overlap";
  if (reason === "inside_data_dir") return "data_dir";
  if (reason === "filesystem_root") return "root";
  if (reason === "not_readable") return "unreadable";
  if (reason === "not_found") return "missing";
  if (reason === "not_directory") return "not_directory";
  return "failed";
}

/**
 * Handles the file manager's "Back up with Bento": gathers the folders, asks once, then adds each as a
 * backup source through the authenticated loopback client. Hand-offs run one at a time.
 */
export class FolderBackupController {
  private queue: Promise<unknown> = Promise.resolve();
  private gathered: string[] = [];
  private cancelGather: (() => void) | null = null;
  private readonly schedule: Scheduler;

  constructor(private readonly options: FolderBackupOptions) {
    this.schedule =
      options.schedule ??
      ((callback, delayMs) => {
        const timer = setTimeout(callback, delayMs);
        return () => clearTimeout(timer);
      });
  }

  /** Collects folders for a moment, then asks about all of them at once. */
  request(folders: readonly string[]): void {
    for (const folder of folders) {
      if (this.gathered.length < MAX_BACKUP_FOLDERS && !this.gathered.includes(folder)) this.gathered.push(folder);
    }
    this.cancelGather?.();
    this.cancelGather = this.schedule(() => {
      this.cancelGather = null;
      const batch = this.gathered;
      this.gathered = [];
      void this.enqueue(batch);
    }, this.options.gatherMs ?? GATHER_MS);
  }

  enqueue(folders: readonly unknown[]): Promise<FolderBackupSummary | null> {
    const run = this.queue.then(() => this.process(folders));
    this.queue = run.catch(() => undefined);
    return run;
  }

  /** Resolves `null` when the person declined (or nothing was asked). */
  private async process(folders: readonly unknown[]): Promise<FolderBackupSummary | null> {
    const validation = await validateBackupFolders(folders, this.options.fs);
    const summary: FolderBackupSummary = { added: [], failed: [...validation.failed] };
    if (validation.failed.length)
      this.options.log?.write("warn", "backup folders rejected", { count: validation.failed.length });
    if (validation.accepted.length) {
      let confirmed = false;
      try {
        confirmed = await this.options.confirm(validation.accepted);
      } catch {
        confirmed = false;
      }
      if (!confirmed) return null;
      try {
        await this.options.waitUntilReady();
        for (const folder of validation.accepted) {
          const reason = await this.addOne(folder);
          if (reason) summary.failed.push({ path: folder, reason });
          else summary.added.push(folder);
        }
      } catch {
        for (const folder of validation.accepted) summary.failed.push({ path: folder, reason: "not_ready" });
      }
    }
    if (summary.added.length || summary.failed.length) this.options.onComplete(summary);
    return summary;
  }

  private async addOne(folder: string): Promise<FolderBackupFailure | null> {
    try {
      const response = await this.options.client.apiFetch("/api/backup/sources", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ path: folder, label: path.basename(folder) || folder }),
      });
      if (response.ok) {
        await response.body?.cancel().catch(() => undefined);
        return null;
      }
      const body = await response.json().catch(() => null);
      const reason = backupFailureReason(body);
      this.options.log?.write("warn", "backup folder rejected", { status: response.status, reason });
      return reason;
    } catch (error) {
      this.options.log?.write("warn", "backup folder request failed", {
        code: (error as NodeJS.ErrnoException).code ?? "request_failed",
      });
      return "failed";
    }
  }
}
