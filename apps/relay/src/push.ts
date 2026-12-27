import type { PushTarget } from "./mailbox-protocol";

/**
 * Wake-up pushes. They never carry request data: the payload is a fixed marker, and the device
 * fetches the sealed requests from its mailbox when it wakes.
 */
export const WAKE_PAYLOAD = JSON.stringify({ t: "bento_mailbox" });
const PUSH_TTL_SECONDS = 600;

export type PushOutcome = "sent" | "gone" | "failed" | "skipped";

const encoder = new TextEncoder();

export async function sendWake(target: PushTarget, env: Env): Promise<PushOutcome> {
  try {
    if (target.type === "fcm") {
      return await sendFcm(target.token, env);
    }
    return await sendWebPush(target.endpoint, target.p256dh, target.auth);
  } catch {
    return "failed";
  }
}

// ---- Firebase Cloud Messaging (HTTP v1) ----

interface ServiceAccount {
  client_email: string;
  private_key: string;
  project_id: string;
}

let cachedToken: { value: string; expires_at: number; email: string } | null = null;

function serviceAccount(env: Env): ServiceAccount | null {
  const raw = (env as { FCM_SERVICE_ACCOUNT?: string }).FCM_SERVICE_ACCOUNT;
  if (raw === undefined || raw === "") {
    return null;
  }
  try {
    const parsed = JSON.parse(raw) as Partial<ServiceAccount>;
    if (
      typeof parsed.client_email === "string" &&
      typeof parsed.private_key === "string" &&
      typeof parsed.project_id === "string"
    ) {
      return parsed as ServiceAccount;
    }
  } catch {
    // Misconfigured secret: FCM stays off.
  }
  return null;
}

async function sendFcm(token: string, env: Env): Promise<PushOutcome> {
  const account = serviceAccount(env);
  if (account === null) {
    return "skipped";
  }
  const access = await accessToken(account);
  const response = await fetch(`https://fcm.googleapis.com/v1/projects/${account.project_id}/messages:send`, {
    method: "POST",
    headers: { Authorization: `Bearer ${access}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      message: {
        token,
        data: { t: "bento_mailbox" },
        android: { priority: "HIGH", ttl: `${PUSH_TTL_SECONDS}s` },
      },
    }),
  });
  if (response.ok) {
    return "sent";
  }
  // 404 UNREGISTERED and 400 INVALID_ARGUMENT for a token mean the registration is dead.
  if (response.status === 404 || response.status === 400) {
    return "gone";
  }
  return "failed";
}

async function accessToken(account: ServiceAccount): Promise<string> {
  const now = Date.now();
  if (cachedToken !== null && cachedToken.email === account.client_email && cachedToken.expires_at - 60_000 > now) {
    return cachedToken.value;
  }
  const issued = Math.floor(now / 1000);
  const header = b64url(encoder.encode(JSON.stringify({ alg: "RS256", typ: "JWT" })));
  const claims = b64url(
    encoder.encode(
      JSON.stringify({
        iss: account.client_email,
        scope: "https://www.googleapis.com/auth/firebase.messaging",
        aud: "https://oauth2.googleapis.com/token",
        iat: issued,
        exp: issued + 3600,
      }),
    ),
  );
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pemBody(account.private_key),
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const signature = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", key, encoder.encode(`${header}.${claims}`));
  const response = await fetch("https://oauth2.googleapis.com/token", {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion: `${header}.${claims}.${b64url(new Uint8Array(signature))}`,
    }),
  });
  if (!response.ok) {
    throw new Error("fcm_auth_failed");
  }
  const body = (await response.json()) as { access_token: string; expires_in: number };
  cachedToken = { value: body.access_token, expires_at: now + body.expires_in * 1000, email: account.client_email };
  return body.access_token;
}

function pemBody(pem: string): ArrayBuffer {
  const base64 = pem.replace(/-----[^-]+-----/g, "").replace(/\s+/g, "");
  const binary = atob(base64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out.buffer;
}

// ---- Web Push (RFC 8030) with aes128gcm content encoding (RFC 8291), used by UnifiedPush ----

async function sendWebPush(endpoint: string, p256dh: string, auth: string): Promise<PushOutcome> {
  const body = await encryptWebPush(encoder.encode(WAKE_PAYLOAD), b64urlDecode(p256dh), b64urlDecode(auth));
  const response = await fetch(endpoint, {
    method: "POST",
    headers: {
      "Content-Encoding": "aes128gcm",
      "Content-Type": "application/octet-stream",
      TTL: String(PUSH_TTL_SECONDS),
      Urgency: "high",
    },
    body,
  });
  if (response.ok) {
    return "sent";
  }
  return response.status === 404 || response.status === 410 ? "gone" : "failed";
}

/** RFC 8291 §3.4: one aes128gcm record for `plaintext` to the user agent's key and auth secret. */
export async function encryptWebPush(
  plaintext: Uint8Array,
  uaPublic: Uint8Array,
  authSecret: Uint8Array,
  salt: Uint8Array = crypto.getRandomValues(new Uint8Array(16)),
): Promise<Uint8Array> {
  const local = (await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, [
    "deriveBits",
  ])) as CryptoKeyPair;
  const asPublic = new Uint8Array((await crypto.subtle.exportKey("raw", local.publicKey)) as ArrayBuffer);
  const peer = await crypto.subtle.importKey("raw", uaPublic, { name: "ECDH", namedCurve: "P-256" }, false, []);
  const shared = new Uint8Array(
    await crypto.subtle.deriveBits(
      { name: "ECDH", public: peer } as SubtleCryptoDeriveKeyAlgorithm,
      local.privateKey,
      256,
    ),
  );
  const keyInfo = concat(encoder.encode("WebPush: info\0"), uaPublic, asPublic);
  const ikm = await hkdf(authSecret, shared, keyInfo, 32);
  const cek = await hkdf(salt, ikm, encoder.encode("Content-Encoding: aes128gcm\0"), 16);
  const nonce = await hkdf(salt, ikm, encoder.encode("Content-Encoding: nonce\0"), 12);
  const key = await crypto.subtle.importKey("raw", cek, "AES-GCM", false, ["encrypt"]);
  const record = concat(plaintext, new Uint8Array([2]));
  const ciphertext = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce }, key, record));
  const header = new Uint8Array(21);
  header.set(salt, 0);
  new DataView(header.buffer).setUint32(16, 4096);
  header[20] = asPublic.length;
  return concat(header, asPublic, ciphertext);
}

async function hkdf(salt: Uint8Array, ikm: Uint8Array, info: Uint8Array, length: number): Promise<Uint8Array> {
  const key = await crypto.subtle.importKey("raw", ikm, "HKDF", false, ["deriveBits"]);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info }, key, length * 8));
}

function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

export function b64url(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function b64urlDecode(text: string): Uint8Array {
  const base64 = text.replace(/-/g, "+").replace(/_/g, "/");
  const binary = atob(base64 + "=".repeat((4 - (base64.length % 4)) % 4));
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
