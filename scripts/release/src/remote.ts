/**
 * Thin-signer remote release (`bento-release publish-remote`).
 *
 * Cloud runners (`release-build.yml`) compile the ~2.3 GB of desktop, CLI, addon, SBOM and unsigned Android
 * artifacts and stage the unsigned product assets into a Draft GitHub Release. This module never downloads or
 * uploads those multi-gigabyte binaries: it verifies CI evidence and every draft asset's SHA-256 digest from
 * GitHub's API against `SHA256SUMS-staged`, signs only the update manifests and unified `SHA256SUMS` locally,
 * uploads the tiny signature files, re-verifies every remote digest, and publishes. For Android it downloads only
 * the unsigned APKs + SBOMs, signs them locally with `apps/android/scripts/release.sh --sign-only`, creates and
 * verifies the `android-vX.Y.Z` draft release, and publishes with `--latest=false`.
 */

import { spawnSync } from "node:child_process";
import { cpSync, realpathSync } from "node:fs";
import { basename, delimiter, dirname, join, resolve, sep } from "node:path";
import {
  ALLOWED_SIGNERS,
  channelDir,
  copyInto,
  ciEvidenceProblems as localCiEvidenceProblems,
  releaseNotesDocument,
  signedTagAt,
  signUpdateManifests,
  updateKeyText,
} from "./build.ts";
import * as changelog from "./changelog.ts";
import { ChangelogError, ReleaseError, SigningError } from "./errors.ts";
import { confirm, gh, githubAssetName, gitPushTag, REPOSITORY } from "./github.ts";
import * as inventory from "./inventory.ts";
import { sameSizes } from "./publish.ts";
import { type Env, host, say } from "./runner.ts";
import * as signing from "./signing.ts";
import {
  chmod,
  copyFile,
  exists,
  expandUser,
  filesIn,
  git,
  isDir,
  isFile,
  isSymlink,
  mkdirp,
  readText,
  rmrf,
  sorted,
  splitLines,
  writeText,
} from "./util.ts";

export { REPOSITORY };
export const CI_WORKFLOWS = ["ci.yml", "android.yml", "android-journeys.yml"] as const;
export const RELEASE_WORKFLOW = "release-build.yml";
export const METADATA_ARTIFACT = "release-metadata";
export const ANDROID_ARTIFACT = "android-unsigned-apks";

const HEX_SHA = /^[0-9a-fA-F]{7,40}$/;
const HEX_SHA256 = /^[0-9a-f]{64}$/;
const ANDROID_KEYSTORE_ENV = [
  "BENTO_ANDROID_KEYSTORE",
  "BENTO_ANDROID_KEYSTORE_PASSWORD",
  "BENTO_ANDROID_KEY_ALIAS",
  "BENTO_ANDROID_KEY_PASSWORD",
] as const;

// biome-ignore lint/suspicious/noExplicitAny: GitHub API payloads are checked field by field.
type Json = any;

// ---------------------------------------------------------------------------------------------- gh helpers

function ghRemote(args: string[], capture = false): string {
  return gh(args, { capture, captureStderr: capture, missing: "the GitHub CLI (gh) is required for remote releases" });
}

function ghApi(endpoint: string): Json {
  const raw = ghRemote(["api", endpoint], true);
  try {
    return JSON.parse(raw);
  } catch (error) {
    throw new ReleaseError(`gh api ${endpoint} returned invalid JSON: ${(error as Error).message}`);
  }
}

/**
 * Finds a release (including drafts) by tag via the list endpoint.
 * `GET /repos/{owner}/{repo}/releases/tags/{tag}` returns 404 for drafts, so draft discovery must
 * query the releases list endpoint.
 */
function findReleaseByTag(tag: string, repository = REPOSITORY): Json | null {
  const releases = ghApi(`repos/${repository}/releases?per_page=30`);
  if (!Array.isArray(releases)) throw new ReleaseError(`unexpected response from GitHub releases API for ${tag}`);
  const matches = releases.filter((rel) => isObject(rel) && rel.tag_name === tag);
  if (matches.length > 1) {
    throw new ReleaseError(`multiple GitHub releases found for tag ${tag}; clean up duplicate drafts first`);
  }
  return matches[0] ?? null;
}

function isObject(value: unknown): value is Record<string, Json> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** `{asset_name: sha256_hex}` from a GitHub release payload; refuses missing/invalid digests. */
export function extractRemoteDigests(release: Json, tag: string): Map<string, string> {
  const digests = new Map<string, string>();
  for (const asset of release.assets ?? []) {
    if (!isObject(asset)) throw new ReleaseError(`${tag}: malformed asset entry in GitHub release response`);
    const name = asset.name;
    if (typeof name !== "string" || !name) throw new ReleaseError(`${tag}: release asset is missing a name`);
    if (digests.has(name)) throw new ReleaseError(`${tag}: duplicate release asset ${name}`);
    const digest = asset.digest;
    if (typeof digest !== "string" || !digest.startsWith("sha256:")) {
      throw new ReleaseError(`${tag}: asset ${name} is missing a sha256 digest from GitHub`);
    }
    const hex = digest.slice("sha256:".length).toLowerCase();
    if (!HEX_SHA256.test(hex)) throw new ReleaseError(`${tag}: asset ${name} has an invalid sha256 digest from GitHub`);
    digests.set(name, hex);
  }
  return digests;
}

function nodeEnv(): Env {
  const env: Env = { ...process.env };
  const nodeDir = host.findNodeDir();
  if (nodeDir) env.PATH = nodeDir + delimiter + (env.PATH ?? "");
  return env;
}

function failWith(heading: string, problems: string[]): never {
  throw new ReleaseError(`${heading}:\n  - ${problems.join("\n  - ")}`);
}

// ---------------------------------------------------------------------------------------------- CI evidence

/**
 * Verifies each required GitHub Actions workflow has a completed success run for `commit` or its tree.
 *
 * A run matches when its head commit is `commit` or has the same git tree. That is how the runs of a release pull
 * request count for the squash-merged commit on main: an up-to-date branch squashes to the very same tree, so the
 * code is byte for byte what was tested. The tree comes from the run's `head_commit.tree_id` (a pull request's head
 * commit is not in a clone of main), or from the local repository when the API leaves it out. Only runs of this
 * repository count: a fork's run of the same tree would have had its workflow files under the fork's control.
 */
export function actionsCiEvidenceProblems(
  root: string,
  commit: string,
  workflows: readonly string[] = CI_WORKFLOWS,
  repository = REPOSITORY,
): string[] {
  const tree = git(root, ["rev-parse", `${commit}^{tree}`]);
  const treeCache = new Map<string, string>([[commit, tree]]);
  const localTree = (sha: string): string => {
    if (!treeCache.has(sha)) treeCache.set(sha, git(root, ["rev-parse", "-q", "--verify", `${sha}^{tree}`], false));
    return treeCache.get(sha) ?? "";
  };
  const matchesCommitOrTree = (run: Record<string, Json>): boolean => {
    const sha = String(run.head_sha ?? "");
    if (!sha || !HEX_SHA.test(sha)) return false;
    const headRepository = isObject(run.head_repository) ? String(run.head_repository.full_name ?? "") : "";
    if (headRepository && headRepository.toLowerCase() !== repository.toLowerCase()) return false;
    if (sha === commit) return true;
    const reported = isObject(run.head_commit) ? String(run.head_commit.tree_id ?? "") : "";
    const candidate = HEX_SHA.test(reported) ? reported : localTree(sha);
    return Boolean(candidate) && candidate === tree;
  };
  const problems: string[] = [];
  for (const workflow of workflows) {
    let data: Json;
    try {
      data = ghApi(`repos/${repository}/actions/workflows/${workflow}/runs?per_page=50`);
    } catch (error) {
      if (!(error instanceof ReleaseError)) throw error;
      problems.push(`GitHub Actions ${workflow}: ${error.message}`);
      continue;
    }
    const runs: Json[] = isObject(data) && Array.isArray(data.workflow_runs) ? data.workflow_runs : [];
    const matching = runs.filter((run) => isObject(run) && matchesCommitOrTree(run));
    if (matching.some((run) => run.status === "completed" && run.conclusion === "success")) continue;
    if (matching.length) {
      const latest = matching[0];
      problems.push(
        `GitHub Actions ${workflow}: latest run for ${commit.slice(0, 10)} is ` +
          `${latest.status}/${latest.conclusion}, not completed/success`,
      );
    } else {
      problems.push(
        `GitHub Actions ${workflow}: no completed successful run for ${commit.slice(0, 10)} (tree ${tree.slice(0, 10)})`,
      );
    }
  }
  return problems;
}

/** Passes if either local CI evidence or GitHub Actions CI evidence has a PASS for `commit` (or its tree). */
export function ciEvidenceProblems(
  root: string,
  commit: string,
  options: { evidence?: string; workflows?: readonly string[]; repository?: string } = {},
): string[] {
  const local = localCiEvidenceProblems(root, commit, options.evidence);
  if (!local.length) return [];
  const actions = actionsCiEvidenceProblems(root, commit, options.workflows, options.repository);
  if (!actions.length) return [];
  return [...actions, `local CI fallback: ${local.join("; ")}`];
}

// ---------------------------------------------------------------------------------------------- release run discovery

/** Finds and verifies the completed, successful `release-build.yml` run for `commit`. */
export function resolveReleaseRun(
  commit: string,
  version: string,
  runId?: string | number | null,
  repository = REPOSITORY,
  workflow = RELEASE_WORKFLOW,
): Json {
  if (runId !== undefined && runId !== null) {
    const id = String(runId).trim();
    if (!/^\d+$/.test(id)) throw new ReleaseError(`invalid workflow run id: ${runId}`);
    const run = ghApi(`repos/${repository}/actions/runs/${id}`);
    if (!isObject(run)) throw new ReleaseError(`unexpected response for workflow run ${id}`);
    const path = String(run.path ?? "");
    if (path && !path.endsWith(workflow)) throw new ReleaseError(`workflow run ${id} is ${path}, expected ${workflow}`);
    if (run.status !== "completed" || run.conclusion !== "success") {
      throw new ReleaseError(`workflow run ${id} is ${run.status}/${run.conclusion}, expected completed/success`);
    }
    if (run.head_sha !== commit) {
      throw new ReleaseError(
        `workflow run ${id} is for commit ${String(run.head_sha ?? "").slice(0, 10)}, expected HEAD ${commit.slice(0, 10)}`,
      );
    }
    return run;
  }
  const data = ghApi(`repos/${repository}/actions/workflows/${workflow}/runs?per_page=20`);
  const runs: Json[] = isObject(data) && Array.isArray(data.workflow_runs) ? data.workflow_runs : [];
  const matching = runs.filter((run) => isObject(run) && run.head_sha === commit);
  const success = matching.find((run) => run.status === "completed" && run.conclusion === "success");
  if (success) return success;
  if (matching.length) {
    const latest = matching[0];
    throw new ReleaseError(
      `latest ${workflow} run for v${version} (${commit.slice(0, 10)}) is ` +
        `${latest.status}/${latest.conclusion}, not completed/success`,
    );
  }
  throw new ReleaseError(`no ${workflow} run found for v${version} at HEAD ${commit.slice(0, 10)}`);
}

// ---------------------------------------------------------------------------------------------- metadata validation

/** Validates `manifest.json` (if present), every `reports/*.json`, and parses `SHA256SUMS-staged`. */
export function validateReleaseMetadata(metadataDir: string, version: string, commit: string): Map<string, string> {
  const problems: string[] = [];
  const manifestPath = join(metadataDir, "manifest.json");
  if (isFile(manifestPath)) {
    let manifest: Json;
    let parsed = true;
    try {
      manifest = JSON.parse(readText(manifestPath));
    } catch (error) {
      problems.push(`manifest.json is invalid JSON: ${(error as Error).message}`);
      parsed = false;
    }
    if (parsed) {
      if (!isObject(manifest)) {
        problems.push("manifest.json must be a JSON object");
      } else {
        if ("version" in manifest && manifest.version !== version) {
          problems.push(`manifest.json is version ${manifest.version}, expected ${version}`);
        }
        if ("commit" in manifest && manifest.commit !== commit) {
          problems.push(
            `manifest.json is for commit ${String(manifest.commit).slice(0, 10)}, expected ${commit.slice(0, 10)}`,
          );
        }
        if ("mode" in manifest && manifest.mode !== "release") {
          problems.push(`manifest.json mode is ${manifest.mode}, expected release`);
        }
      }
    }
  }

  const reportsDir = join(metadataDir, "reports");
  const reportFiles = isDir(reportsDir) ? filesIn(reportsDir).filter((path) => path.endsWith(".json")) : [];
  if (!reportFiles.length) problems.push(`${METADATA_ARTIFACT} contains no reports/*.json`);
  for (const reportFile of reportFiles) {
    const name = basename(reportFile);
    let data: Json;
    try {
      data = JSON.parse(readText(reportFile));
    } catch (error) {
      problems.push(`${name}: invalid JSON (${(error as Error).message})`);
      continue;
    }
    if (!isObject(data)) {
      problems.push(`${name}: report must be a JSON object`);
      continue;
    }
    if (data.version !== version) problems.push(`${name}: version is ${data.version}, expected ${version}`);
    if (data.commit !== commit) {
      problems.push(`${name}: commit is ${String(data.commit ?? "").slice(0, 10)}, expected ${commit.slice(0, 10)}`);
    }
    if (data.mode !== "release") problems.push(`${name}: mode is ${data.mode}, expected release`);
    if (data.dirty) problems.push(`${name}: built from a dirty working tree`);
    const components = data.components;
    if (!isObject(components)) {
      problems.push(`${name}: missing components map`);
      continue;
    }
    const failed = Object.entries(components)
      .filter(([, info]) => !isObject(info) || !["built", "imported"].includes(info.status))
      .map(([component]) => component);
    if (failed.length) problems.push(`${name}: failed or unbuilt components: ${sorted(failed).join(", ")}`);
  }

  const stagedPath = join(metadataDir, "SHA256SUMS-staged");
  if (!isFile(stagedPath)) {
    problems.push(`${METADATA_ARTIFACT} is missing SHA256SUMS-staged`);
    failWith("metadata validation failed", problems);
  }
  let rawStaged: Map<string, string>;
  try {
    rawStaged = signing.parseSums(readText(stagedPath));
  } catch (error) {
    if (!(error instanceof SigningError)) throw error;
    problems.push(`SHA256SUMS-staged: ${error.message}`);
    failWith("metadata validation failed", problems);
  }
  if (!rawStaged.size) problems.push("SHA256SUMS-staged is empty");

  const staged = new Map<string, string>();
  const seenLower = new Map<string, string>();
  for (const [rawName, digest] of rawStaged) {
    const name = githubAssetName(rawName);
    if (signing.EXCLUDED.has(name)) {
      problems.push(`SHA256SUMS-staged must not list excluded file ${name}`);
      continue;
    }
    if (name.endsWith(".sig") && inventory.UPDATE_MANIFEST.test(name.slice(0, -4))) {
      problems.push(`SHA256SUMS-staged must not list pre-signed manifest signature ${name}`);
      continue;
    }
    const owner = inventory.classify(name, version);
    if (owner === null || owner.channel !== inventory.PRODUCT) {
      problems.push(`SHA256SUMS-staged lists unknown or non-product asset ${name}`);
      continue;
    }
    const key = name.toLowerCase();
    const other = seenLower.get(key);
    if (other !== undefined) {
      problems.push(`SHA256SUMS-staged has colliding asset names: ${other} and ${name}`);
      continue;
    }
    seenLower.set(key, name);
    staged.set(name, digest.toLowerCase());
  }
  if (problems.length) failWith("metadata validation failed", problems);
  return staged;
}

/** Parses `<sha256>  <relative-path>` lines, allowing subdirectories like `mapping/...` without traversal. */
export function parseRelativeSums(text: string, label: string): Map<string, string> {
  const entries = new Map<string, string>();
  splitLines(text).forEach((line, index) => {
    if (!line.trim()) return;
    const separator = line.indexOf("  ");
    const digest = separator < 0 ? line : line.slice(0, separator);
    let name = separator < 0 ? "" : line.slice(separator + 2);
    if (name.startsWith("*")) name = name.slice(1);
    if (
      separator < 0 ||
      !HEX_SHA256.test(digest) ||
      !name ||
      name.includes("\\") ||
      name.startsWith("/") ||
      name.split("/").some((part) => part === "" || part === "." || part === "..")
    ) {
      throw new ReleaseError(`${label} line ${index + 1} is not \`<sha256>  <relative-file>\``);
    }
    if (entries.has(name)) throw new ReleaseError(`${label} lists ${name} twice`);
    entries.set(name, digest);
  });
  return entries;
}

/** Verifies every path in `entries` is a regular file inside `directory` matching its SHA-256. */
export function verifyRelativeSums(directory: string, entries: Map<string, string>, label: string): void {
  const base = realpathSync(directory);
  const top = resolve(directory);
  const problems: string[] = [];
  for (const [relPath, expected] of entries) {
    const candidate = resolve(directory, relPath);
    // Refuse symlinks at the file or any intermediate directory inside `directory`.
    let symlinked = false;
    for (let current = candidate; current !== top && dirname(current) !== current; current = dirname(current)) {
      if (isSymlink(current)) {
        symlinked = true;
        break;
      }
    }
    if (symlinked) {
      problems.push(`${relPath} must not be a symlink`);
      continue;
    }
    const resolved = exists(candidate) ? realpathSync(candidate) : candidate;
    if (resolved !== base && !resolved.startsWith(base + sep)) {
      problems.push(`${relPath} escapes ${directory}`);
      continue;
    }
    if (!isFile(candidate)) {
      problems.push(`${relPath} is listed in ${label} but missing`);
      continue;
    }
    if (Bun.file(candidate).size === 0) {
      problems.push(`${relPath} is empty`);
      continue;
    }
    const actual = signing.sha256(candidate);
    if (actual !== expected) {
      problems.push(
        `${relPath} does not match ${label} (got ${actual.slice(0, 12)}, expected ${expected.slice(0, 12)})`,
      );
    }
  }
  if (problems.length) failWith(`${label} verification failed`, problems);
}

/** Writes `SHA256SUMS` from a `{filename: sha256}` map without requiring the files on disk. */
export function writeSumsFromMap(directory: string, hashes: Map<string, string>): string {
  const names = sorted([...hashes.keys()].filter((name) => !signing.EXCLUDED.has(name)));
  if (!names.length) throw new ReleaseError("no assets to record in SHA256SUMS");
  const output = join(directory, signing.SUMS);
  writeText(output, names.map((name) => `${hashes.get(name)}  ${name}\n`).join(""));
  rmrf(join(directory, signing.SIGNATURE));
  return output;
}

function diffDigests(actual: Map<string, string>, expected: Map<string, string>, tag: string): string[] {
  const actualNames = sorted(actual.keys());
  const expectedNames = sorted(expected.keys());
  return [
    ...expectedNames.filter((n) => !actual.has(n)).map((n) => `${tag}: ${n} is missing on the GitHub draft release`),
    ...actualNames
      .filter((n) => !expected.has(n))
      .map((n) => `${tag}: unexpected extra asset ${n} on the GitHub draft release`),
    ...actualNames
      .filter((n) => expected.has(n) && actual.get(n) !== expected.get(n))
      .map(
        (n) =>
          `${tag}: ${n} digest mismatch (GitHub ${actual.get(n)?.slice(0, 12)} != expected ${expected.get(n)?.slice(0, 12)})`,
      ),
  ];
}

// ---------------------------------------------------------------------------------------------- product thin-signer

function keyProblems(root: string, signingKey: string | null, problems: string[]): string | null {
  if (!signing.allowedSignersEntries(join(root, ALLOWED_SIGNERS)).length)
    problems.push(`${ALLOWED_SIGNERS} has no release key`);
  if (signingKey === null) problems.push("pass --signing-key or set BENTO_RELEASE_SIGNING_KEY");
  else if (!isFile(signingKey)) problems.push(`signing key not found: ${signingKey}`);
  try {
    const updateKey = updateKeyText();
    if (updateKey === null) problems.push("set BENTO_UPDATE_SIGNING_KEY_FILE or BENTO_UPDATE_SIGNING_KEY");
    return updateKey;
  } catch (error) {
    if (!(error instanceof ReleaseError)) throw error;
    problems.push(error.message);
    return null;
  }
}

function productPreflight(
  root: string,
  version: string,
  commit: string,
  signingKey: string | null,
  skipCiEvidence: boolean,
  repository: string,
): string {
  const tag = inventory.tagFor(inventory.PRODUCT, version);
  const problems: string[] = [];
  if (git(root, ["status", "--porcelain"])) problems.push("the working tree is not clean");
  problems.push(...signedTagAt(root, tag, commit));
  const updateKey = keyProblems(root, signingKey, problems);
  if (!skipCiEvidence) problems.push(...ciEvidenceProblems(root, commit, { repository }));
  if (problems.length) failWith("refusing to publish remote product release", problems);
  return updateKey as string;
}

function findMetadataManifests(metadataDir: string, tag: string): Map<string, string> {
  const pick = (directory: string) =>
    new Map(
      filesIn(directory)
        .filter((path) => inventory.DESKTOP_UPDATE_MANIFEST.test(basename(path)))
        .map((path) => [basename(path), path]),
    );
  const found = pick(metadataDir);
  if (found.size) return found;
  const nested = join(metadataDir, tag);
  return isDir(nested) ? pick(nested) : new Map();
}

export interface RemoteOptions {
  runId?: string | number | null;
  signingKey?: string | null;
  allowMissing?: ReadonlySet<string>;
  skipCiEvidence?: boolean;
  assumeYes?: boolean;
  remote?: string;
  repository?: string;
}

/** Thin-signer publish for `v<version>`: verifies remote draft digests, signs locally, publishes. */
export function publishRemoteProduct(root: string, out: string, version: string, options: RemoteOptions = {}): void {
  const allow = options.allowMissing ?? new Set<string>();
  const repository = options.repository ?? REPOSITORY;
  const signingKey = options.signingKey ?? null;
  const commit = git(root, ["rev-parse", "HEAD"]);
  const tag = inventory.tagFor(inventory.PRODUCT, version);
  const updateKey = productPreflight(root, version, commit, signingKey, Boolean(options.skipCiEvidence), repository);
  const key = signingKey as string;

  const run = resolveReleaseRun(commit, version, options.runId, repository);
  const runId = String(run.id);

  const work = join(out, "work");
  const metadataDir = join(work, "metadata");
  const signDir = join(work, "sign");
  rmrf(metadataDir);
  rmrf(signDir);
  mkdirp(metadataDir);
  mkdirp(signDir);

  ghRemote(["run", "download", runId, "-n", METADATA_ARTIFACT, "-D", metadataDir, "--repo", repository]);
  const expectedStaged = validateReleaseMetadata(metadataDir, version, commit);

  const draft = findReleaseByTag(tag, repository);
  if (draft === null) throw new ReleaseError(`no draft GitHub release found for ${tag}`);
  if (!draft.draft)
    throw new ReleaseError(`release ${tag} is already published on GitHub (draft=false); never modifying it`);

  const remoteDigests = extractRemoteDigests(draft, tag);
  const problems = diffDigests(remoteDigests, expectedStaged, tag);
  for (const name of sorted(remoteDigests.keys())) {
    const owner = inventory.classify(name, version);
    if (owner === null || owner.channel !== inventory.PRODUCT) {
      problems.push(`${tag}: draft release asset ${name} is outside the product inventory`);
    }
  }
  for (const [targetId, patterns] of Object.entries(
    inventory.missing(remoteDigests.keys(), inventory.PRODUCT, version),
  )) {
    if (!allow.has(targetId)) {
      problems.push(
        `${tag}: ${targetId} is missing (${patterns.join(", ")}); build it or pass --allow-missing ${targetId}`,
      );
    }
  }
  if (problems.length) failWith("draft release verification failed", problems);

  const remoteManifests = sorted(
    [...remoteDigests.keys()].filter((name) => inventory.DESKTOP_UPDATE_MANIFEST.test(name)),
  );
  const localManifests = findMetadataManifests(metadataDir, tag);
  const manifestProblems = [
    ...remoteManifests
      .filter((name) => !localManifests.has(name))
      .map((name) => `${tag}: ${name} is on the draft release but missing from ${METADATA_ARTIFACT}`),
    ...sorted(localManifests.keys())
      .filter((name) => !remoteManifests.includes(name))
      .map((name) => `${tag}: ${name} is in ${METADATA_ARTIFACT} but missing from the draft release`),
  ];
  for (const name of remoteManifests.filter((name) => localManifests.has(name))) {
    const localSha = signing.sha256(localManifests.get(name) as string);
    if (localSha !== remoteDigests.get(name)) {
      manifestProblems.push(
        `${tag}: ${name} in ${METADATA_ARTIFACT} (${localSha.slice(0, 12)}) does not match ` +
          `draft release asset (${remoteDigests.get(name)?.slice(0, 12)})`,
      );
    }
  }
  if (manifestProblems.length) failWith("update manifest verification failed", manifestProblems);

  for (const name of remoteManifests) copyFile(localManifests.get(name) as string, join(signDir, name));
  if (remoteManifests.length) signUpdateManifests(root, signDir, updateKey, nodeEnv());

  const sigFiles = filesIn(signDir).filter((path) => /^bento-update-.*\.json\.sig$/.test(basename(path)));
  const combined = new Map(remoteDigests);
  for (const path of sigFiles) combined.set(basename(path), signing.sha256(path));
  const unsigned = inventory.unsignedManifests(combined.keys());
  if (unsigned.length)
    throw new ReleaseError(`${tag}: update manifests still without signature: ${unsigned.join(", ")}`);

  const sumsPath = writeSumsFromMap(signDir, combined);
  const sigPath = signing.sign(signDir, key);
  signing.verify(signDir, join(root, ALLOWED_SIGNERS));

  const uploadFiles = [...sigFiles, sumsPath, sigPath];
  // Keep a local record of the signed metadata in dist/release/<version>/v<version>/.
  const productDir = channelDir(out, inventory.PRODUCT, version);
  mkdirp(productDir);
  for (const path of uploadFiles) {
    copyFile(path, join(productDir, basename(path)));
    chmod(join(productDir, basename(path)), 0o644);
  }

  say("about to sign and publish remote product release (this is public and cannot be undone cleanly):");
  say(
    `  gh release upload ${tag} (${uploadFiles.length} signed files from run ${runId}); ` +
      `gh release edit ${tag} --draft=false --latest`,
  );
  if (allow.size) say(`  missing targets accepted: ${sorted(allow).join(", ")}`);
  confirm(version, `Type the version (${version}) to publish: `, Boolean(options.assumeYes));

  ghRemote(["release", "upload", tag, "--repo", repository, "--clobber", ...uploadFiles]);

  const refreshed = findReleaseByTag(tag, repository);
  if (refreshed === null || !refreshed.draft) {
    throw new ReleaseError(`${tag}: draft release disappeared or changed state before publishing`);
  }
  const finalRemote = extractRemoteDigests(refreshed, tag);
  const expectedFinal = new Map(combined);
  expectedFinal.set(signing.SUMS, signing.sha256(sumsPath));
  expectedFinal.set(signing.SIGNATURE, signing.sha256(sigPath));
  const finalProblems = diffDigests(finalRemote, expectedFinal, tag);
  if (finalProblems.length) failWith("post-upload draft verification failed (draft was NOT published)", finalProblems);

  ghRemote(["release", "edit", tag, "--repo", repository, "--draft=false", "--latest"]);
  rmrf(metadataDir);
  rmrf(signDir);
  say(`published https://github.com/${repository}/releases/tag/${tag}`);
  say("next: update apps/site/site.config.json with the exact asset names (docs/dev/releasing.md)");
}

// ---------------------------------------------------------------------------------------------- android thin-signer

function androidPreflight(
  root: string,
  version: string,
  commit: string,
  signingKey: string | null,
  skipCiEvidence: boolean,
  repository: string,
): [string, string] {
  const tag = inventory.tagFor(inventory.ANDROID, version);
  const problems: string[] = [];
  if (git(root, ["status", "--porcelain"])) problems.push("the working tree is not clean");
  problems.push(...signedTagAt(root, tag, commit));
  const updateKey = keyProblems(root, signingKey, problems);
  for (const name of ANDROID_KEYSTORE_ENV) {
    const value = (process.env[name] ?? "").trim();
    if (!value) problems.push(`${name} is not set`);
    else if (name === "BENTO_ANDROID_KEYSTORE" && !isFile(expandUser(value))) {
      problems.push(`${name} does not name a readable file`);
    }
  }
  let notesBody = "";
  try {
    [notesBody] = changelog.releaseNotes(changelog.read(root), version, false);
  } catch (error) {
    if (!(error instanceof ChangelogError)) throw error;
    problems.push(error.message);
  }
  if (!skipCiEvidence) problems.push(...ciEvidenceProblems(root, commit, { repository }));
  if (problems.length) failWith("refusing to publish remote Android release", problems);
  if (findReleaseByTag(tag, repository) !== null) {
    throw new ReleaseError(
      `release ${tag} already exists on GitHub; inspect it (a release is never overwritten automatically)`,
    );
  }
  return [updateKey as string, notesBody];
}

function runAndroidSigner(root: string, version: string, signedDir: string, env: Env): void {
  const result = spawnSync(
    "bash",
    [join(root, "apps/android/scripts/release.sh"), "--sign-only", "--version", version, "--out", signedDir],
    { cwd: root, env: env as NodeJS.ProcessEnv, stdio: "inherit" },
  );
  if (result.status !== 0) {
    throw new ReleaseError(`apps/android/scripts/release.sh --sign-only failed (exit ${result.status})`);
  }
}

function findAndroidSboms(downloadDir: string, tag: string, version: string): string[] {
  const found: string[] = [];
  for (const name of [`bento-${version}-android-gradle.cdx.json`, `bento-${version}-android-cargo.cdx.json`]) {
    const candidate = [join(downloadDir, name), join(downloadDir, tag, name)].find((path) => isFile(path));
    if (candidate) found.push(candidate);
  }
  return found;
}

/** Thin-signer publish for `android-v<version>`: downloads unsigned APKs, signs locally, publishes. */
export function publishRemoteAndroid(root: string, out: string, version: string, options: RemoteOptions = {}): void {
  const allow = options.allowMissing ?? new Set<string>();
  const repository = options.repository ?? REPOSITORY;
  const remote = options.remote ?? "origin";
  const signingKey = options.signingKey ?? null;
  const commit = git(root, ["rev-parse", "HEAD"]);
  const tag = inventory.tagFor(inventory.ANDROID, version);
  const [updateKey, notesBody] = androidPreflight(
    root,
    version,
    commit,
    signingKey,
    Boolean(options.skipCiEvidence),
    repository,
  );
  const key = signingKey as string;

  const run = resolveReleaseRun(commit, version, options.runId, repository);
  const runId = String(run.id);

  const work = join(out, "work");
  const downloadDir = join(work, "android");
  const signedDir = join(work, "android-signed");
  rmrf(downloadDir);
  rmrf(signedDir);
  mkdirp(downloadDir);
  mkdirp(signedDir);

  ghRemote(["run", "download", runId, "-n", ANDROID_ARTIFACT, "-D", downloadDir, "--repo", repository]);

  const unsignedSumsPath = join(downloadDir, "SHA256SUMS-unsigned");
  if (!isFile(unsignedSumsPath)) throw new ReleaseError(`${ANDROID_ARTIFACT} is missing SHA256SUMS-unsigned`);
  const unsignedEntries = parseRelativeSums(readText(unsignedSumsPath), "SHA256SUMS-unsigned");
  if (!unsignedEntries.size) throw new ReleaseError("SHA256SUMS-unsigned is empty");
  const expectedUnsigned = [
    `bento-android-${version}-arm64-v8a.apk`,
    `bento-android-${version}-universal.apk`,
    `mapping/bento-android-${version}-arm64-v8a-mapping.txt`,
    `mapping/bento-android-${version}-universal-mapping.txt`,
  ];
  const missingEntries = expectedUnsigned.filter((name) => !unsignedEntries.has(name));
  if (missingEntries.length) throw new ReleaseError(`SHA256SUMS-unsigned does not cover: ${missingEntries.join(", ")}`);
  verifyRelativeSums(downloadDir, unsignedEntries, "SHA256SUMS-unsigned");

  for (const apk of [`bento-android-${version}-arm64-v8a.apk`, `bento-android-${version}-universal.apk`]) {
    copyFile(join(downloadDir, apk), join(signedDir, apk));
  }
  if (isDir(join(downloadDir, "mapping"))) {
    cpSync(join(downloadDir, "mapping"), join(signedDir, "mapping"), { recursive: true });
  }

  runAndroidSigner(root, version, signedDir, { ...nodeEnv(), BENTO_UPDATE_SIGNING_KEY: updateKey });

  const androidDir = channelDir(out, inventory.ANDROID, version);
  rmrf(androidDir);
  mkdirp(androidDir);

  const signedNames = filesIn(signedDir).map((path) => basename(path));
  const signedFiles = [
    ...signedNames.filter((name) => name.startsWith(`bento-android-${version}-`) && name.endsWith(".apk")),
    ...signedNames.filter((name) => name.startsWith("bento-update-android-") && name.includes(".json")),
  ].map((name) => join(signedDir, name));
  signedFiles.push(
    join(signedDir, `SHA256SUMS-android-${version}.txt`),
    ...findAndroidSboms(downloadDir, tag, version),
  );
  copyInto(signedFiles, androidDir);

  if (isDir(join(signedDir, "mapping"))) {
    const privateMapping = join(out, "private", "mapping");
    mkdirp(privateMapping);
    for (const path of filesIn(join(signedDir, "mapping"))) copyFile(path, join(privateMapping, basename(path)));
  }

  signing.writeSums(androidDir);
  signing.sign(androidDir, key);
  signing.verify(androidDir, join(root, ALLOWED_SIGNERS));

  const problems = signing.checkSums(androidDir).map((problem) => `${tag}: ${problem}`);
  const names = filesIn(androidDir).map((path) => basename(path));
  for (const [targetId, patterns] of Object.entries(inventory.missing(names, inventory.ANDROID, version))) {
    if (!allow.has(targetId)) {
      problems.push(
        `${tag}: ${targetId} is missing (${patterns.join(", ")}); build it or pass --allow-missing ${targetId}`,
      );
    }
  }
  const unsigned = inventory.unsignedManifests(names);
  if (unsigned.length) problems.push(`${tag}: update manifests without signature: ${unsigned.join(", ")}`);
  const unknown = sorted(
    names.filter((n) => {
      if (signing.EXCLUDED.has(n)) return false;
      const owner = inventory.classify(n, version);
      return owner === null || owner.channel !== inventory.ANDROID;
    }),
  );
  if (unknown.length) problems.push(`${tag}: files outside the Android inventory: ${unknown.join(", ")}`);
  if (problems.length) failWith("refusing to publish Android release", problems);

  const notesPath = join(out, "notes", `${tag}.md`);
  mkdirp(dirname(notesPath));
  writeText(notesPath, releaseNotesDocument(notesBody, tag, inventory.ANDROID));

  const files = filesIn(androidDir);
  say("about to publish signed Android release (this is public and cannot be undone cleanly):");
  say(`  git push ${remote} ${tag}; gh release create ${tag} (${files.length} assets, latest=no)`);
  if (allow.size) say(`  missing targets accepted: ${sorted(allow).join(", ")}`);
  confirm(version, `Type the version (${version}) to publish: `, Boolean(options.assumeYes));

  gitPushTag(root, remote, tag);
  ghRemote([
    "release",
    "create",
    tag,
    "--repo",
    repository,
    "--verify-tag",
    "--draft",
    "--title",
    `Bento para Android ${version}`,
    "--notes-file",
    notesPath,
    ...files,
  ]);

  const draft = findReleaseByTag(tag, repository);
  if (draft === null || !draft.draft) throw new ReleaseError(`${tag}: draft release was not found after creation`);
  const remoteSizes = new Map<string, unknown>(
    (draft.assets ?? []).filter((asset: Json) => isObject(asset)).map((asset: Json) => [asset.name, asset.size]),
  );
  const localSizes = new Map<string, unknown>(
    files.map((path) => [githubAssetName(basename(path)), Bun.file(path).size]),
  );
  if (!sameSizes(remoteSizes, localSizes)) {
    throw new ReleaseError(
      `${tag}: uploaded draft asset sizes do not match local files; inspect the draft before retrying`,
    );
  }
  const remoteDigests = extractRemoteDigests(draft, tag);
  const localDigests = new Map(files.map((path) => [githubAssetName(basename(path)), signing.sha256(path)]));
  const digestProblems = diffDigests(remoteDigests, localDigests, tag);
  if (digestProblems.length) {
    failWith(`${tag}: uploaded draft digests do not match local files (draft was NOT published)`, digestProblems);
  }

  ghRemote(["release", "edit", tag, "--repo", repository, "--draft=false", "--latest=false"]);
  rmrf(downloadDir);
  rmrf(signedDir);
  say(`published https://github.com/${repository}/releases/tag/${tag}`);
}

// ---------------------------------------------------------------------------------------------- entrypoint

/** Publishes one or both channels from a completed `release-build.yml` workflow run. */
export function publishRemote(
  root: string,
  out: string,
  version: string,
  channels: string[],
  options: RemoteOptions = {},
): void {
  const repository = options.repository ?? REPOSITORY;
  if (channels.length === 1 && channels[0] === inventory.PRODUCT) {
    publishRemoteProduct(root, out, version, options);
    return;
  }
  if (channels.length === 1 && channels[0] === inventory.ANDROID) {
    publishRemoteAndroid(root, out, version, options);
    return;
  }
  const commit = git(root, ["rev-parse", "HEAD"]);
  if (!options.skipCiEvidence) {
    const ciProblems = ciEvidenceProblems(root, commit, { repository });
    if (ciProblems.length) failWith("refusing to publish remote release", ciProblems);
  }
  // Run preflight for every requested channel before mutating GitHub so `--channel all` fails atomically.
  const signingKey = options.signingKey ?? null;
  if (channels.includes(inventory.PRODUCT)) productPreflight(root, version, commit, signingKey, true, repository);
  if (channels.includes(inventory.ANDROID)) androidPreflight(root, version, commit, signingKey, true, repository);

  const run = resolveReleaseRun(commit, version, options.runId, repository);
  const resolved = { ...options, runId: String(run.id), skipCiEvidence: true };
  if (channels.includes(inventory.PRODUCT)) publishRemoteProduct(root, out, version, resolved);
  if (channels.includes(inventory.ANDROID)) publishRemoteAndroid(root, out, version, resolved);
}
