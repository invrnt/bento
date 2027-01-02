// Bento usage statistics: the Pages Functions that receive batches from the engine and delete them on request.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { onRequestPost } from "../functions/api/telemetry/v1/events.js";
import { onRequestDelete } from "../functions/api/telemetry/v1/installs/[hash].js";
import { FEATURES, keyedInstall, MAX_BODY, parseBatch } from "../server/telemetry.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ENGINE_TELEMETRY = path.join(root, "../engine/crates/bento-domain/src/telemetry.rs");
const NOW = new Date("2027-01-10T12:00:00Z");
const HASH = "a".repeat(64);

function batch(fields = {}) {
  return {
    schema: 1,
    install: HASH,
    day: NOW.toISOString().slice(0, 10),
    app_version: "0.7.0",
    channel: "stable",
    platform: "windows",
    runtime: "desktop",
    os_major: "10",
    arch: "x64",
    events: [
      { name: "app.active", background_only: false },
      { name: "usage.daily", counts: { files_uploaded: 12, search_queries: 3 } },
      { name: "space.limit_reached", limit: "members", count: 10 },
      { name: "settings.weekly", auto_backup: true, ocr: false, smart_search: true, devices: "2" },
      { name: "library.weekly", items: "1k-10k", size: "10-100GB", media_items: "100-999", media_size: "1-10GB" },
      { name: "spaces.weekly", owned: 1, joined: 0, member_counts: [9], open_invites_max: 1 },
      { name: "onboarding.step", step: "first_upload", install_age: "0d" },
      { name: "update.result", from_version: "0.6.2", to_version: "0.7.0", result: "ok" },
    ],
    ...fields,
  };
}

function fakeDb() {
  const calls = [];
  return {
    calls,
    prepare(sql) {
      return {
        bind(...values) {
          return {
            async run() {
              calls.push({ sql, values });
            },
          };
        },
      };
    },
  };
}

function post(body, headers = {}) {
  return new Request("https://bentocloud.app/api/telemetry/v1/events", {
    method: "POST",
    body,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

describe("telemetry batch", () => {
  it("accepts every event the engine sends", () => {
    assert.ok(parseBatch(batch(), NOW));
    assert.ok(parseBatch(batch({ app_version: "0.7.0-beta.1", channel: "beta", os_major: "unknown" }), NOW));
  });

  it("knows exactly the features the engine counts", async () => {
    const source = await readFile(ENGINE_TELEMETRY, "utf8");
    const engine = [...source.matchAll(/Self::\w+ => "([a-z_]+)",/gu)]
      .map((match) => match[1])
      .filter((name) => name.includes("_") && !["open_invites"].includes(name));
    assert.deepEqual([...FEATURES].sort(), [...new Set(engine)].sort());
  });

  it("rejects unknown fields, events and values", () => {
    const rejected = [
      batch({ schema: 2 }),
      batch({ install: "not-a-hash" }),
      batch({ email: "ana@example.com" }),
      batch({ platform: "plan9" }),
      batch({ day: "2027-01-12" }),
      batch({ day: "2026-12-31" }),
      batch({ events: [] }),
      batch({ events: [{ name: "page.view", url: "/" }] }),
      batch({ events: [{ name: "app.active", background_only: false, path: "C:/Users/ana" }] }),
      batch({ events: [{ name: "usage.daily", counts: { secret_feature: 1 } }] }),
      batch({ events: [{ name: "usage.daily", counts: { files_uploaded: 1000 } }] }),
      batch({
        events: [{ name: "settings.weekly", auto_backup: true, ocr: false, smart_search: true, devices: "11" }],
      }),
      batch({ events: [{ name: "update.result", from_version: "x", to_version: "0.7.0", result: "ok" }] }),
    ];
    for (const value of rejected) assert.equal(parseBatch(value, NOW), null, JSON.stringify(value).slice(0, 120));
  });

  it("keys the pseudonym with the server secret", async () => {
    const first = await keyedInstall("secret-1", HASH);
    assert.match(first, /^[0-9a-f]{64}$/u);
    assert.notEqual(first, HASH);
    assert.notEqual(first, await keyedInstall("secret-2", HASH));
    assert.equal(first, await keyedInstall("secret-1", HASH));
  });
});

describe("telemetry functions", () => {
  const env = () => ({ TELEMETRY_DB: fakeDb(), TELEMETRY_KEY: "secret" });

  it("stores a valid batch under the keyed pseudonym, without the IP", async () => {
    const day = new Date().toISOString().slice(0, 10);
    const context = env();
    const response = await onRequestPost({
      request: post(JSON.stringify(batch({ day })), { "CF-Connecting-IP": "203.0.113.7" }),
      env: context,
    });
    assert.equal(response.status, 202);
    const [{ sql, values }] = context.TELEMETRY_DB.calls;
    assert.match(sql, /^INSERT INTO batches/u);
    assert.equal(values[0], await keyedInstall("secret", HASH));
    assert.ok(!values.includes(HASH));
    assert.ok(!JSON.stringify(values).includes("203.0.113.7"));
  });

  it("refuses bad input before touching the database", async () => {
    const context = env();
    assert.equal((await onRequestPost({ request: post("{"), env: context })).status, 400);
    assert.equal((await onRequestPost({ request: post("x".repeat(MAX_BODY + 1)), env: context })).status, 413);
    const form = post("a=b", { "Content-Type": "application/x-www-form-urlencoded" });
    assert.equal((await onRequestPost({ request: form, env: context })).status, 415);
    assert.equal(context.TELEMETRY_DB.calls.length, 0);
  });

  it("answers 503 until the database and the secret are set up", async () => {
    const day = new Date().toISOString().slice(0, 10);
    const response = await onRequestPost({ request: post(JSON.stringify(batch({ day }))), env: {} });
    assert.equal(response.status, 503);
  });

  it("deletes every batch of a pseudonym", async () => {
    const context = env();
    assert.equal((await onRequestDelete({ params: { hash: "nope" }, env: context })).status, 400);
    assert.equal((await onRequestDelete({ params: { hash: HASH }, env: context })).status, 204);
    const [{ sql, values }] = context.TELEMETRY_DB.calls;
    assert.match(sql, /^DELETE FROM batches WHERE install/u);
    assert.deepEqual(values, [await keyedInstall("secret", HASH)]);
  });
});
