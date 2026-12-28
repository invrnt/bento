import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { parseChangelog, renderReleases } from "../scripts/lib/changelog.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const sample = `# Changelog

## [Unreleased]

### Fixed

- **Desktop**: a fix on the way.

## [1.1.0] - 2026-12-26

### Fixed

- **Android**: photos no longer fail
  while Bento reads their text.

### Added

- **Desktop**, **CLI**: run \`bento open\` and read [the guide](docs/user/en/README.md).
- A line without a component <b>with markup</b>.

## [1.0.0] - 2026-01-02

[unreleased]: https://github.com/invrnt/bento/compare/v1.1.0...HEAD
[1.1.0]: https://github.com/invrnt/bento/compare/v1.0.0...v1.1.0
`;

describe("release notes", () => {
  it("parses versions, dates, categories and wrapped entries", () => {
    const releases = parseChangelog(sample);
    assert.deepEqual(
      releases.map((release) => [release.version, release.date]),
      [
        ["Unreleased", null],
        ["1.1.0", "2026-12-26"],
      ],
    );
    const [, latest] = releases;
    assert.deepEqual(
      latest.categories.map((group) => group.name),
      ["Added", "Fixed"],
    );
    assert.equal(latest.categories[1].items[0], "**Android**: photos no longer fail while Bento reads their text.");
    assert.equal(latest.compare, "https://github.com/invrnt/bento/compare/v1.0.0...v1.1.0");
  });

  it("draws each version as a box, with components as tags and markdown inline", () => {
    const html = renderReleases(parseChangelog(sample), "es");
    assert.match(html, /<article class="release release-unreleased" id="en-camino"/u);
    assert.match(html, /id="v1\.1\.0"/u);
    assert.match(html, /26 de dic de 2026<\/time> · 3 cambios/u);
    assert.match(
      html,
      /<span class="release-component">Escritorio<\/span><span class="release-component">CLI<\/span>/u,
    );
    assert.match(html, /Run <code>bento open<\/code>/u);
    assert.match(html, /href="https:\/\/github\.com\/invrnt\/bento\/blob\/main\/docs\/user\/en\/README\.md"/u);
    assert.match(html, /&lt;b&gt;with markup&lt;\/b&gt;/u);
    assert.match(html, /<h3><span class="release-cell-dot" aria-hidden="true"><\/span>Nuevo <span/u);
    assert.doesNotMatch(html, /href="#en-camino"><span class="release-index-version"/u);
  });

  it("speaks English on the English page", () => {
    const html = renderReleases(parseChangelog(sample), "en");
    assert.match(html, /Dec 26, 2026<\/time> · 3 changes/u);
    assert.match(html, />On the way</u);
  });

  it("renders every version of the real CHANGELOG.md", async () => {
    const releases = parseChangelog(await readFile(path.join(root, "../../CHANGELOG.md"), "utf8"));
    assert.ok(releases.length > 10);
    for (const release of releases) assert.ok(release.categories.length > 0, release.version);
    const built = await readFile(path.join(root, "dist/releases/index.html"), "utf8");
    for (const release of releases.filter((entry) => entry.date)) {
      assert.ok(built.includes(`id="v${release.version}"`), release.version);
    }
  });
});

describe("release notes, nested entries", () => {
  it("keeps nested lists and splits components written in one bold run", () => {
    const markdown = `## [2.0.0] - 2026-12-01

### Added

- **Web, Android**: shared spaces:
  - Create one
    from the switcher.
  - Invite people.
`;
    const html = renderReleases(parseChangelog(markdown), "en");
    assert.match(html, /<span class="release-component">Web<\/span><span class="release-component">Android<\/span>/u);
    assert.match(
      html,
      /<ul class="release-sub"><li><span class="release-text">Create one from the switcher\.<\/span><\/li>/u,
    );
  });
});
