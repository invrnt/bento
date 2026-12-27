import { DurableObject } from "cloudflare:workers";

import { logEvent } from "./log";
import {
  bearer,
  DEVICE_ID_PATTERN,
  MAX_DEVICES_PER_BUCKET,
  MAX_LIVE_REQUESTS,
  type MailboxRequest,
  parsePush,
  parseSealed,
  REGISTRATION_TTL_MS,
  REQUEST_LIMIT,
  REQUEST_TTL_MS,
  REQUEST_WINDOW_MS,
  type Registration,
} from "./mailbox-protocol";
import { b64url, sendWake } from "./push";

const DEVICE_PREFIX = "dev:";
const REQUEST_PREFIX = "req:";
const WINDOW_KEY = "window";

interface RequestWindow {
  started_at: number;
  count: number;
}

/**
 * One mailbox per 16-bit bucket of phone-number hashes. Devices register a push address in the
 * buckets of their account's number; a new device drops a sealed request that only devices that
 * know the full number can open. The relay sees only the bucket, which many people share.
 *
 * Stored: registrations (secret hash, push address, expiry ≤ 30 days after the last renewal) and
 * sealed requests (≤ 10 minutes). Nothing else, and no client address.
 */
export class PhoneMailbox extends DurableObject<Env> {
  override async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const now = Date.now();
    this.sweep(now);
    let response: Response;
    if (url.pathname === "/requests") {
      response =
        request.method === "POST"
          ? await this.postRequest(request, now)
          : request.method === "GET"
            ? this.listRequests(now)
            : json(405, { type: "error", code: "method_not_allowed" });
    } else {
      const device = /^\/devices\/([^/]+)$/.exec(url.pathname)?.[1];
      if (device === undefined || !DEVICE_ID_PATTERN.test(device)) {
        response = json(404, { type: "error", code: "not_found" });
      } else if (request.method === "PUT") {
        response = await this.register(device, request, now);
      } else if (request.method === "DELETE") {
        response = await this.unregister(device, request);
      } else {
        response = json(405, { type: "error", code: "method_not_allowed" });
      }
    }
    await this.scheduleAlarm();
    return response;
  }

  override async alarm(): Promise<void> {
    this.sweep(Date.now());
    await this.scheduleAlarm();
  }

  private async register(device: string, request: Request, now: number): Promise<Response> {
    const secret = bearer(request.headers.get("Authorization"));
    if (secret === null) {
      return json(401, { type: "error", code: "unauthorized" });
    }
    const parsed = parsePush(await readJson(request));
    if (parsed === null) {
      return json(400, { type: "error", code: "invalid_body" });
    }
    const hash = await sha256(secret);
    const existing = this.ctx.storage.kv.get<Registration>(DEVICE_PREFIX + device);
    if (existing !== undefined && existing.secret_hash !== hash) {
      return json(403, { type: "error", code: "forbidden" });
    }
    if (existing === undefined && this.count(DEVICE_PREFIX) >= MAX_DEVICES_PER_BUCKET) {
      logEvent("mailbox_full");
      return json(507, { type: "error", code: "mailbox_full" });
    }
    const registration: Registration = {
      secret_hash: hash,
      push: parsed.push,
      expires_at: now + REGISTRATION_TTL_MS,
    };
    this.ctx.storage.kv.put(DEVICE_PREFIX + device, registration);
    if (existing === undefined) {
      logEvent("mailbox_registered");
    }
    return json(200, { expires_at: new Date(registration.expires_at).toISOString() });
  }

  private async unregister(device: string, request: Request): Promise<Response> {
    const secret = bearer(request.headers.get("Authorization"));
    if (secret === null) {
      return json(401, { type: "error", code: "unauthorized" });
    }
    const existing = this.ctx.storage.kv.get<Registration>(DEVICE_PREFIX + device);
    if (existing !== undefined) {
      if (existing.secret_hash !== (await sha256(secret))) {
        return json(403, { type: "error", code: "forbidden" });
      }
      this.ctx.storage.kv.delete(DEVICE_PREFIX + device);
    }
    return new Response(null, { status: 204, headers: { "Cache-Control": "no-store" } });
  }

  private async postRequest(request: Request, now: number): Promise<Response> {
    const sealed = parseSealed(await readJson(request));
    if (sealed === null) {
      return json(400, { type: "error", code: "invalid_body" });
    }
    if (!this.countRequest(now) || this.count(REQUEST_PREFIX) >= MAX_LIVE_REQUESTS) {
      logEvent("rate_limited");
      return json(429, { type: "error", code: "rate_limited" }, { "Retry-After": "600" });
    }
    const id = `req_${b64url(crypto.getRandomValues(new Uint8Array(12)))}`;
    const entry: MailboxRequest = { id, sealed, created_at: now, expires_at: now + REQUEST_TTL_MS };
    this.ctx.storage.kv.put(REQUEST_PREFIX + id, entry);
    const targets = [...this.ctx.storage.kv.list<Registration>({ prefix: DEVICE_PREFIX })].filter(
      ([, registration]) => registration.push !== null && registration.expires_at > now,
    );
    this.ctx.waitUntil(this.wake(targets));
    logEvent("mailbox_request", { pushes: targets.length });
    return json(201, { id, expires_at: new Date(entry.expires_at).toISOString() });
  }

  private listRequests(now: number): Response {
    const items = [...this.ctx.storage.kv.list<MailboxRequest>({ prefix: REQUEST_PREFIX })]
      .map(([, entry]) => entry)
      .filter((entry) => entry.expires_at > now)
      .sort((a, b) => a.created_at - b.created_at)
      .map((entry) => ({
        id: entry.id,
        sealed: entry.sealed,
        created_at: new Date(entry.created_at).toISOString(),
        expires_at: new Date(entry.expires_at).toISOString(),
      }));
    return json(200, { items });
  }

  private async wake(targets: Array<[string, Registration]>): Promise<void> {
    const outcomes = await Promise.all(
      targets.map(async ([key, registration]) => {
        const outcome = await sendWake(registration.push!, this.env);
        if (outcome === "gone") {
          this.ctx.storage.kv.delete(key);
        }
        return outcome;
      }),
    );
    const failed = outcomes.filter((outcome) => outcome === "failed" || outcome === "gone").length;
    if (failed > 0) {
      logEvent("push_failed", { pushes: failed });
    }
  }

  /** Fixed-window budget of requests per bucket; true while there is room for one more. */
  private countRequest(now: number): boolean {
    let window = this.ctx.storage.kv.get<RequestWindow>(WINDOW_KEY);
    if (window === undefined || now - window.started_at >= REQUEST_WINDOW_MS) {
      window = { started_at: now, count: 0 };
    }
    if (window.count >= REQUEST_LIMIT) {
      return false;
    }
    window.count += 1;
    this.ctx.storage.kv.put(WINDOW_KEY, window);
    return true;
  }

  private count(prefix: string): number {
    let total = 0;
    for (const _ of this.ctx.storage.kv.list({ prefix })) {
      total += 1;
    }
    return total;
  }

  /** Deletes expired registrations, requests and request windows. */
  private sweep(now: number): void {
    for (const [key, value] of this.ctx.storage.kv.list<{ expires_at: number }>({ prefix: DEVICE_PREFIX })) {
      if (value.expires_at <= now) {
        this.ctx.storage.kv.delete(key);
      }
    }
    for (const [key, value] of this.ctx.storage.kv.list<{ expires_at: number }>({ prefix: REQUEST_PREFIX })) {
      if (value.expires_at <= now) {
        this.ctx.storage.kv.delete(key);
      }
    }
    const window = this.ctx.storage.kv.get<RequestWindow>(WINDOW_KEY);
    if (window !== undefined && now - window.started_at >= REQUEST_WINDOW_MS) {
      this.ctx.storage.kv.delete(WINDOW_KEY);
    }
  }

  /** Wakes at the next expiry, or clears all storage once nothing is left. */
  private async scheduleAlarm(): Promise<void> {
    let next = Number.POSITIVE_INFINITY;
    for (const [, value] of this.ctx.storage.kv.list<{ expires_at: number }>({ prefix: DEVICE_PREFIX })) {
      next = Math.min(next, value.expires_at);
    }
    for (const [, value] of this.ctx.storage.kv.list<{ expires_at: number }>({ prefix: REQUEST_PREFIX })) {
      next = Math.min(next, value.expires_at);
    }
    const window = this.ctx.storage.kv.get<RequestWindow>(WINDOW_KEY);
    if (window !== undefined) {
      next = Math.min(next, window.started_at + REQUEST_WINDOW_MS);
    }
    if (next === Number.POSITIVE_INFINITY) {
      await this.ctx.storage.deleteAlarm();
      await this.ctx.storage.deleteAll();
      return;
    }
    await this.ctx.storage.setAlarm(next);
  }
}

async function readJson(request: Request): Promise<unknown> {
  const text = await request.text();
  if (text.length > 8192) {
    return null;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return null;
  }
}

async function sha256(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return b64url(new Uint8Array(digest));
}

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return Response.json(body, { status, headers: { "Cache-Control": "no-store", ...headers } });
}
