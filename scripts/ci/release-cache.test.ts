// release-build.yml builds what gets signed. It may restore build caches, but only ones that release-cache.yml wrote
// on main (GitHub shows a tag run its own tag's caches and main's, never a pull request's or another branch's). These
// checks keep that true: release-build.yml saves nothing, and no other workflow writes the `release` cache keys.
import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const REPO = path.resolve(import.meta.dir, "../..");
const WORKFLOWS = path.join(REPO, ".github/workflows");
const read = (file: string) => readFileSync(path.join(WORKFLOWS, file), "utf8");
const BUILD = read("release-build.yml");
const WARM = read("release-cache.yml");

/** Markers of the cache keys release-build.yml restores. */
const RELEASE_KEYS = [/cache-prefix:\s*release\b/, /release-addons-/, /release-llama-/];

/** The `key:` of the llama-server cache step in a workflow. */
function llamaKey(workflow: string): string | undefined {
  return /key:\s*(release-llama-\S+.*)$/m.exec(workflow)?.[1]?.trim();
}

describe("release build caches", () => {
  test("release-build.yml never saves a cache", () => {
    // actions/cache saves on a miss; only its restore half may appear.
    expect(BUILD).not.toMatch(/uses:\s*actions\/cache@/);
    expect(BUILD).not.toMatch(/uses:\s*actions\/cache\/save@/);
    const rustCaches = BUILD.split(/uses:\s*Swatinem\/rust-cache@/).slice(1);
    expect(rustCaches.length).toBeGreaterThan(0);
    for (const block of rustCaches) expect(block.slice(0, 400)).toMatch(/save-if:\s*"false"/);
    const setups = BUILD.split(/uses:\s*\.\/\.github\/actions\/rust-engine-setup/).slice(1);
    expect(setups.length).toBeGreaterThan(0);
    for (const block of setups) expect(block.slice(0, 400)).toMatch(/save-cache:\s*"false"/);
  });

  test("release-build.yml restores what release-cache.yml warms", () => {
    expect(BUILD).toMatch(/cache-prefix:\s*release\b/);
    expect(WARM).toMatch(/cache-prefix:\s*release\b/);
    expect(BUILD).toMatch(/shared-key:\s*release-addons-\$\{\{ matrix\.id \}\}/);
    expect(WARM).toMatch(/shared-key:\s*release-addons-\$\{\{ matrix\.id \}\}/);
    expect(llamaKey(BUILD)).toBeDefined();
    expect(llamaKey(BUILD)).toBe(llamaKey(WARM));
  });

  test("release-cache.yml runs on main or by hand, never for pull requests", () => {
    expect(WARM).not.toMatch(/^\s*pull_request(_target)?:/m);
    expect(WARM).not.toMatch(/environment:/); // no secrets
  });

  test("no other workflow touches the release cache keys", () => {
    const others = readdirSync(WORKFLOWS).filter(
      (file) => file.endsWith(".yml") && file !== "release-build.yml" && file !== "release-cache.yml",
    );
    for (const file of others) {
      const text = read(file);
      for (const key of RELEASE_KEYS) expect({ file, uses: key.test(text) }).toEqual({ file, uses: false });
    }
  });
});
