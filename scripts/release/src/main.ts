/**
 * Bento local release tool (TypeScript, run by Bun; no dependencies). Runbook: docs/dev/releasing.md.
 *
 *     scripts/release/bento-release                      dry-run build into dist/release/<version>/
 *     scripts/release/bento-release build --release      strict release build
 *     scripts/release/bento-release publish              push signed tags, create the GitHub releases
 *     scripts/release/bento-release --help               every command
 */

import { main } from "./cli.ts";

process.exitCode = main();
