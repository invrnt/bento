import { version } from "../package.json";
import { rateLimitSubject } from "./client-address";
import { logEvent } from "./log";
import { BUCKET_PATTERN } from "./mailbox-protocol";
import { defaultMode, isMode, isRole, type Mode, NAMEPLATE_PATTERN, type Role } from "./protocol";

export { PhoneMailbox } from "./mailbox";
export { PairingRoom } from "./room";

const ROOM_PATH = /^\/v1\/rooms\/([^/]+)$/;
const MAILBOX_PATH = /^\/v1\/mailboxes\/([^/]+)(\/requests|\/devices\/[^/]+)$/;
const RATE_LIMIT_SALT = "bento-relay/rate-limit/v1:";
const textEncoder = new TextEncoder();

export default {
  async fetch(request, env): Promise<Response> {
    const url = new URL(request.url);

    if (url.pathname === "/v1/health") {
      if (request.method !== "GET") {
        return jsonResponse(405, { type: "error", code: "method_not_allowed" }, { Allow: "GET" });
      }
      return jsonResponse(200, { ok: true, version });
    }

    const mailbox = MAILBOX_PATH.exec(url.pathname);
    if (mailbox !== null) {
      return routeMailbox(request, env, mailbox[1] ?? "", mailbox[2] ?? "");
    }

    const nameplate = ROOM_PATH.exec(url.pathname)?.[1];
    if (nameplate === undefined || !NAMEPLATE_PATTERN.test(nameplate)) {
      return jsonResponse(404, { type: "error", code: "not_found" });
    }

    if (request.method !== "GET" || request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return jsonResponse(426, { type: "error", code: "upgrade_required" }, { Upgrade: "websocket" });
    }

    const roles = url.searchParams.getAll("role");
    const role = roles.length === 1 ? (roles[0] ?? null) : null;
    if (!isRole(role)) {
      return jsonResponse(400, { type: "error", code: "invalid_role" });
    }
    const mode = parseMode(url.searchParams.getAll("mode"), role);
    if (mode === null) {
      return jsonResponse(400, { type: "error", code: "invalid_mode" });
    }

    const { success } = await env.ROOM_CONNECT_LIMITER.limit({ key: await clientKey(request) });
    if (!success) {
      logEvent("rate_limited");
      return jsonResponse(429, { type: "error", code: "rate_limited" }, { "Retry-After": "60" });
    }

    // Only the role and mode cross into the Durable Object: no client headers or IP.
    const room = env.PAIRING_ROOM.get(env.PAIRING_ROOM.idFromName(`room:${nameplate}`));
    return room.fetch(`https://pairing-room/connect?role=${role}&mode=${mode}`, {
      headers: { Upgrade: "websocket" },
    });
  },
} satisfies ExportedHandler<Env>;

async function routeMailbox(request: Request, env: Env, bucket: string, rest: string): Promise<Response> {
  if (!BUCKET_PATTERN.test(bucket)) {
    return jsonResponse(404, { type: "error", code: "not_found" });
  }
  const { success } = await env.MAILBOX_LIMITER.limit({ key: await clientKey(request) });
  if (!success) {
    logEvent("rate_limited");
    return jsonResponse(429, { type: "error", code: "rate_limited" }, { "Retry-After": "60" });
  }
  // Only the method, path, body and Authorization header cross into the Durable Object: no IP.
  const headers = new Headers({ "Content-Type": "application/json" });
  const authorization = request.headers.get("Authorization");
  if (authorization !== null) {
    headers.set("Authorization", authorization);
  }
  const box = env.PHONE_MAILBOX.get(env.PHONE_MAILBOX.idFromName(`mailbox:${bucket}`));
  return box.fetch(`https://phone-mailbox${rest}`, {
    method: request.method,
    headers,
    body: request.method === "PUT" || request.method === "POST" ? await request.text() : null,
  });
}

/** Absent → the role's default mode; exactly one valid value → that mode; anything else → null. */
function parseMode(values: string[], role: Role): Mode | null {
  if (values.length === 0) {
    return defaultMode(role);
  }
  const value = values.length === 1 ? (values[0] ?? null) : null;
  return isMode(value) ? value : null;
}

/**
 * Salted SHA-256 of the client's rate-limit subject (IPv4 address or IPv6 /64). Used only as the
 * rate-limit key; never stored or logged.
 */
async function clientKey(request: Request): Promise<string> {
  const subject = rateLimitSubject(request.headers.get("CF-Connecting-IP"));
  const digest = await crypto.subtle.digest("SHA-256", textEncoder.encode(RATE_LIMIT_SALT + subject));
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function jsonResponse(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return Response.json(body, {
    status,
    headers: { "Cache-Control": "no-store", ...headers },
  });
}
