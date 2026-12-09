/**
 * Importing artifacts built on other machines, signed tags, and the explicit publish step.
 *
 * `publish` is the only code path that talks to GitHub for a product release built locally. It refuses dry-run
 * output, checks every checksum and signature again, pushes the signed tags, creates each release as a draft,
 * compares the uploaded inventory with the local one and only then publishes the draft.
 */

import { spawnSync } from "node:child_process";
import { basename, join } from "node:path";
import {
  ALLOWED_SIGNERS,
  type ChannelInfo,
  channelDir,
  finalize,
  loadReport,
  type Report,
  signedTagAt,
} from "./build.ts";
import { ReleaseError, SigningError } from "./errors.ts";
import { confirm, gh, githubAssetName, gitPushTag, REPOSITORY, releaseExists } from "./github.ts";
import * as inventory from "./inventory.ts";
import { say } from "./runner.ts";
import * as signing from "./signing.ts";
import { chmod, copyFile, exists, filesIn, git, isDir, isFile, mkdirp, readText, resolvePath, sorted } from "./util.ts";

export { githubAssetName, REPOSITORY };

// ---------------------------------------------------------------------------------------------- import

/** Adds the output of `bento-release build` on another machine (its dist/release/<version>/ folder). */
export function importArtifacts(
  root: string,
  out: string,
  version: string,
  sources: string[],
  key: string | null,
  replace = false,
): Record<string, ChannelInfo> {
  const targetReport = join(out, "report.json");
  if (!isFile(targetReport))
    throw new ReleaseError(`${out} has no report.json: run \`bento-release build\` here first`);
  const report: Report = loadReport(targetReport);
  for (const source of sources) {
    const sourceReport = join(source, "report.json");
    if (!isFile(sourceReport))
      throw new ReleaseError(`${source} is not a bento-release output folder (no report.json)`);
    const other = loadReport(sourceReport);
    if (other.version !== version) throw new ReleaseError(`${source} is version ${other.version}, not ${version}`);
    if (other.commit !== report.commit) {
      throw new ReleaseError(
        `${source} was built from ${other.commit.slice(0, 10)}, this release from ${report.commit.slice(0, 10)}`,
      );
    }
    if (other.mode !== report.mode) {
      throw new ReleaseError(`${source} is a ${other.mode} build; this release is a ${report.mode} build`);
    }
    const failed = Object.entries(other.components)
      .filter(([, info]) => info.status !== "built")
      .map(([name]) => name);
    if (failed.length) throw new ReleaseError(`${source} has failed components: ${failed.join(", ")}`);
    const copied: string[] = [];
    for (const channel of [inventory.PRODUCT, inventory.ANDROID]) {
      const origin = channelDir(source, channel, version);
      if (!isDir(origin)) continue;
      const problems = signing.checkSums(origin);
      if (problems.length) throw new ReleaseError(`${origin}: transfer check failed: ${problems.join("; ")}`);
      const destination = channelDir(out, channel, version);
      mkdirp(destination);
      for (const path of signing.assetFiles(origin)) {
        const name = basename(path);
        const owner = inventory.classify(name, version);
        if (owner === null || owner.channel !== channel) {
          throw new ReleaseError(`${name} is not part of a ${inventory.tagFor(channel, version)} release`);
        }
        const existing = join(destination, name);
        if (exists(existing) && signing.sha256(existing) !== signing.sha256(path) && !replace) {
          throw new ReleaseError(`${name} already exists with different content (use --replace to overwrite)`);
        }
        copyFile(path, existing);
        chmod(existing, 0o644);
        copied.push(name);
      }
    }
    report.imported.push({ from: source, host: other.host, files: copied.length });
    for (const [name, info] of Object.entries(other.components)) {
      report.components[name] = { ...info, status: "imported" };
    }
    say(`imported ${copied.length} files built on ${other.host}`);
  }
  return finalize(root, out, version, report, key, report.mode === "release");
}

// ---------------------------------------------------------------------------------------------- tags

export function releaseTitle(channel: string, version: string): string {
  return channel === inventory.PRODUCT ? `Bento ${version}` : `Bento para Android ${version}`;
}

/** Creates the signed, annotated tags at HEAD (local only; `publish` pushes them). */
export function createTags(root: string, version: string, channels: string[]): string[] {
  const commit = git(root, ["rev-parse", "HEAD"]);
  if (git(root, ["status", "--porcelain"])) throw new ReleaseError("the working tree is not clean");
  const created: string[] = [];
  for (const channel of channels) {
    const tag = inventory.tagFor(channel, version);
    if (git(root, ["rev-parse", "-q", "--verify", `refs/tags/${tag}`], false)) {
      const problems = signedTagAt(root, tag, commit);
      if (problems.length) throw new ReleaseError(problems.join("; "));
      say(`${tag} already exists, signed, at HEAD`);
      continue;
    }
    // `git tag -s` signs with the configured key (gpg.format=ssh with user.signingkey, or GPG).
    const result = spawnSync("git", ["-C", root, "tag", "-s", tag, "-m", releaseTitle(channel, version), commit], {
      stdio: "inherit",
    });
    if (result.status !== 0) {
      throw new ReleaseError(`git tag -s ${tag} failed (configure user.signingkey; see docs/dev/releasing.md)`);
    }
    created.push(tag);
  }
  return created;
}

// ---------------------------------------------------------------------------------------------- publish

export function publishProblems(
  root: string,
  out: string,
  version: string,
  channels: string[],
  allowMissing: ReadonlySet<string>,
): string[] {
  const reportPath = join(out, "report.json");
  if (!isFile(reportPath)) return [`${out} has no report.json: build first`];
  const data = JSON.parse(readText(reportPath)) as Report;
  const problems: string[] = [];
  if (data.mode !== "release") problems.push("this is a dry-run build; rebuild with `bento-release build --release`");
  const commit = git(root, ["rev-parse", "HEAD"]);
  if (data.commit !== commit) {
    problems.push(`the build is from ${data.commit.slice(0, 10)}, HEAD is ${commit.slice(0, 10)}`);
  }
  if (data.dirty) problems.push("the build was made from a dirty working tree");
  if (git(root, ["status", "--porcelain"])) problems.push("the working tree is not clean");
  const failed = Object.entries(data.components)
    .filter(([, info]) => info.status === "failed")
    .map(([name]) => name);
  if (failed.length) problems.push(`failed components: ${failed.join(", ")}`);
  const allowed = join(root, ALLOWED_SIGNERS);
  for (const channel of channels) {
    const tag = inventory.tagFor(channel, version);
    const directory = channelDir(out, channel, version);
    if (!isDir(directory)) {
      problems.push(`${tag}: no assets in ${directory}`);
      continue;
    }
    problems.push(...signing.checkSums(directory).map((problem) => `${tag}: ${problem}`));
    try {
      signing.verify(directory, allowed);
    } catch (error) {
      if (!(error instanceof SigningError)) throw error;
      problems.push(`${tag}: ${error.message}`);
    }
    const names = filesIn(directory).map((path) => basename(path));
    for (const [targetId, patterns] of Object.entries(inventory.missing(names, channel, version))) {
      if (!allowMissing.has(targetId)) {
        problems.push(
          `${tag}: ${targetId} is missing (${patterns.join(", ")}); build it or pass --allow-missing ${targetId}`,
        );
      }
    }
    const unsigned = inventory.unsignedManifests(names);
    if (unsigned.length) problems.push(`${tag}: update manifests without signature: ${unsigned.join(", ")}`);
    const unknown = sorted(names.filter((n) => !signing.EXCLUDED.has(n) && inventory.classify(n, version) === null));
    if (unknown.length) problems.push(`${tag}: files outside the inventory: ${unknown.join(", ")}`);
    problems.push(...signedTagAt(root, tag, commit));
    if (!isFile(join(out, "notes", `${tag}.md`))) problems.push(`${tag}: release notes are missing`);
  }
  return problems;
}

export interface PublishOptions {
  allowMissing: ReadonlySet<string>;
  assumeYes: boolean;
  remote?: string;
}

export function publish(root: string, out: string, version: string, channels: string[], options: PublishOptions): void {
  const remote = options.remote ?? "origin";
  const problems = publishProblems(root, out, version, channels, options.allowMissing);
  if (problems.length) throw new ReleaseError(`refusing to publish:\n  - ${problems.join("\n  - ")}`);
  const plan = channels.map((channel) => {
    const tag = inventory.tagFor(channel, version);
    return { channel, tag, files: filesIn(channelDir(out, channel, version)) };
  });
  say("about to publish (this is public and cannot be undone cleanly):");
  for (const { channel, tag, files } of plan) {
    say(
      `  git push ${remote} ${tag}; gh release create ${tag} (${files.length} assets, latest=${channel === inventory.PRODUCT ? "yes" : "no"})`,
    );
  }
  if (options.allowMissing.size) say(`  missing targets accepted: ${sorted(options.allowMissing).join(", ")}`);
  confirm(version, `Type the version (${version}) to publish: `, options.assumeYes);
  for (const { channel, tag, files } of plan) {
    if (releaseExists(tag)) {
      throw new ReleaseError(
        `release ${tag} already exists on GitHub; inspect it (a published release is never modified)`,
      );
    }
    gitPushTag(root, remote, tag);
    gh([
      "release",
      "create",
      tag,
      "--repo",
      REPOSITORY,
      "--verify-tag",
      "--draft",
      "--title",
      releaseTitle(channel, version),
      "--notes-file",
      join(out, "notes", `${tag}.md`),
      ...files,
    ]);
    const listed = JSON.parse(
      gh(["release", "view", tag, "--repo", REPOSITORY, "--json", "assets"], { capture: true }),
    ) as {
      assets?: { name: string; size: number }[];
    };
    const remoteAssets = new Map((listed.assets ?? []).map((asset) => [asset.name, asset.size]));
    const localAssets = new Map(files.map((path) => [githubAssetName(basename(path)), Bun.file(path).size]));
    if (!sameSizes(remoteAssets, localAssets)) {
      throw new ReleaseError(
        `${tag}: the uploaded draft does not match the local assets; inspect the draft before retrying`,
      );
    }
    const latest = channel === inventory.PRODUCT ? "--latest" : "--latest=false";
    gh(["release", "edit", tag, "--repo", REPOSITORY, "--draft=false", latest]);
    say(`published https://github.com/${REPOSITORY}/releases/tag/${tag}`);
  }
  say("next: update apps/site/site.config.json with the exact asset names (docs/dev/releasing.md)");
}

export function sameSizes(a: ReadonlyMap<string, unknown>, b: ReadonlyMap<string, unknown>): boolean {
  if (a.size !== b.size) return false;
  for (const [name, size] of a) if (!b.has(name) || b.get(name) !== size) return false;
  return true;
}

export function defaultSigningKey(argument?: string | null): string | null {
  const value = argument || process.env.BENTO_RELEASE_SIGNING_KEY || "";
  return value ? resolvePath(value) : null;
}
