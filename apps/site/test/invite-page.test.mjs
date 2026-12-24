import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { mountInvitePage } from "../src/assets/invite.js";
import { parseInviteFragment } from "../src/assets/invite-link.js";
import { loadPage } from "./lib/page.mjs";

const ORIGIN = "https://bento.example";
const NOW = new Date("2026-12-23T12:00:00Z");
const EXPIRES = Date.parse("2026-12-30T12:00:00Z") / 1000;
const SECRET = Buffer.alloc(32, 7).toString("base64url");
const OWNER_KEY = Buffer.alloc(32, 9).toString("base64url");

// The same example as the engine's tests (bento-domain/src/space_invites.rs).
function invitation(changes = {}, owner = {}) {
  return {
    i: "inv_abc",
    s: "spc_FamiliaGomezRuiz2026AB",
    k: SECRET,
    ls: "SyncHash1",
    lf: "Files-Hash_2",
    o: { u: 777_000_001, kv: 1, p: OWNER_KEY, n: "Ana", ...owner },
    n: "Familia",
    c: "green",
    x: EXPIRES,
    ...changes,
  };
}

const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const DATA = encode(invitation());
const parse = (hash) => parseInviteFragment(hash, NOW);

describe("parseInviteFragment", () => {
  it("reads the names and the date, and nothing secret", () => {
    assert.deepEqual(parse(`#v=1&d=${DATA}`), {
      status: "ok",
      space: "Familia",
      owner: "Ana",
      expiresAt: new Date(EXPIRES * 1000),
      fragment: `v=1&d=${DATA}`,
      appLink: `bento://invite?v=1&d=${DATA}`,
    });
  });

  it("drops extra parameters and accepts any order", () => {
    assert.equal(parse(`#d=${DATA}&utm=x&v=1`).appLink, `bento://invite?v=1&d=${DATA}`);
  });

  it("reads names in any script and allows an organizer without a name", () => {
    const parsed = parse(`#v=1&d=${encode(invitation({ n: "  Niños 👨‍👩‍👧 " }, { n: "" }))}`);
    assert.equal(parsed.space, "Niños 👨‍👩‍👧");
    assert.equal(parsed.owner, "");
    assert.equal(parse(`#v=1&d=${encode(invitation({ n: "ñ".repeat(40) }))}`).status, "ok");
  });

  it("tames long or multi-line organizer names", () => {
    assert.equal(parse(`#v=1&d=${encode(invitation({}, { n: "Ana\n\tRuiz" }))}`).owner, "Ana Ruiz");
    assert.equal(parse(`#v=1&d=${encode(invitation({}, { n: "a".repeat(255) }))}`).owner, `${"a".repeat(64)}…`);
  });

  it("reports missing invitations, newer versions and expired ones", () => {
    for (const hash of ["", "#", "#v=1", "#v=1&d=", undefined]) assert.deepEqual(parse(hash), { status: "missing" });
    assert.deepEqual(parse(`#v=2&d=${DATA}`), { status: "unsupported" });
    const expired = parseInviteFragment(`#v=1&d=${DATA}`, new Date(EXPIRES * 1000));
    assert.equal(expired.status, "expired");
    assert.ok(!("appLink" in expired));
  });

  it("rejects damaged, ambiguous and hostile fragments", () => {
    const hashes = [
      `#d=${DATA}`,
      `#${DATA}`,
      `#v=abc&d=${DATA}`,
      `#v=1&v=1&d=${DATA}`,
      `#v=1&d=${DATA}&d=${DATA}`,
      `#v=1&d=${DATA.slice(0, -9)}`,
      `#v=1&d=${DATA}=`,
      `#v=1&d=${DATA}%20`,
      "#v=1&d=%3Cscript%3E",
      "#v=1&d=javascript:alert(1)",
      "#v=1&d=-x",
      "#v=1&d=a",
      `#v=1&d=${Buffer.from([0x22, 0xff, 0x22]).toString("base64url")}`,
      `#v=1&d=${"A".repeat(8 * 1024)}`,
      ...[null, [], "text", 1, {}].map((value) => `#v=1&d=${encode(value)}`),
    ];
    for (const hash of hashes) assert.deepEqual(parse(hash), { status: "invalid" }, hash.slice(0, 80));
  });

  it("applies the engine's checks to every field", () => {
    const short = Buffer.alloc(31, 7).toString("base64url");
    const damaged = [
      invitation({ i: "abc" }),
      invitation({ i: `inv_${"a".repeat(61)}` }),
      invitation({ s: "personal" }),
      invitation({ k: short }),
      invitation({ k: undefined }),
      invitation({ lf: "SyncHash1" }),
      invitation({ ls: "https://t.me/+a" }),
      invitation({ o: null }),
      invitation({ n: "x".repeat(41) }),
      invitation({ n: "   " }),
      invitation({ n: "Fami\nlia" }),
      invitation({ n: 7 }),
      invitation({ x: "1800000000" }),
      invitation({ x: 1.5 }),
      invitation({ x: 1e15 }),
      invitation({}, { u: 0 }),
      invitation({}, { kv: 0 }),
      invitation({}, { p: short }),
      invitation({}, { n: undefined }),
      invitation({}, { n: "x".repeat(256) }),
    ];
    for (const value of damaged) {
      assert.deepEqual(parse(`#v=1&d=${encode(value)}`), { status: "invalid" }, JSON.stringify(value));
    }
  });
});

for (const [label, page, otherLanguage, day] of [
  ["Spanish", "invite/index.html", "/en/invite/", /30 de diciembre de 2026/u],
  ["English", "en/invite/index.html", "/invite/", /December 30, 2026/u],
]) {
  const visibleStates = (doc) =>
    doc
      .querySelectorAll("[data-invite-state]")
      .filter((element) => !element.hidden)
      .map((element) => element.getAttribute("data-invite-state"));

  async function mounted(hash, options = {}) {
    const doc = await loadPage(page);
    mountInvitePage(doc, hash, { clipboard: { writeText: async () => {} }, origin: ORIGIN, now: NOW, ...options });
    return doc;
  }

  describe(`${label} invite page`, () => {
    it("says who invites and to what, and builds the app link", async () => {
      const doc = await mounted(`#v=1&d=${DATA}`);
      assert.deepEqual(visibleStates(doc), ["ok"]);
      for (const element of doc.querySelectorAll("[data-invite-space]")) assert.equal(element.textContent, "Familia");
      assert.equal(doc.querySelector("[data-invite-owner]").textContent, "Ana");
      assert.match(doc.querySelector("[data-invite-expires]").textContent, day);
      assert.equal(doc.querySelector("[data-invite-open]").getAttribute("href"), `bento://invite?v=1&d=${DATA}`);
      assert.equal(doc.querySelector("[data-keep-fragment]").getAttribute("href"), `${otherLanguage}#v=1&d=${DATA}`);
    });

    it("has a sentence for organizers without a name", async () => {
      for (const [name, shown] of [
        ["Ana", "known"],
        ["", "unknown"],
      ]) {
        const doc = await mounted(`#v=1&d=${encode(invitation({}, { n: name }))}`);
        const visible = doc.querySelectorAll("[data-invite-from]").filter((element) => !element.hidden);
        assert.deepEqual(
          visible.map((element) => element.getAttribute("data-invite-from")),
          [shown],
        );
      }
    });

    it("shows names as text, never as markup", async () => {
      const name = "<img src=x onerror=alert(1)>";
      const doc = await mounted(`#v=1&d=${encode(invitation({ n: name }))}`);
      assert.equal(doc.querySelector("[data-invite-space]").textContent, name);
    });

    it("copies the link in the form Bento accepts and announces it", async () => {
      const copied = [];
      const doc = await mounted(`#v=1&d=${DATA}`, { clipboard: { writeText: async (text) => copied.push(text) } });
      const button = doc.querySelector("[data-invite-copy]");
      const status = doc.querySelector("[data-invite-copy-status]");
      assert.equal(button.hidden, false);
      await button.click();
      assert.deepEqual(copied, [`${ORIGIN}/invite#v=1&d=${DATA}`]);
      assert.ok(status.textContent.length > 0);
      assert.equal(status.textContent, status.getAttribute("data-copied"));
    });

    it("hides the copy button without a clipboard and reports copy failures", async () => {
      const without = await mounted(`#v=1&d=${DATA}`, { clipboard: undefined });
      assert.equal(without.querySelector("[data-invite-copy]").hidden, true);
      const failing = await mounted(`#v=1&d=${DATA}`, { clipboard: { writeText: () => Promise.reject(new Error()) } });
      await failing.querySelector("[data-invite-copy]").click();
      const status = failing.querySelector("[data-invite-copy-status]");
      assert.equal(status.textContent, status.getAttribute("data-copy-failed"));
    });

    for (const [hash, state] of [
      ["", "missing"],
      ["#v=1&d=NOPE", "invalid"],
      [`#v=9&d=${DATA}`, "unsupported"],
      [`#v=1&d=${encode(invitation({ x: 1_700_000_000 }))}`, "expired"],
    ]) {
      it(`shows the ${state} state and offers no invitation to open or copy`, async () => {
        const doc = await mounted(hash);
        assert.deepEqual(visibleStates(doc), [state]);
        assert.equal(doc.querySelector("[data-invite-open]").getAttribute("href"), "bento://invite");
        assert.equal(doc.querySelector("[data-invite-copy]").hidden, true);
        const kept = state === "expired" ? hash : "";
        assert.equal(doc.querySelector("[data-keep-fragment]").getAttribute("href"), `${otherLanguage}${kept}`);
      });
    }

    it("follows a fragment that changes, without leftovers of the previous one", async () => {
      const copied = [];
      const options = { clipboard: { writeText: async (text) => copied.push(text) }, origin: ORIGIN, now: NOW };
      const doc = await mounted("", options);
      mountInvitePage(doc, `#v=1&d=${DATA}`, options);
      await doc.querySelector("[data-invite-copy]").click();
      assert.equal(copied.length, 1);
      mountInvitePage(doc, "", options);
      assert.equal(doc.querySelector("[data-invite-space]").textContent, "");
      assert.equal(doc.querySelector("[data-invite-open]").getAttribute("href"), "bento://invite");
    });

    it("puts the invitation only in the app link and the language switch", async () => {
      for (const platform of ["android", "desktop"]) {
        const doc = await mounted(`#v=1&d=${DATA}`, { platform });
        const carriers = doc.elements.filter((element) => Object.values(element.attrs).join(" ").includes(DATA));
        assert.deepEqual(
          carriers.map((element) => ("data-invite-open" in element.attrs ? "open" : "keep-fragment")).sort(),
          ["keep-fragment", "open"],
        );
        assert.ok(doc.elements.every((element) => !element.textContent.includes(SECRET)));
        assert.equal(doc.elements.find((element) => element.name === "title").textContent, "");
      }
    });

    it("swaps the help for the platform and always offers a download", async () => {
      for (const platform of ["android", "desktop"]) {
        for (const hash of [`#v=1&d=${DATA}`, ""]) {
          const doc = await mounted(hash, { platform });
          for (const element of doc.querySelectorAll("[data-platform]")) {
            assert.equal(element.hidden, element.getAttribute("data-platform") !== platform);
          }
        }
      }
      const doc = await loadPage(page);
      assert.deepEqual(
        doc.querySelectorAll("[data-android-asset]").map((element) => element.getAttribute("data-android-asset")),
        ["android-arm64"],
      );
    });

    it("has a section for every parser state", async () => {
      const doc = await loadPage(page);
      const states = doc
        .querySelectorAll("[data-invite-state]")
        .map((element) => element.getAttribute("data-invite-state"));
      assert.deepEqual(states.sort(), ["expired", "invalid", "missing", "ok", "unsupported"]);
    });
  });
}
