import { afterEach, describe, expect, it, vi } from "vitest";

import { b64url, b64urlDecode, encryptWebPush } from "../src/push";
import { randomIp, relayFetch } from "./helpers";

let counter = 0;
/** A bucket not used before in this file (storage is isolated per file). */
function freshBucket(): string {
  counter += 1;
  return counter.toString(16).padStart(4, "0");
}

function randomId(): string {
  return b64url(crypto.getRandomValues(new Uint8Array(16)));
}

function call(path: string, init: RequestInit & { ip?: string } = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("CF-Connecting-IP", init.ip ?? randomIp());
  return relayFetch(path, { ...init, headers });
}

function register(bucket: string, device: string, secret: string, push: unknown = null): Promise<Response> {
  return call(`/v1/mailboxes/${bucket}/devices/${device}`, {
    method: "PUT",
    headers: { Authorization: `Bearer ${secret}` },
    body: JSON.stringify({ push }),
  });
}

function post(bucket: string, sealed = "A".repeat(64)): Promise<Response> {
  return call(`/v1/mailboxes/${bucket}/requests`, { method: "POST", body: JSON.stringify({ sealed }) });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("phone mailboxes", () => {
  it("stores sealed requests for ten minutes and lists them", async () => {
    const bucket = freshBucket();
    const created = await post(bucket, "c2VhbGVkLXJlcXVlc3QtYm9keQ");
    expect(created.status).toBe(201);
    const { id } = (await created.json()) as { id: string };
    expect(id).toMatch(/^req_/);

    const listed = await call(`/v1/mailboxes/${bucket}/requests`);
    expect(listed.status).toBe(200);
    expect(listed.headers.get("Cache-Control")).toBe("no-store");
    const body = (await listed.json()) as { items: Array<Record<string, string>> };
    expect(body.items).toHaveLength(1);
    expect(body.items[0]).toMatchObject({ id, sealed: "c2VhbGVkLXJlcXVlc3QtYm9keQ" });
    const age = Date.parse(body.items[0]!.expires_at!) - Date.parse(body.items[0]!.created_at!);
    expect(age).toBe(10 * 60 * 1000);
  });

  it("refuses malformed buckets, bodies and methods", async () => {
    expect((await call("/v1/mailboxes/ABCD/requests")).status).toBe(404);
    expect((await call("/v1/mailboxes/12345/requests")).status).toBe(404);
    const bucket = freshBucket();
    expect((await post(bucket, "short")).status).toBe(400);
    expect((await post(bucket, "not base64url!".repeat(4))).status).toBe(400);
    expect((await post(bucket, "A".repeat(2049))).status).toBe(400);
    expect((await call(`/v1/mailboxes/${bucket}/requests`, { method: "DELETE" })).status).toBe(405);
    expect((await call(`/v1/mailboxes/${bucket}/devices/short`, { method: "PUT" })).status).toBe(404);
  });

  it("limits requests per bucket", async () => {
    const bucket = freshBucket();
    for (let i = 0; i < 6; i += 1) {
      expect((await post(bucket)).status).toBe(201);
    }
    const limited = await post(bucket);
    expect(limited.status).toBe(429);
    expect(limited.headers.get("Retry-After")).toBe("600");
    // Another bucket is unaffected.
    expect((await post(freshBucket())).status).toBe(201);
  });

  it("only the secret that created a registration can change or delete it", async () => {
    const bucket = freshBucket();
    const device = randomId();
    const secret = randomId();
    expect((await register(bucket, device, secret)).status).toBe(200);
    expect((await register(bucket, device, randomId())).status).toBe(403);
    const noAuth = await call(`/v1/mailboxes/${bucket}/devices/${device}`, {
      method: "PUT",
      body: JSON.stringify({ push: null }),
    });
    expect(noAuth.status).toBe(401);
    const wrongDelete = await call(`/v1/mailboxes/${bucket}/devices/${device}`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${randomId()}` },
    });
    expect(wrongDelete.status).toBe(403);
    const renewed = await register(bucket, device, secret, { type: "fcm", token: "token-1" });
    expect(renewed.status).toBe(200);
    const { expires_at } = (await renewed.json()) as { expires_at: string };
    expect(Date.parse(expires_at) - Date.now()).toBeGreaterThan(29 * 24 * 60 * 60 * 1000);
    const deleted = await call(`/v1/mailboxes/${bucket}/devices/${device}`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${secret}` },
    });
    expect(deleted.status).toBe(204);
    // Free to claim again after deletion.
    expect((await register(bucket, device, randomId())).status).toBe(200);
  });

  it("refuses push addresses that are not https or are malformed", async () => {
    const bucket = freshBucket();
    const bad = [
      { type: "webpush", endpoint: "http://push.example/x", p256dh: "AAAA", auth: "AAAA" },
      { type: "webpush", endpoint: "https://user:pw@push.example/x", p256dh: "AAAA", auth: "AAAA" },
      { type: "webpush", endpoint: "https://push.example/x", p256dh: "not b64!", auth: "AAAA" },
      { type: "fcm", token: "" },
      { type: "apns", token: "x" },
    ];
    for (const push of bad) {
      expect((await register(bucket, randomId(), randomId(), push)).status).toBe(400);
    }
  });

  it("wakes registered devices with a push that carries no request data", async () => {
    const bucket = freshBucket();
    const ua = (await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, [
      "deriveBits",
    ])) as CryptoKeyPair;
    const uaPublic = new Uint8Array((await crypto.subtle.exportKey("raw", ua.publicKey)) as ArrayBuffer);
    const auth = crypto.getRandomValues(new Uint8Array(16));
    const push = {
      type: "webpush",
      endpoint: "https://push.example/up/abc",
      p256dh: b64url(uaPublic),
      auth: b64url(auth),
    };
    expect((await register(bucket, randomId(), randomId(), push)).status).toBe(200);
    expect((await register(bucket, randomId(), randomId(), null)).status).toBe(200);

    const sent: Array<{ url: string; init: RequestInit }> = [];
    const realFetch = globalThis.fetch;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url.startsWith("https://push.example/")) {
        sent.push({ url, init: init ?? {} });
        return new Response(null, { status: 201 });
      }
      return realFetch(input, init);
    });

    expect((await post(bucket)).status).toBe(201);
    await vi.waitFor(() => expect(sent).toHaveLength(1));
    const request = sent[0]!;
    const headers = new Headers(request.init.headers);
    expect(headers.get("Content-Encoding")).toBe("aes128gcm");
    expect(headers.get("Urgency")).toBe("high");
    expect(headers.get("TTL")).toBe("600");
    const body = new Uint8Array(request.init.body as ArrayBuffer);
    expect(await decryptWebPush(body, ua, uaPublic, auth)).toBe('{"t":"bento_mailbox"}');
  });

  it("drops registrations whose push address is gone", async () => {
    const bucket = freshBucket();
    const ua = (await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, [
      "deriveBits",
    ])) as CryptoKeyPair;
    const uaPublic = new Uint8Array((await crypto.subtle.exportKey("raw", ua.publicKey)) as ArrayBuffer);
    const push = {
      type: "webpush",
      endpoint: "https://push.example/gone",
      p256dh: b64url(uaPublic),
      auth: b64url(crypto.getRandomValues(new Uint8Array(16))),
    };
    const device = randomId();
    const secret = randomId();
    expect((await register(bucket, device, secret, push)).status).toBe(200);
    let calls = 0;
    const realFetch = globalThis.fetch;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url.startsWith("https://push.example/")) {
        calls += 1;
        return new Response(null, { status: 410 });
      }
      return realFetch(input, init);
    });
    expect((await post(bucket)).status).toBe(201);
    await vi.waitFor(() => expect(calls).toBe(1));
    // Deleted: anyone may claim the id again.
    await vi.waitFor(async () => expect((await register(bucket, device, randomId())).status).toBe(200));
  });

  it("encrypts Web Push records that a user agent can decrypt (RFC 8291)", async () => {
    const ua = (await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, [
      "deriveBits",
    ])) as CryptoKeyPair;
    const uaPublic = new Uint8Array((await crypto.subtle.exportKey("raw", ua.publicKey)) as ArrayBuffer);
    const auth = b64urlDecode(b64url(crypto.getRandomValues(new Uint8Array(16))));
    const body = await encryptWebPush(new TextEncoder().encode("hello"), uaPublic, auth);
    expect(new DataView(body.buffer).getUint32(16)).toBe(4096);
    expect(body[20]).toBe(65);
    expect(await decryptWebPush(body, ua, uaPublic, auth)).toBe("hello");
  });
});

/** The user agent side of RFC 8291, as a UnifiedPush connector does it. */
async function decryptWebPush(
  body: Uint8Array,
  ua: CryptoKeyPair,
  uaPublic: Uint8Array,
  auth: Uint8Array,
): Promise<string> {
  const salt = body.slice(0, 16);
  const idLength = body[20]!;
  const asPublic = body.slice(21, 21 + idLength);
  const ciphertext = body.slice(21 + idLength);
  const peer = await crypto.subtle.importKey("raw", asPublic, { name: "ECDH", namedCurve: "P-256" }, false, []);
  const shared = new Uint8Array(
    await crypto.subtle.deriveBits(
      { name: "ECDH", public: peer } as SubtleCryptoDeriveKeyAlgorithm,
      ua.privateKey,
      256,
    ),
  );
  const enc = new TextEncoder();
  const join = (...parts: Uint8Array[]): Uint8Array => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let o = 0;
    for (const p of parts) {
      out.set(p, o);
      o += p.length;
    }
    return out;
  };
  const hkdf = async (s: Uint8Array, ikm: Uint8Array, info: Uint8Array, length: number): Promise<Uint8Array> => {
    const key = await crypto.subtle.importKey("raw", ikm, "HKDF", false, ["deriveBits"]);
    return new Uint8Array(
      await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: s, info }, key, length * 8),
    );
  };
  const ikm = await hkdf(auth, shared, join(enc.encode("WebPush: info\0"), uaPublic, asPublic), 32);
  const cek = await hkdf(salt, ikm, enc.encode("Content-Encoding: aes128gcm\0"), 16);
  const nonce = await hkdf(salt, ikm, enc.encode("Content-Encoding: nonce\0"), 12);
  const key = await crypto.subtle.importKey("raw", cek, "AES-GCM", false, ["decrypt"]);
  const plain = new Uint8Array(await crypto.subtle.decrypt({ name: "AES-GCM", iv: nonce }, key, ciphertext));
  expect(plain[plain.length - 1]).toBe(2);
  return new TextDecoder().decode(plain.slice(0, -1));
}
