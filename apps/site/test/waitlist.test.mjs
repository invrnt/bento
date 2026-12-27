// The Bento Cloud waitlist: the Pages Function that stores signups and the two pages that post to it.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { onRequestPost, PLANS, parseSubmission } from "../functions/api/waitlist.js";
import { tags } from "./lib/html.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ORIGIN = "https://bento.example";

function form(fields) {
  return new URLSearchParams({ lang: "es", email: "Ana@Bento.Example", plan: "family", consent: "yes", ...fields });
}

function post(body, headers = {}) {
  return new Request(`${ORIGIN}/api/waitlist`, {
    method: "POST",
    body,
    headers: { Origin: ORIGIN, "Content-Type": "application/x-www-form-urlencoded", ...headers },
  });
}

function fakeDb({ fail = false } = {}) {
  const calls = [];
  return {
    calls,
    prepare(sql) {
      return {
        bind(...values) {
          return {
            async run() {
              if (fail) throw new Error("D1 down");
              calls.push({ sql, values });
            },
          };
        },
      };
    },
  };
}

describe("waitlist submission", () => {
  it("normalizes a valid signup", () => {
    assert.deepEqual(parseSubmission(form({})), {
      lang: "es",
      entry: { email: "ana@bento.example", plan: "family", lang: "es" },
    });
  });

  it("rejects a bad email, an unknown plan and a missing consent", () => {
    assert.equal(parseSubmission(form({ email: "not-an-email" })).error, "email");
    assert.equal(parseSubmission(form({ email: `${"a".repeat(250)}@b.co` })).error, "email");
    assert.equal(parseSubmission(form({ plan: "enterprise" })).error, "plan");
    const noConsent = form({});
    noConsent.delete("consent");
    assert.equal(parseSubmission(noConsent).error, "consent");
  });

  it("answers bots that fill the hidden field like a success, without an entry", () => {
    assert.deepEqual(parseSubmission(form({ website: "spam", lang: "en" })), { lang: "en", entry: null });
  });
});

describe("waitlist function", () => {
  it("stores the signup without the IP and redirects to #ok on the page of its language", async () => {
    const db = fakeDb();
    const response = await onRequestPost({ request: post(form({ lang: "en" })), env: { WAITLIST_DB: db } });
    assert.equal(response.status, 303);
    assert.equal(response.headers.get("Location"), `${ORIGIN}/en/cloud/#ok`);
    assert.equal(db.calls.length, 1);
    const [email, plan, lang, createdAt] = db.calls[0].values;
    assert.deepEqual([email, plan, lang], ["ana@bento.example", "family", "en"]);
    assert.ok(!Number.isNaN(Date.parse(createdAt)));
    assert.match(db.calls[0].sql, /ON CONFLICT \(email\)/u);
  });

  it("redirects to #error on invalid input, a missing database or a database failure", async () => {
    const cases = [
      [form({ email: "nope" }), { WAITLIST_DB: fakeDb() }],
      [form({}), {}],
      [form({}), { WAITLIST_DB: fakeDb({ fail: true }) }],
    ];
    for (const [body, env] of cases) {
      const response = await onRequestPost({ request: post(body), env });
      assert.equal(response.headers.get("Location"), `${ORIGIN}/cloud/#error`);
    }
  });

  it("does not store bot signups", async () => {
    const db = fakeDb();
    const response = await onRequestPost({ request: post(form({ website: "x" })), env: { WAITLIST_DB: db } });
    assert.equal(response.headers.get("Location"), `${ORIGIN}/cloud/#ok`);
    assert.equal(db.calls.length, 0);
  });

  it("refuses cross-origin posts and other content types", async () => {
    const db = fakeDb();
    const crossSite = await onRequestPost({
      request: post(form({}), { Origin: "https://evil.example" }),
      env: { WAITLIST_DB: db },
    });
    assert.equal(crossSite.status, 403);
    const noOrigin = new Request(`${ORIGIN}/api/waitlist`, {
      method: "POST",
      body: form({}),
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
    });
    assert.equal((await onRequestPost({ request: noOrigin, env: { WAITLIST_DB: db } })).status, 403);
    const json = await onRequestPost({
      request: post("{}", { "Content-Type": "application/json" }),
      env: { WAITLIST_DB: db },
    });
    assert.equal(json.status, 415);
    assert.equal(db.calls.length, 0);
  });
});

describe("waitlist pages", () => {
  for (const [page, lang] of [
    ["src/cloud/index.html", "es"],
    ["src/en/cloud/index.html", "en"],
  ]) {
    it(`${page} posts every field the function reads`, async () => {
      const all = tags(await readFile(path.join(root, page), "utf8"));
      const formTag = all.find((tag) => tag.name === "form");
      assert.equal(formTag?.attrs.action, "/api/waitlist");
      assert.equal(formTag?.attrs.method, "post");
      const inputs = all.filter((tag) => tag.name === "input");
      const byName = (name) => inputs.filter((tag) => tag.attrs.name === name);
      assert.equal(byName("lang")[0]?.attrs.value, lang);
      assert.equal(byName("email")[0]?.attrs.type, "email");
      assert.ok("required" in byName("email")[0].attrs);
      assert.deepEqual(
        byName("plan")
          .map((tag) => tag.attrs.value)
          .sort(),
        [...PLANS].sort(),
      );
      assert.equal(byName("consent")[0]?.attrs.value, "yes");
      assert.ok("required" in byName("consent")[0].attrs);
      assert.equal(byName("website").length, 1);
      const ids = new Set(all.map((tag) => tag.attrs.id));
      assert.ok(ids.has("ok") && ids.has("error"), "status messages for the redirect fragments");
    });
  }
});

describe("Bento Cloud link in the header", () => {
  it("is on every page, in the page's language, as the logo pill and the first nav item", async () => {
    const { readdir } = await import("node:fs/promises");
    const pages = (await readdir(path.join(root, "src"), { recursive: true })).filter((file) => file.endsWith(".html"));
    assert.ok(pages.length > 10);
    for (const page of pages) {
      const all = tags(await readFile(path.join(root, "src", page), "utf8"));
      const english = all.find((tag) => tag.name === "html")?.attrs.lang === "en";
      const href = english ? "/en/cloud/" : "/cloud/";
      assert.equal(all.find((tag) => tag.attrs.class === "cloud-pill")?.attrs.href, href, page);
      const navIndex = all.findIndex((tag) => tag.name === "nav" && tag.attrs.class === "site-nav");
      assert.equal(all[navIndex + 1]?.attrs.class, "nav-cloud", page);
      assert.equal(all[navIndex + 1]?.attrs.href, href, page);
    }
  });
});
