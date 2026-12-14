// ci.yml runs the Android job only for paths that can change the app. The app embeds the engine through bento-ffi,
// so the filter must list exactly bento-ffi and the workspace crates it depends on (normal and build dependencies).
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import path from "node:path";

const REPO = path.resolve(import.meta.dir, "../..");
const ENGINE = path.join(REPO, "apps/engine");

/** The globs under `android:` in the `filters:` block of ci.yml's `changes` job. */
function androidFilter(workflow: string): string[] {
  const lines = workflow.split("\n");
  const filters = lines.findIndex((line) => /^\s+filters: \|\s*$/.test(line));
  const start = lines.findIndex((line, index) => index > filters && /^\s+android:\s*$/.test(line));
  if (filters < 0 || start < 0) throw new Error("no android filter in ci.yml");
  const globs: string[] = [];
  for (const line of lines.slice(start + 1)) {
    const match = /^\s+- '([^']+)'\s*$/.exec(line);
    if (!match) break;
    globs.push(match[1]);
  }
  return globs;
}

type Manifest = Record<string, unknown>;

function manifest(file: string): Manifest {
  return Bun.TOML.parse(readFileSync(file, "utf8")) as Manifest;
}

function dependencyTables(crate: Manifest): Record<string, unknown>[] {
  const tables = [crate.dependencies, crate["build-dependencies"]];
  for (const target of Object.values((crate.target ?? {}) as Record<string, Manifest>)) {
    tables.push(target.dependencies, target["build-dependencies"]);
  }
  return tables.filter((table): table is Record<string, unknown> => Boolean(table));
}

/** Workspace crate directories `root` links, itself included (dev-dependencies do not reach the app). */
function linkedCrates(root: string): string[] {
  const workspace = manifest(path.join(ENGINE, "Cargo.toml"));
  const shared = ((workspace.workspace as Manifest | undefined)?.dependencies ?? {}) as Record<string, Manifest>;
  const seen = new Set<string>();
  const visit = (directory: string): void => {
    if (seen.has(directory)) return;
    seen.add(directory);
    const crate = manifest(path.join(ENGINE, "crates", directory, "Cargo.toml"));
    for (const table of dependencyTables(crate)) {
      for (const [name, spec] of Object.entries(table)) {
        if (typeof spec !== "object" || spec === null) continue;
        const entry = spec as Manifest;
        const local = typeof entry.path === "string" ? entry.path : entry.workspace ? shared[name]?.path : undefined;
        if (typeof local === "string") visit(path.basename(local));
      }
    }
  };
  visit(root);
  return [...seen].sort();
}

describe("ci.yml android path filter", () => {
  const filter = androidFilter(readFileSync(path.join(REPO, ".github/workflows/ci.yml"), "utf8"));

  test("lists exactly bento-ffi and the engine crates it links", () => {
    const crates = filter
      .map((glob) => /^apps\/engine\/crates\/([^/]+)\/\*\*$/.exec(glob)?.[1])
      .filter((crate): crate is string => Boolean(crate))
      .sort();
    expect(crates).toEqual(linkedCrates("bento-ffi"));
  });

  test("leaves out the crates the app never links", () => {
    expect(linkedCrates("bento-ffi")).not.toContain("bento-cli");
    expect(linkedCrates("bento-ffi")).not.toContain("bento-ocr");
    expect(filter).not.toContain("apps/engine/**");
  });

  test("keeps the workspace manifests, the lockfile and the HTTP contract", () => {
    for (const glob of [
      "apps/android/**",
      "apps/engine/Cargo.toml",
      "apps/engine/Cargo.lock",
      "apps/engine/contracts/**",
      "scripts/build-android-engine.sh",
    ]) {
      expect(filter).toContain(glob);
    }
  });
});
