// Swatinem/rust-cache hashes every RUST*, CARGO*, CC*, CFLAGS*, CXX* and CMAKE* environment variable into its cache
// key. Workflows that share a cache through the android-setup or rust-engine-setup actions must therefore define the
// same RUST_TOOLCHAIN at the workflow level; otherwise each one computes a different key and every run of the other
// starts cold (ci.yml's Android job never found the cache that android.yml saved until 2026-12-28).
import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const REPO = path.resolve(import.meta.dir, "../..");
const WORKFLOWS = path.join(REPO, ".github/workflows");
const SHARED_CACHE_ACTIONS = ["./.github/actions/android-setup", "./.github/actions/rust-engine-setup"];

/** The value of `RUST_TOOLCHAIN` in the workflow's top-level `env:` block, if any. */
function workflowToolchain(workflow: string): string | undefined {
  const lines = workflow.split("\n");
  const start = lines.findIndex((line) => /^env:\s*$/.test(line));
  if (start < 0) return undefined;
  for (const line of lines.slice(start + 1)) {
    if (/^\S/.test(line)) break;
    const match = /^\s+RUST_TOOLCHAIN:\s*"([^"]+)"/.exec(line);
    if (match) return match[1];
  }
  return undefined;
}

const files = readdirSync(WORKFLOWS).filter((file) => file.endsWith(".yml"));
const sharing = files.filter((file) => {
  const text = readFileSync(path.join(WORKFLOWS, file), "utf8");
  return SHARED_CACHE_ACTIONS.some((action) => text.includes(`uses: ${action}`));
});
const expected = workflowToolchain(readFileSync(path.join(WORKFLOWS, "ci.yml"), "utf8"));

describe("rust-cache keys", () => {
  test("ci.yml defines RUST_TOOLCHAIN", () => {
    expect(expected).toBeDefined();
  });

  test("some workflows share the Rust caches", () => {
    expect(sharing.length).toBeGreaterThan(1);
  });

  for (const file of sharing) {
    test(`${file} defines the same RUST_TOOLCHAIN as ci.yml`, () => {
      expect(workflowToolchain(readFileSync(path.join(WORKFLOWS, file), "utf8"))).toBe(expected);
    });
  }
});
