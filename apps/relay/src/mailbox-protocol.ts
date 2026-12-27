// Wire contract: docs/api/pairing-relay-contract.md § Phone mailboxes

/** First 16 bits of the phone-number hash, as 4 lower-case hex digits. Shared by many people. */
export const BUCKET_PATTERN = /^[0-9a-f]{4}$/;
/** Random id a device picks for its registration (128 bits or more, base64url). */
export const DEVICE_ID_PATTERN = /^[A-Za-z0-9_-]{22,64}$/;
/** Bearer secret that owns a registration; only its SHA-256 is stored. */
export const SECRET_PATTERN = /^[A-Za-z0-9_-]{22,128}$/;
const SEALED_PATTERN = /^[A-Za-z0-9_-]+$/;

export const REGISTRATION_TTL_MS = 30 * 24 * 60 * 60 * 1000;
export const REQUEST_TTL_MS = 10 * 60 * 1000;
export const MAX_SEALED_CHARS = 2048;
export const MAX_DEVICES_PER_BUCKET = 512;
export const MAX_LIVE_REQUESTS = 16;
/** Requests one bucket accepts per window, across all clients. */
export const REQUEST_LIMIT = 6;
export const REQUEST_WINDOW_MS = 10 * 60 * 1000;
export const MAX_PUSH_TOKEN_CHARS = 4096;
export const MAX_ENDPOINT_CHARS = 1024;

export type PushTarget =
  | { type: "fcm"; token: string }
  | { type: "webpush"; endpoint: string; p256dh: string; auth: string };

export interface Registration {
  secret_hash: string;
  push: PushTarget | null;
  expires_at: number;
}

export interface MailboxRequest {
  id: string;
  sealed: string;
  created_at: number;
  expires_at: number;
}

const B64URL = /^[A-Za-z0-9_-]+$/;

/** Parses `{push: null | {...}}`; null for anything malformed. */
export function parsePush(body: unknown): { push: PushTarget | null } | null {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return null;
  }
  const push = (body as { push?: unknown }).push;
  if (push === null || push === undefined) {
    return { push: null };
  }
  if (typeof push !== "object" || Array.isArray(push)) {
    return null;
  }
  const target = push as Record<string, unknown>;
  if (target.type === "fcm") {
    const token = target.token;
    if (typeof token !== "string" || token.length === 0 || token.length > MAX_PUSH_TOKEN_CHARS) {
      return null;
    }
    return { push: { type: "fcm", token } };
  }
  if (target.type === "webpush") {
    const { endpoint, p256dh, auth } = target;
    if (
      typeof endpoint !== "string" ||
      endpoint.length > MAX_ENDPOINT_CHARS ||
      !isHttpsUrl(endpoint) ||
      typeof p256dh !== "string" ||
      !B64URL.test(p256dh) ||
      p256dh.length > 128 ||
      typeof auth !== "string" ||
      !B64URL.test(auth) ||
      auth.length > 64
    ) {
      return null;
    }
    return { push: { type: "webpush", endpoint, p256dh, auth } };
  }
  return null;
}

export function parseSealed(body: unknown): string | null {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return null;
  }
  const sealed = (body as { sealed?: unknown }).sealed;
  if (typeof sealed !== "string" || sealed.length < 16 || sealed.length > MAX_SEALED_CHARS) {
    return null;
  }
  return SEALED_PATTERN.test(sealed) ? sealed : null;
}

function isHttpsUrl(value: string): boolean {
  try {
    const url = new URL(value);
    return url.protocol === "https:" && url.username === "" && url.password === "";
  } catch {
    return false;
  }
}

/** `Authorization: Bearer <secret>` → secret, or null. */
export function bearer(header: string | null): string | null {
  const match = /^Bearer ([A-Za-z0-9_-]+)$/.exec(header ?? "");
  const secret = match?.[1] ?? null;
  return secret !== null && SECRET_PATTERN.test(secret) ? secret : null;
}
