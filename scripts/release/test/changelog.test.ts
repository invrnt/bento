import { describe, expect, test } from "bun:test";
import * as changelog from "../src/changelog.ts";
import { ChangelogError } from "../src/errors.ts";
import { REPO, throwsType } from "./helpers.ts";

const SAMPLE = `# Changelog

Preamble mentioning \`## [Unreleased]\` inline.

## [Unreleased]

### Fixed

- **CLI:** a fix.

## [0.1.0] - 2026-12-01

### Added

- **Desktop:** first release.

[unreleased]: https://github.com/invrnt/bento/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/invrnt/bento/releases/tag/v0.1.0
`;

describe("changelog", () => {
  test("the repository changelog is valid", () => {
    const text = changelog.read(REPO);
    expect(changelog.validate(text)).toEqual([]);
    expect(changelog.sections(text)[0]?.name).toBe("Unreleased");
  });

  test("notes for a released version", () => {
    expect(changelog.releaseNotes(SAMPLE, "0.1.0")).toEqual(["### Added\n\n- **Desktop:** first release.\n", false]);
  });

  test("a missing section falls back only when allowed", () => {
    throwsType(() => changelog.releaseNotes(SAMPLE, "0.2.0"), ChangelogError);
    const [notes, fromUnreleased] = changelog.releaseNotes(SAMPLE, "0.2.0", true);
    expect(fromUnreleased).toBe(true);
    expect(notes).toContain("a fix");
  });

  test("cut moves [Unreleased] and updates the links", () => {
    const cut = changelog.cut(SAMPLE, "0.1.1", "2026-12-05");
    expect(changelog.sections(cut).map((s) => [s.name, s.date])).toEqual([
      ["Unreleased", null],
      ["0.1.1", "2026-12-05"],
      ["0.1.0", "2026-12-01"],
    ]);
    expect(changelog.find(cut, "Unreleased")?.body).toBe("");
    expect(changelog.find(cut, "0.1.1")?.body).toContain("- **CLI:** a fix.");
    expect(cut).toContain("[unreleased]: https://github.com/invrnt/bento/compare/v0.1.1...HEAD");
    expect(cut).toContain("[0.1.1]: https://github.com/invrnt/bento/compare/v0.1.0...v0.1.1");
    expect(cut).toContain("[0.1.0]: https://github.com/invrnt/bento/releases/tag/v0.1.0");
    expect(cut.split("[unreleased]:").length - 1).toBe(1);
    expect(changelog.validate(cut)).toEqual([]);
  });

  test("the first cut links the release tag", () => {
    const first =
      "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- **Desktop:** x.\n\n[unreleased]: https://github.com/invrnt/bento/commits/main\n";
    const cut = changelog.cut(first, "0.1.0", "2026-12-01");
    expect(cut).toContain("[0.1.0]: https://github.com/invrnt/bento/releases/tag/v0.1.0");
    expect(cut).not.toContain("commits/main");
  });

  test("cut refuses an empty [Unreleased] or a duplicate", () => {
    const cut = changelog.cut(SAMPLE, "0.1.1", "2026-12-05");
    throwsType(() => changelog.cut(cut, "0.1.2", "2026-12-06"), ChangelogError);
    throwsType(() => changelog.cut(SAMPLE, "0.1.0", "2026-12-06"), ChangelogError);
  });

  test("validate flags undated releases and unknown categories", () => {
    const bad = SAMPLE.replace("## [0.1.0] - 2026-12-01", "## [0.1.0]").replace("### Fixed", "### Bugfixes");
    const problems = changelog.validate(bad);
    expect(problems.some((p) => p.includes("no release date"))).toBe(true);
    expect(problems.some((p) => p.includes("Bugfixes"))).toBe(true);
  });
});
