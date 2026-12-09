/** The only way the tool talks to GitHub: the `gh` CLI (and `git push`), plus the typed confirmation. */

import { spawnSync } from "node:child_process";
import { ReleaseError } from "./errors.ts";
import { host } from "./runner.ts";
import { splitLines } from "./util.ts";

export const REPOSITORY = "invrnt/bento";

export interface GhOptions {
  /** Return stdout instead of letting it through to the terminal. */
  capture?: boolean;
  /** Also capture stderr and append its last line to the error message. */
  captureStderr?: boolean;
  /** Message when `gh` is not installed. */
  missing?: string;
}

export function gh(args: string[], options: GhOptions = {}): string {
  const tool = host.which("gh");
  if (!tool) throw new ReleaseError(options.missing ?? "the GitHub CLI (gh) is required to publish");
  const result = spawnSync(tool, args, {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
    stdio: ["inherit", options.capture ? "pipe" : "inherit", options.captureStderr ? "pipe" : "inherit"],
  });
  if (result.status !== 0) {
    const detail = splitLines((result.stderr ?? "").trim()).at(-1);
    const suffix = options.captureStderr && detail ? `: ${detail}` : "";
    throw new ReleaseError(`gh ${args.slice(0, 3).join(" ")} failed (exit ${result.status})${suffix}`);
  }
  return result.stdout ?? "";
}

/** `gh release view <tag>` succeeds (the release exists, draft or not). */
export function releaseExists(tag: string, repository = REPOSITORY): boolean {
  const tool = host.which("gh") ?? "gh";
  return spawnSync(tool, ["release", "view", tag, "--repo", repository], { stdio: "ignore" }).status === 0;
}

export function gitPushTag(root: string, remote: string, tag: string): void {
  const result = spawnSync("git", ["-C", root, "push", remote, `refs/tags/${tag}`], { stdio: "inherit" });
  if (result.status !== 0) throw new ReleaseError(`git push ${remote} ${tag} failed`);
}

/** The typed confirmation before anything public happens. */
export function confirm(expected: string, message: string, assumeYes: boolean): void {
  if (assumeYes) return;
  if (!process.stdin.isTTY) throw new ReleaseError("publishing needs --yes when stdin is not a terminal");
  if ((prompt(message) ?? "").trim() !== expected) throw new ReleaseError("not confirmed");
}

/** GitHub stores an asset whose name has spaces with dots instead; staging already removes spaces. */
export function githubAssetName(name: string): string {
  return name.replaceAll(" ", ".");
}
