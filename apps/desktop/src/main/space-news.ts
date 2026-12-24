import type { Scheduler } from "./activity";
import { LineSplitter } from "./line-splitter";
import type { RedactingLog } from "./redaction";
import type { UploadApiClient } from "./send-to";
import { displayName, type SharedSpace, type SpacesClient } from "./spaces";

/** A burst of changes (a long upload or download) is read once. */
const GATHER_MS = 3_000;
const MIN_RETRY_MS = 3_000;
const MAX_RETRY_MS = 60_000;
/** A stream that lived this long was healthy: the next one starts over with the shortest wait. */
const HEALTHY_STREAM_MS = 60_000;
/** The engine's largest page, and the most entries one `ack` takes. */
const MAX_ENTRIES = 200;
const ENTRY_ID = /^[A-Za-z0-9._:-]{1,150}$/u;

/** One entry the engine asks to announce. `count` and `lastAt` go back to it exactly as they came. */
export interface SpaceNews {
  id: string;
  count: number;
  lastAt: string;
  person: string | null;
}

/** The entries of `GET /api/spaces/{id}/events` with `notify: true`. The engine alone decides which. */
export function parseDueNews(value: unknown): SpaceNews[] {
  const items = (value as { items?: unknown } | null)?.items;
  if (!Array.isArray(items)) return [];
  const due: SpaceNews[] = [];
  for (const candidate of items.slice(0, MAX_ENTRIES)) {
    if (!candidate || typeof candidate !== "object") continue;
    const item = candidate as Record<string, unknown>;
    if (item.notify !== true || item.kind !== "added") continue;
    if (typeof item.id !== "string" || !ENTRY_ID.test(item.id)) continue;
    if (typeof item.count !== "number" || !Number.isSafeInteger(item.count) || item.count < 1) continue;
    if (typeof item.last_at !== "string" || item.last_at.length > 64) continue;
    due.push({
      id: item.id,
      count: item.count,
      lastAt: item.last_at,
      person: displayName((item.user as { name?: unknown } | null | undefined)?.name),
    });
  }
  return due;
}

export interface SpaceNewsOptions {
  client: UploadApiClient;
  spaces: Pick<SpacesClient, "list" | "enabled">;
  /** Posts one system notification; resolves `false` when it cannot, and then the entry is not acknowledged. */
  announce: (space: SharedSpace, news: SpaceNews) => Promise<boolean>;
  log?: RedactingLog;
  schedule?: Scheduler;
  now?: () => number;
}

/**
 * Announces what other people add to the shared spaces, once per device: it follows `GET /api/events`, reads the
 * news of each active space when something changed, posts what the engine marked and acknowledges it. While shared
 * spaces are off it makes one request per engine start and stops there.
 */
export class SpaceNewsMonitor {
  private session: AbortController | null = null;
  private active: SharedSpace[] = [];
  /** `active` must be read again. */
  private stale = true;
  private cancelRefresh: (() => void) | null = null;
  private refreshing: Promise<void> = Promise.resolve();
  private readonly schedule: Scheduler;
  private readonly now: () => number;

  constructor(private readonly options: SpaceNewsOptions) {
    this.now = options.now ?? Date.now;
    this.schedule =
      options.schedule ??
      ((callback, delayMs) => {
        const timer = setTimeout(callback, delayMs);
        return () => clearTimeout(timer);
      });
  }

  /** The engine is ready. No-op while already following it. */
  start(): void {
    if (this.session) return;
    const session = new AbortController();
    this.session = session;
    this.stale = true;
    void this.run(session.signal);
  }

  /** The engine went away or the system sleeps. */
  stop(): void {
    this.session?.abort();
    this.session = null;
    this.cancelRefresh?.();
    this.cancelRefresh = null;
  }

  private async run(signal: AbortSignal): Promise<void> {
    let delay = MIN_RETRY_MS;
    let enabled = false;
    while (!signal.aborted) {
      const startedAt = this.now();
      try {
        enabled ||= await this.options.spaces.enabled(signal);
        if (!enabled) return;
        await this.follow(signal);
      } catch {
        // The engine is restarting or busy: wait and connect again.
      }
      if (signal.aborted) return;
      if (this.now() - startedAt >= HEALTHY_STREAM_MS) delay = MIN_RETRY_MS;
      await this.pause(delay, signal);
      delay = Math.min(delay * 2, MAX_RETRY_MS);
    }
  }

  /** Reads one event stream until it ends. */
  private async follow(signal: AbortSignal): Promise<void> {
    const response = await this.options.client.apiFetch("/api/events?topics=library,spaces", { signal });
    if (!response.ok || !response.body) {
      await response.body?.cancel().catch(() => undefined);
      throw new Error("event stream unavailable");
    }
    const lines = new LineSplitter((line) => {
      // `ready` opens every stream; what happened between two streams is not replayed.
      if (line === "event: ready") this.changed(["spaces"], signal);
      else if (line.startsWith("data:")) this.changed(topicsOf(line.slice(5)), signal);
    });
    const decoder = new TextDecoder();
    const reader = response.body.getReader();
    while (true) {
      const { done, value } = await reader.read();
      if (done) return;
      lines.push(decoder.decode(value, { stream: true }));
    }
  }

  private changed(topics: readonly string[], signal: AbortSignal): void {
    if (signal.aborted) return;
    if (topics.includes("spaces")) this.stale = true;
    // The personal library changes all the time; without an active shared space that is no news.
    else if (!topics.includes("library") || (!this.stale && !this.active.length)) return;
    this.cancelRefresh ??= this.schedule(() => {
      this.cancelRefresh = null;
      this.refreshing = this.refreshing.then(() => this.refresh(signal)).catch(() => undefined);
    }, GATHER_MS);
  }

  private async refresh(signal: AbortSignal): Promise<void> {
    if (signal.aborted) return;
    if (this.stale) {
      // Cleared first: a change that arrives meanwhile asks for another read.
      this.stale = false;
      const spaces = await this.options.spaces.list(signal);
      if (!spaces) this.stale = true;
      if (!spaces || signal.aborted) return;
      this.active = spaces.filter((space) => space.state === "active");
    }
    for (const space of this.active) {
      if (signal.aborted) return;
      await this.announceNews(space, signal);
    }
  }

  private async announceNews(space: SharedSpace, signal: AbortSignal): Promise<void> {
    const pathname = `/api/spaces/${space.id}/events`;
    try {
      const response = await this.options.client.apiFetch(`${pathname}?limit=${MAX_ENTRIES}`, { signal });
      if (!response.ok) {
        await response.body?.cancel().catch(() => undefined);
        return;
      }
      const due = parseDueNews(await response.json());
      const announced: SpaceNews[] = [];
      for (const news of due) {
        if (signal.aborted) break;
        if (await this.options.announce(space, news)) announced.push(news);
      }
      if (!announced.length) return;
      const ack = await this.options.client.apiFetch(`${pathname}/ack`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          mark: "notified",
          items: announced.map(({ id, count, lastAt }) => ({ id, count, last_at: lastAt })),
        }),
      });
      await ack.body?.cancel().catch(() => undefined);
      if (!ack.ok) this.options.log?.write("warn", "space news not acknowledged", { status: ack.status });
    } catch (error) {
      if (!signal.aborted)
        this.options.log?.write("warn", "space news request failed", {
          code: (error as NodeJS.ErrnoException).code ?? "request_failed",
        });
    }
  }

  private pause(delayMs: number, signal: AbortSignal): Promise<void> {
    return new Promise((resolve) => {
      const done = (): void => {
        cancel();
        signal.removeEventListener("abort", done);
        resolve();
      };
      const cancel = this.schedule(done, delayMs);
      signal.addEventListener("abort", done, { once: true });
    });
  }
}

function topicsOf(data: string): string[] {
  try {
    const topics = (JSON.parse(data) as { topics?: unknown } | null)?.topics;
    return Array.isArray(topics) ? topics.filter((topic): topic is string => typeof topic === "string") : [];
  } catch {
    return [];
  }
}
