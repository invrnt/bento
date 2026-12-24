import { randomBytes } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import { type FileHandle, lstat, open, realpath } from "node:fs/promises";
import path from "node:path";
import type { RedactingLog } from "./redaction";
import { apiErrorCode, type SharedSpace, type SpaceDestination, type SpaceProblem, spaceProblem } from "./spaces";

export const MAX_SEND_TO_FILES = 2_000;
const MAX_PATH_LENGTH = 4_096;
const UPLOAD_CHUNK_BYTES = 1024 * 1024;

export type SendToRejection =
  | "invalid"
  | "missing"
  | "directory"
  | "symlink"
  | "not_regular"
  | "duplicate"
  | "too_many";

export interface SendToValidation {
  accepted: string[];
  rejected: Partial<Record<SendToRejection, number>>;
}

export interface SendToFileSystem {
  lstat(filePath: string): Promise<{ isFile(): boolean; isDirectory(): boolean; isSymbolicLink(): boolean }>;
  realpath(filePath: string): Promise<string>;
}

const defaultFileSystem: SendToFileSystem = { lstat, realpath };

/**
 * Accepts only regular files given by absolute path. Symbolic links (as the selected item) and
 * directories are rejected, duplicates collapse to their canonical path, and batches are capped.
 */
export async function validateSendToBatch(
  candidates: readonly unknown[],
  fs: SendToFileSystem = defaultFileSystem,
): Promise<SendToValidation> {
  const accepted: string[] = [];
  const seen = new Set<string>();
  const rejected: SendToValidation["rejected"] = {};
  const reject = (reason: SendToRejection): void => {
    rejected[reason] = (rejected[reason] ?? 0) + 1;
  };
  for (const candidate of candidates) {
    if (accepted.length >= MAX_SEND_TO_FILES) {
      reject("too_many");
      continue;
    }
    if (
      typeof candidate !== "string" ||
      candidate.length === 0 ||
      candidate.length > MAX_PATH_LENGTH ||
      candidate.includes("\0") ||
      !path.isAbsolute(candidate)
    ) {
      reject("invalid");
      continue;
    }
    const resolved = path.resolve(candidate);
    if (resolved === path.parse(resolved).root) {
      reject("directory");
      continue;
    }
    let info: Awaited<ReturnType<SendToFileSystem["lstat"]>>;
    try {
      info = await fs.lstat(resolved);
    } catch {
      reject("missing");
      continue;
    }
    if (info.isSymbolicLink()) {
      reject("symlink");
      continue;
    }
    if (info.isDirectory()) {
      reject("directory");
      continue;
    }
    if (!info.isFile()) {
      reject("not_regular");
      continue;
    }
    let canonical: string;
    try {
      canonical = await fs.realpath(resolved);
    } catch {
      reject("missing");
      continue;
    }
    if (seen.has(canonical)) {
      reject("duplicate");
      continue;
    }
    seen.add(canonical);
    accepted.push(canonical);
  }
  return { accepted, rejected };
}

/** WHATWG multipart/form-data filename escaping (what browsers send). */
export function multipartFilename(name: string): string {
  return name.normalize("NFC").replace(/\r/gu, "%0D").replace(/\n/gu, "%0A").replace(/"/gu, "%22");
}

export interface MultipartUpload {
  contentType: string;
  body: ReadableStream<Uint8Array>;
}

export function multipartFileUpload(
  filename: string,
  content: AsyncIterable<Uint8Array>,
  boundary = randomBoundary(),
  spaceId: string | null = null,
): MultipartUpload {
  if (!/^[A-Za-z0-9'()+_,\-./:=?]{1,70}$/u.test(boundary)) throw new TypeError("multipart boundary is invalid");
  const space = spaceId ? `--${boundary}\r\nContent-Disposition: form-data; name="space_id"\r\n\r\n${spaceId}\r\n` : "";
  const head = Buffer.from(
    `${space}--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${multipartFilename(filename)}"\r\n` +
      "Content-Type: application/octet-stream\r\n\r\n",
    "utf8",
  );
  const tail = Buffer.from(`\r\n--${boundary}--\r\n`, "utf8");
  async function* parts(): AsyncGenerator<Uint8Array> {
    yield head;
    for await (const chunk of content) yield chunk;
    yield tail;
  }
  return { contentType: `multipart/form-data; boundary=${boundary}`, body: streamFrom(parts()) };
}

function randomBoundary(): string {
  return `----BentoDesktop${randomBytes(16).toString("hex")}`;
}

function streamFrom(iterable: AsyncIterable<Uint8Array>): ReadableStream<Uint8Array> {
  const iterator = iterable[Symbol.asyncIterator]();
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await iterator.next();
        if (done) controller.close();
        else controller.enqueue(value);
      } catch (error) {
        controller.error(error);
      }
    },
    async cancel() {
      await iterator.return?.(undefined);
    },
  });
}

export interface UploadApiClient {
  apiFetch(pathname: string, init?: RequestInit): Promise<Response>;
}

export interface SendToSummary {
  added: number;
  failed: number;
  rejected: number;
  /** The shared space the files went to; absent for the personal space. */
  space?: SharedSpace;
  /** Why that space stopped taking them. */
  problem?: SpaceProblem;
}

export interface OpenedUpload {
  chunks: AsyncIterable<Uint8Array>;
  /** Idempotent; always called after the request settles. */
  close(): Promise<void>;
}

export interface SendToUploaderOptions {
  client: UploadApiClient;
  waitUntilReady: () => Promise<void>;
  onComplete: (summary: SendToSummary) => void;
  /** Asks where the files go; `null` cancels the batch. Without it they go to the personal space. */
  destination?: (count: number) => Promise<SpaceDestination | null>;
  log?: RedactingLog;
  fs?: SendToFileSystem;
  openForUpload?: (filePath: string) => Promise<OpenedUpload>;
  boundary?: () => string;
}

/** Uploads Send-to batches one file at a time through the authenticated loopback client. */
export class SendToUploader {
  private queue: Promise<unknown> = Promise.resolve();

  constructor(private readonly options: SendToUploaderOptions) {}

  enqueue(candidates: readonly unknown[]): Promise<SendToSummary> {
    const run = this.queue.then(() => this.process(candidates));
    this.queue = run.catch(() => undefined);
    return run;
  }

  private async process(candidates: readonly unknown[]): Promise<SendToSummary> {
    const validation = await validateSendToBatch(candidates, this.options.fs);
    const rejected = Object.values(validation.rejected).reduce((total, count) => total + (count ?? 0), 0);
    const summary: SendToSummary = { added: 0, failed: 0, rejected };
    if (rejected) this.options.log?.write("warn", "send-to items rejected", { reasons: validation.rejected });
    if (validation.accepted.length) {
      try {
        await this.options.waitUntilReady();
      } catch {
        summary.failed = validation.accepted.length;
        this.options.onComplete(summary);
        return summary;
      }
      let space: SharedSpace | null = null;
      if (this.options.destination) {
        try {
          const destination = await this.options.destination(validation.accepted.length);
          if (!destination) return { added: 0, failed: 0, rejected: 0 };
          space = destination.space;
        } catch {
          summary.failed = validation.accepted.length;
          this.options.onComplete(summary);
          return summary;
        }
      }
      if (space) summary.space = space;
      for (const filePath of validation.accepted) {
        const result = await this.uploadOne(filePath, space);
        if (result === "added") {
          summary.added += 1;
          continue;
        }
        summary.failed += 1;
        if (result === "failed") continue;
        // The space takes nothing more. The rest was meant for it, so it goes nowhere else.
        summary.problem = result;
        summary.failed = validation.accepted.length - summary.added;
        break;
      }
    }
    if (summary.added || summary.failed || summary.rejected) this.options.onComplete(summary);
    return summary;
  }

  private async uploadOne(filePath: string, space: SharedSpace | null): Promise<"added" | "failed" | SpaceProblem> {
    let opened: OpenedUpload | null = null;
    try {
      opened = await (this.options.openForUpload ?? openRegularFile)(filePath);
      const upload = multipartFileUpload(
        path.basename(filePath),
        opened.chunks,
        this.options.boundary?.(),
        space?.id ?? null,
      );
      const response = await this.options.client.apiFetch("/api/assets/upload", {
        method: "POST",
        headers: { "Content-Type": upload.contentType },
        body: upload.body,
        // Node fetch requires half duplex for streaming request bodies.
        duplex: "half",
      } as RequestInit);
      if (response.ok) {
        await response.body?.cancel().catch(() => undefined);
        return "added";
      }
      this.options.log?.write("warn", "send-to upload rejected", { status: response.status });
      const code = apiErrorCode(await response.json().catch(() => null));
      return (space && spaceProblem(code)) || "failed";
    } catch (error) {
      this.options.log?.write("warn", "send-to upload failed", {
        code: (error as NodeJS.ErrnoException).code ?? "upload_failed",
      });
      return "failed";
    } finally {
      await opened?.close().catch(() => undefined);
    }
  }
}

/** Opens without following a final symlink (where supported) and re-checks the handle is a regular file. */
export async function openRegularFile(filePath: string): Promise<OpenedUpload> {
  const noFollow = fsConstants.O_NOFOLLOW ?? 0;
  if (!noFollow && (await lstat(filePath)).isSymbolicLink())
    throw Object.assign(new Error("symlink"), { code: "ELOOP" });
  const handle = await open(filePath, fsConstants.O_RDONLY | noFollow);
  try {
    if (!(await handle.stat()).isFile()) throw Object.assign(new Error("not a regular file"), { code: "EINVAL" });
  } catch (error) {
    await handle.close().catch(() => undefined);
    throw error;
  }
  let closed: Promise<void> | null = null;
  return {
    chunks: readHandle(handle),
    close: () => (closed ??= handle.close().catch(() => undefined)),
  };
}

async function* readHandle(handle: FileHandle): AsyncGenerator<Uint8Array> {
  const buffer = Buffer.allocUnsafe(UPLOAD_CHUNK_BYTES);
  while (true) {
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, null);
    if (bytesRead === 0) break;
    yield Buffer.from(buffer.subarray(0, bytesRead));
  }
}
