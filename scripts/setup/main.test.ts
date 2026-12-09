import { expect, test } from "bun:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { engineBinary } from "../lib/engine";
import { DATA_DIRS, main } from "./main";

const hasEngine = (() => {
  try {
    return Boolean(engineBinary("bento-sidecar"));
  } catch {
    return false;
  }
})();

test.skipIf(!hasEngine)("creates the data directories and a migrated catalog", () => {
  const root = mkdtempSync(join(tmpdir(), "bento-setup-"));
  const saved = process.env.DATA_DIR;
  delete process.env.DATA_DIR;
  try {
    expect(main(root)).toBe(0);
    for (const child of DATA_DIRS) expect(existsSync(join(root, "data", child))).toBe(true);
    expect(existsSync(join(root, "data", "db", "bento.sqlite3"))).toBe(true);
  } finally {
    if (saved !== undefined) process.env.DATA_DIR = saved;
    rmSync(root, { recursive: true, force: true });
  }
});
