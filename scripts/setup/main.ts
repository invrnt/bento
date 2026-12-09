/** `make setup`: create the local data directories and upgrade the SQLite catalog with the Rust engine. */

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { engineBinary, REPO_ROOT } from "../lib/engine";

export const DATA_DIRS = ["db", "cache", "uploads", "models", "journal", "config"] as const;

export function main(root = REPO_ROOT): number {
  const dataDir = join(root, "data");
  for (const child of DATA_DIRS) mkdirSync(join(dataDir, child), { recursive: true });
  const migrate = Bun.spawnSync([engineBinary("bento-sidecar"), "migrate"], {
    cwd: root,
    env: { ...process.env, DATA_DIR: process.env.DATA_DIR ?? dataDir },
    stdout: "inherit",
    stderr: "inherit",
  });
  if (migrate.exitCode !== 0) return migrate.exitCode ?? 1;
  console.log("Setup complete: data directories are present and SQLite migrations are current.");
  return 0;
}

if (import.meta.main) process.exit(main());
