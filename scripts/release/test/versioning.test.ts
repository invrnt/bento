import { describe, expect, test } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { VersionError } from "../src/errors.ts";
import * as versioning from "../src/versioning.ts";
import { REPO, REPO_VERSION, TempDir, throwsType } from "./helpers.ts";

describe("repository version", () => {
  test("every manifest in this checkout matches VERSION", () => {
    expect(versioning.check(REPO)).toEqual([]);
  });

  test("VERSION is stable SemVer", () => {
    versioning.parse(versioning.readVersion(REPO));
  });
});

describe("bump", () => {
  test("kinds", () => {
    expect(versioning.bumped("0.1.9", "patch")).toBe("0.1.10");
    expect(versioning.bumped("0.1.9", "minor")).toBe("0.2.0");
    expect(versioning.bumped("0.1.9", "major")).toBe("1.0.0");
    expect(versioning.bumped("0.1.9", "2.3.4")).toBe("2.3.4");
  });

  test("rejects pre-releases and Android overflow", () => {
    for (const bad of ["1.0.0-rc.1", "v1.0.0", "01.0.0", "1.0", "1.1000.0"]) {
      throwsType(() => versioning.parse(bad), VersionError);
    }
    throwsType(() => versioning.bumped("0.999.0", "minor"), VersionError);
    throwsType(() => versioning.bumped("0.1.0", "huge"), VersionError);
  });
});

describe("fixture", () => {
  const t = new TempDir();
  const read = (path: string) => readFileSync(path, "utf8");

  test("setVersion rewrites every site", () => {
    const root = t.versionFixture();
    const before = new Map(versioning.SITES.map((site) => [site.path, read(join(root, site.path))]));
    const written = versioning.setVersion(root, "9.8.7");
    expect(written).toContain("VERSION");
    expect(versioning.readVersion(root)).toBe("9.8.7");
    expect(versioning.check(root)).toEqual([]);
    for (const name of ["apps/desktop", "apps/web"]) {
      const lock = JSON.parse(read(join(root, name, "package-lock.json")));
      expect([lock.version, lock.packages[""].version]).toEqual(["9.8.7", "9.8.7"]);
    }
    // Only the version changed: same number of lines.
    for (const [path, text] of before) expect(read(join(root, path)).split("\n").length).toBe(text.split("\n").length);
  });

  test("check reports a drifted manifest", () => {
    const root = t.versionFixture();
    const path = join(root, "apps/desktop/package.json");
    writeFileSync(path, read(path).replace('  "version": "', '  "version": "9'));
    const problems = versioning.check(root);
    expect(problems.length).toBe(1);
    expect(problems[0]).toContain("desktop package.json");
  });

  test("bump refuses inconsistent manifests and writes nothing", () => {
    const root = t.versionFixture();
    const lock = join(root, "apps/web/package-lock.json");
    writeFileSync(lock, read(lock).replace(`"version": "${REPO_VERSION}"`, '"version": "0.0.9"'));
    const snapshot = new Map(["VERSION", "apps/desktop/package.json"].map((p) => [p, read(join(root, p))]));
    throwsType(() => versioning.setVersion(root, versioning.bumped(REPO_VERSION, "patch")), VersionError);
    for (const [path, text] of snapshot) expect(read(join(root, path))).toBe(text);
  });

  test("Android must keep reading VERSION", () => {
    const root = t.versionFixture();
    const gradle = join(root, versioning.ANDROID_GRADLE);
    writeFileSync(gradle, read(gradle).replace('rootProject.file("../../VERSION")', '"0.1.0"'));
    expect(versioning.check(root).some((problem) => problem.includes("Android"))).toBe(true);
  });

  test("the Rust engine must keep reading VERSION", () => {
    const root = t.versionFixture();
    const source = join(root, versioning.ENGINE_VERSION_SOURCE);
    writeFileSync(source, read(source).replace(/include_str!\("[^"]*VERSION"\)/, '"0.1.0"'));
    expect(versioning.check(root).some((problem) => problem.includes("Rust engine"))).toBe(true);
  });
});
