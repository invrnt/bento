// Public photo links: the Pages Functions (over a real SQLite with the D1 migration) and the /s/ page's decryption.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  onRequestPut as putPart,
  onRequestGet as viewPart,
} from "../functions/api/share/v1/links/[id]/parts/[part].js";
import { onRequestPost as report } from "../functions/api/share/v1/links/[id]/report.js";
import { onRequestDelete as remove, onRequestGet as view } from "../functions/api/share/v1/links/[id].js";
import { onRequestPost as create } from "../functions/api/share/v1/links/index.js";
import {
  clientSubject,
  LINKS_PER_DAY,
  MAX_BODY,
  MAX_LINK_BYTES,
  MAX_PARTS,
  newLinkId,
  pruneExpired,
  REPORTS_TO_HIDE,
} from "../server/share.js";
import {
  cleanManifest,
  decodeKey,
  formatDuration,
  formatExpiry,
  formatSize,
  openEnvelope,
  parseShareLocation,
  STRINGS,
} from "../src/assets/share-view.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ORIGIN = "https://bento.example";

/** D1's prepare/bind/first/all/run/batch over node:sqlite. */
function fakeD1(db) {
  const statement = (sql, values = []) => ({
    sql,
    values,
    bind: (...next) => statement(sql, next),
    first: async () => db.prepare(sql).get(...values) ?? null,
    all: async () => ({ results: db.prepare(sql).all(...values) }),
    run: async () => db.prepare(sql).run(...values),
  });
  return {
    prepare: (sql) => statement(sql),
    batch: async (statements) => {
      for (const item of statements) await item.run();
    },
  };
}

function fakeR2() {
  const objects = new Map();
  return {
    objects,
    put: async (key, body) => void objects.set(key, new Uint8Array(body)),
    get: async (key) => {
      const body = objects.get(key);
      return body ? { body, size: body.byteLength } : null;
    },
    delete: async (keys) => {
      for (const key of [keys].flat()) objects.delete(key);
    },
  };
}

async function setup() {
  const db = new DatabaseSync(":memory:");
  for (const migration of ["0001_links.sql", "0002_parts.sql"]) {
    db.exec(await readFile(path.join(root, "migrations-share", migration), "utf8"));
  }
  return { db, env: { SHARE_DB: fakeD1(db), SHARE_BUCKET: fakeR2(), TELEMETRY_KEY: "test-key" } };
}

const AAD = new TextEncoder().encode("bento/share/v1");

/** What the engine uploads: version 1, nonce, AES-256-GCM(u32 header length | header | file). */
async function seal(header, file, keyBytes) {
  const json = new TextEncoder().encode(JSON.stringify(header));
  const plain = new Uint8Array(4 + json.byteLength + file.byteLength);
  new DataView(plain.buffer).setUint32(0, json.byteLength);
  plain.set(json, 4);
  plain.set(file, 4 + json.byteLength);
  const key = await crypto.subtle.importKey("raw", keyBytes, "AES-GCM", false, ["encrypt"]);
  const nonce = crypto.getRandomValues(new Uint8Array(12));
  const sealed = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce, additionalData: AAD }, key, plain),
  );
  return new Uint8Array([1, ...nonce, ...sealed]);
}

function upload(body, { ip = "203.0.113.7", query = "" } = {}) {
  return new Request(`${ORIGIN}/api/share/v1/links${query}`, {
    method: "POST",
    headers: { "Content-Type": "application/octet-stream", "CF-Connecting-IP": ip },
    body,
  });
}

const envelope = (size = 65, fill = 0) => {
  const bytes = new Uint8Array(size).fill(fill);
  bytes[0] = 1;
  return bytes;
};

function openParts(sizes, { ip = "203.0.113.7", query = "" } = {}) {
  return new Request(`${ORIGIN}/api/share/v1/links${query}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "CF-Connecting-IP": ip },
    body: JSON.stringify({ parts: sizes }),
  });
}

function sendPart(id, part, body, token) {
  return putPart({
    params: { id, part: String(part) },
    request: new Request(`${ORIGIN}/api/share/v1/links/${id}/parts/${part}`, {
      method: "PUT",
      headers: { "Content-Type": "application/octet-stream", Authorization: `Bearer ${token}` },
      body,
    }),
    env: globalThis.currentEnv,
  });
}

describe("share API", () => {
  it("stores an upload and serves it until the sender deletes it", async () => {
    const { env } = await setup();
    const created = await create({ request: upload(envelope()), env });
    assert.equal(created.status, 201);
    const link = await created.json();
    assert.match(link.id, /^[0-9A-Za-z]{16}$/u);
    assert.match(link.delete_token, /^[A-Za-z0-9_-]{43}$/u);
    const days = (Date.parse(link.expires_at) - Date.now()) / 86_400_000;
    assert.ok(days > 6.99 && days <= 7, `${days}`);

    const served = await view({ params: { id: link.id }, env });
    assert.equal(served.status, 200);
    assert.equal(served.headers.get("Bento-Expires-At"), link.expires_at);
    assert.equal(served.headers.get("Cache-Control"), "no-store");
    assert.deepEqual(new Uint8Array(await served.arrayBuffer()), envelope());

    const wrong = await remove({
      params: { id: link.id },
      request: new Request(`${ORIGIN}/x`, { method: "DELETE", headers: { Authorization: `Bearer ${"A".repeat(43)}` } }),
      env,
    });
    assert.equal(wrong.status, 403);
    const request = () =>
      new Request(`${ORIGIN}/x`, { method: "DELETE", headers: { Authorization: `Bearer ${link.delete_token}` } });
    assert.equal((await remove({ params: { id: link.id }, request: request(), env })).status, 204);
    assert.equal(env.SHARE_BUCKET.objects.size, 0);
    assert.equal((await view({ params: { id: link.id }, env })).status, 404);
    // Deleting again is fine: the link is gone either way.
    assert.equal((await remove({ params: { id: link.id }, request: request(), env })).status, 204);
  });

  it("accepts one day or seven and refuses anything else", async () => {
    const { env } = await setup();
    const day = await (await create({ request: upload(envelope(), { query: "?ttl_days=1" }), env })).json();
    assert.ok(Date.parse(day.expires_at) - Date.now() <= 86_400_000);
    assert.equal((await create({ request: upload(envelope(), { query: "?ttl_days=30" }), env })).status, 400);
  });

  it("refuses what is not an envelope, too large or of another type", async () => {
    const { env } = await setup();
    assert.equal((await create({ request: upload(new Uint8Array([2, ...new Uint8Array(64)])), env })).status, 400);
    assert.equal((await create({ request: upload(new Uint8Array(10)), env })).status, 400);
    assert.equal((await create({ request: upload(new Uint8Array(MAX_BODY + 1)), env })).status, 413);
    const text = new Request(`${ORIGIN}/api/share/v1/links`, {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: "hola",
    });
    assert.equal((await create({ request: text, env })).status, 415);
    assert.equal((await create({ request: upload(envelope()), env: {} })).status, 503);
  });

  it("keeps a daily budget per address and stores no address", async () => {
    const { db, env } = await setup();
    for (let index = 0; index < LINKS_PER_DAY; index += 1) {
      assert.equal((await create({ request: upload(envelope()), env })).status, 201);
    }
    const refused = await create({ request: upload(envelope()), env });
    assert.equal(refused.status, 429);
    assert.ok(Number(refused.headers.get("Retry-After")) >= 60);
    assert.equal((await create({ request: upload(envelope(), { ip: "198.51.100.1" }), env })).status, 201);
    const dump = JSON.stringify(db.prepare("SELECT * FROM quota").all());
    assert.ok(!dump.includes("203.0.113.7") && !dump.includes("198.51.100.1"));
  });

  it("cleans expired links on the next upload and answers 410 meanwhile", async () => {
    const { db, env } = await setup();
    const link = await (await create({ request: upload(envelope()), env })).json();
    db.prepare("UPDATE links SET expires_at = ?1").run("2020-01-01T00:00:00.000Z");
    const expired = await view({ params: { id: link.id }, env });
    assert.equal(expired.status, 410);
    assert.deepEqual(await expired.json(), { code: "expired" });
    await create({ request: upload(envelope()), env });
    assert.equal(db.prepare("SELECT COUNT(*) AS n FROM links WHERE id = ?1").get(link.id).n, 0);
    assert.ok(!env.SHARE_BUCKET.objects.has(`links/${link.id}`));
  });

  it("hides a link once enough different people report it", async () => {
    const { env } = await setup();
    const link = await (await create({ request: upload(envelope()), env })).json();
    const reportFrom = (ip, reason = "illegal", origin = ORIGIN) =>
      report({
        params: { id: link.id },
        request: new Request(`${ORIGIN}/api/share/v1/links/${link.id}/report`, {
          method: "POST",
          headers: { "Content-Type": "application/json", Origin: origin, "CF-Connecting-IP": ip },
          body: JSON.stringify({ reason }),
        }),
        env,
      });
    assert.equal((await reportFrom("192.0.2.1", "nope")).status, 400);
    assert.equal((await reportFrom("192.0.2.1", "illegal", "https://elsewhere.example")).status, 403);
    // One person reporting many times counts once.
    for (let index = 0; index < 5; index += 1) assert.equal((await reportFrom("192.0.2.1")).status, 202);
    assert.equal((await view({ params: { id: link.id }, env })).status, 200);
    for (let index = 2; index <= REPORTS_TO_HIDE; index += 1) await reportFrom(`192.0.2.${index}`);
    const hidden = await view({ params: { id: link.id }, env });
    assert.equal(hidden.status, 410);
    assert.deepEqual(await hidden.json(), { code: "removed" });
  });

  it("serves an album or video only once every part has arrived", async () => {
    const { env } = await setup();
    globalThis.currentEnv = env;
    const parts = [envelope(80, 7), envelope(200, 8), envelope(120, 9)];
    const created = await create({ request: openParts(parts.map((part) => part.byteLength)), env });
    assert.equal(created.status, 201);
    const link = await created.json();
    assert.equal(link.parts, 3);
    assert.equal(link.size, 400);

    assert.equal((await sendPart(link.id, 0, parts[0], link.delete_token)).status, 204);
    const pending = await view({ params: { id: link.id }, env });
    assert.equal(pending.status, 404);
    assert.deepEqual(await pending.json(), { code: "pending" });

    assert.equal((await sendPart(link.id, 1, parts[1], "A".repeat(43))).status, 403);
    assert.equal((await sendPart(link.id, 1, envelope(199), link.delete_token)).status, 400);
    assert.equal((await sendPart(link.id, 3, envelope(10), link.delete_token)).status, 404);
    assert.equal((await sendPart(link.id, 1, parts[1], link.delete_token)).status, 204);
    assert.equal((await sendPart(link.id, 2, parts[2], link.delete_token)).status, 204);

    const manifest = await view({ params: { id: link.id }, env });
    assert.equal(manifest.status, 200);
    assert.equal(manifest.headers.get("Bento-Parts"), "3");
    assert.deepEqual(new Uint8Array(await manifest.arrayBuffer()), parts[0]);
    const second = await viewPart({ params: { id: link.id, part: "2" }, env });
    assert.deepEqual(new Uint8Array(await second.arrayBuffer()), parts[2]);
    assert.equal((await viewPart({ params: { id: link.id, part: "3" }, env })).status, 404);
    assert.equal((await viewPart({ params: { id: link.id, part: "01" }, env })).status, 404);

    const request = new Request(`${ORIGIN}/x`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${link.delete_token}` },
    });
    assert.equal((await remove({ params: { id: link.id }, request, env })).status, 204);
    assert.equal(env.SHARE_BUCKET.objects.size, 0);
  });

  it("refuses part plans that break the limits", async () => {
    const { env } = await setup();
    const status = async (sizes) => (await create({ request: openParts(sizes), env })).status;
    assert.equal(await status([100]), 400);
    assert.equal(await status([100, 10]), 400);
    assert.equal(await status([100, MAX_BODY + 1]), 400);
    assert.equal(await status(Array(MAX_PARTS + 1).fill(100)), 400);
    const over = Math.ceil(MAX_LINK_BYTES / MAX_BODY) + 1;
    assert.equal(await status(Array(over).fill(MAX_BODY)), 413);
  });

  it("cleans every part of an expired album", async () => {
    const { db, env } = await setup();
    globalThis.currentEnv = env;
    const link = await (await create({ request: openParts([65, 65]), env })).json();
    await sendPart(link.id, 0, envelope(), link.delete_token);
    await sendPart(link.id, 1, envelope(), link.delete_token);
    assert.equal(env.SHARE_BUCKET.objects.size, 2);
    db.prepare("UPDATE links SET expires_at = '2000-01-01T00:00:00.000Z'").run();
    assert.equal((await view({ params: { id: link.id }, env })).status, 410);
    assert.equal(await pruneExpired(env), 1);
    assert.equal(env.SHARE_BUCKET.objects.size, 0);
    assert.equal(db.prepare("SELECT COUNT(*) AS n FROM link_parts").get().n, 0);
  });

  it("answers 404 for ids that cannot exist", async () => {
    const { env } = await setup();
    assert.equal((await view({ params: { id: "../../etc" }, env })).status, 404);
    assert.equal((await view({ params: { id: newLinkId() }, env })).status, 404);
  });

  it("counts IPv6 senders by their /64", () => {
    const subject = (ip) => clientSubject(new Request(ORIGIN, { headers: { "CF-Connecting-IP": ip } }));
    assert.equal(subject("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
    assert.equal(subject("2001:0db8:0001:0002:bbbb:cccc:dddd:eeee"), "2001:db8:1:2::/64");
    assert.equal(subject("2001:db8::1"), "2001:db8:0:0::/64");
    assert.equal(subject("::ffff:203.0.113.7"), "203.0.113.7");
    assert.equal(subject("203.0.113.7"), "203.0.113.7");
  });
});

describe("share page", () => {
  it("reads the id from the path and the key from the fragment", () => {
    const key = "k".repeat(43);
    assert.deepEqual(parseShareLocation("/s/Ab12Cd34Ef56Gh78", `#${key}`), {
      status: "ok",
      id: "Ab12Cd34Ef56Gh78",
      key,
    });
    assert.equal(parseShareLocation("/en/s/Ab12Cd34Ef56Gh78", `#${key}`).status, "ok");
    assert.equal(parseShareLocation("/s/Ab12Cd34Ef56Gh78", "").status, "missing");
    assert.equal(parseShareLocation("/s/", "").status, "missing");
    assert.equal(parseShareLocation("/s/short", `#${key}`).status, "invalid");
    assert.equal(parseShareLocation("/s/Ab12Cd34Ef56Gh78", "#short").status, "invalid");
  });

  it("opens what the engine seals, and nothing else", async () => {
    const keyBytes = crypto.getRandomValues(new Uint8Array(32));
    const keyText = Buffer.from(keyBytes).toString("base64url");
    assert.deepEqual(decodeKey(keyText), keyBytes);
    const file = new TextEncoder().encode("not really a jpeg");
    const sealed = await seal({ name: "../playa.jpg", type: "image/jpeg", width: 1600, height: 1200 }, file, keyBytes);
    const opened = await openEnvelope(sealed, keyBytes);
    assert.deepEqual(opened.header, { name: "..playa.jpg", type: "image/jpeg", width: 1600, height: 1200 });
    assert.deepEqual(opened.file, file);
    const other = crypto.getRandomValues(new Uint8Array(32));
    await assert.rejects(openEnvelope(sealed, other));
    sealed[20] ^= 1;
    await assert.rejects(openEnvelope(sealed, keyBytes));
  });

  it("says when the link expires and how big the photo is, in both languages", () => {
    const now = new Date("2027-01-01T00:00:00Z");
    assert.equal(formatExpiry("2027-01-08T00:00:00Z", now, STRINGS.es), "Caduca en 7 días");
    assert.equal(formatExpiry("2027-01-02T00:00:00Z", now, STRINGS.es), "Caduca mañana");
    assert.equal(formatExpiry("2027-01-01T05:30:00Z", now, STRINGS.en), "Expires in 5 hours");
    assert.equal(formatExpiry("2027-01-01T00:20:00Z", now, STRINGS.en), "Expires in a few minutes");
    assert.equal(formatSize(1_258_291, "es"), "1,2 MB");
    assert.equal(formatSize(1_258_291, "en"), "1.2 MB");
    assert.equal(formatSize(420_000, "es"), "410 KB");
  });

  it("keeps only manifest items whose parts exist", () => {
    const manifest = cleanManifest(
      {
        v: 2,
        title: "Viaje/../",
        items: [
          { name: "a.jpg", type: "image/jpeg", width: 1600, height: 1200, parts: [1], size: 300 },
          { name: "b.mp4", type: "video/mp4", parts: [3, 4], poster: 2, duration_ms: 83_000, size: 900 },
          { name: "c.jpg", type: "image/jpeg", parts: [9] },
          { name: "d.jpg", type: "text/html<", parts: [0] },
          "nonsense",
        ],
      },
      5,
    );
    assert.equal(manifest.title, "Viaje..");
    assert.deepEqual(
      manifest.items.map((item) => [item.name, item.parts, item.poster, item.durationMs]),
      [
        ["a.jpg", [1], null, null],
        ["b.mp4", [3, 4], 2, 83_000],
      ],
    );
    assert.equal(cleanManifest({ v: 1, items: [] }, 5), null);
    assert.equal(cleanManifest({ v: 2, items: [{ parts: [7] }] }, 5), null);
  });

  it("writes video durations like a player", () => {
    assert.equal(formatDuration(83_000), "1:23");
    assert.equal(formatDuration(4_000), "0:04");
    assert.equal(formatDuration(3_723_000), "1:02:03");
  });
});
