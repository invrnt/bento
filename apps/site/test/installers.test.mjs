// The desktop installers the site publishes: `irm https://<site>/install.ps1 | iex` and
// `curl -fsSL https://<site>/install.sh | sh` must get the repository scripts byte for byte, as plain text.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { INSTALLERS } from "../scripts/build.mjs";
import { headersFor, parseHeaders } from "../scripts/lib/headers.mjs";
import { createPreviewServer } from "../scripts/serve.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = path.resolve(root, "../..");
const dist = path.join(root, "dist");

describe("desktop installers", () => {
  it("publishes the Windows and the macOS/Linux installer", () => {
    assert.deepEqual(Object.keys(INSTALLERS).sort(), ["install.ps1", "install.sh"]);
  });

  it("copies each script byte for byte", async () => {
    for (const [served, script] of Object.entries(INSTALLERS)) {
      const published = await readFile(path.join(dist, served));
      assert.ok(published.equals(await readFile(path.join(repoRoot, script))), `${served} differs from ${script}`);
    }
  });

  it("declares them as plain text in _headers", async () => {
    const rules = parseHeaders(await readFile(path.join(dist, "_headers"), "utf8"));
    for (const served of Object.keys(INSTALLERS)) {
      assert.equal(headersFor(rules, `/${served}`)["Content-Type"], "text/plain; charset=utf-8", served);
    }
  });

  it("serves them as text/plain with no redirect", async () => {
    const server = await createPreviewServer(dist);
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    try {
      const base = `http://127.0.0.1:${server.address().port}`;
      for (const served of Object.keys(INSTALLERS)) {
        const response = await fetch(`${base}/${served}`, { redirect: "manual" });
        assert.equal(response.status, 200, served);
        assert.equal(response.headers.get("content-type"), "text/plain; charset=utf-8", served);
        assert.match(await response.text(), /SHA256SUMS\.sig/u, served);
      }
    } finally {
      await new Promise((resolve) => server.close(resolve));
    }
  });

  it("the page commands point at the published paths", async () => {
    for (const page of ["index.html", "en/index.html"]) {
      const html = await readFile(path.join(root, "src", page), "utf8");
      assert.ok(html.includes("irm https://bentocloud.app/install.ps1 | iex"), `${page}: Windows command`);
      assert.ok(html.includes("curl -fsSL https://bentocloud.app/install.sh | sh"), `${page}: macOS/Linux command`);
    }
  });
});
