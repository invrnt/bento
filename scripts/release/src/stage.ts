/**
 * `bento-release stage-ci`: verify and merge per-runner CI artifacts into a Draft Release staging folder.
 *
 * Runs inside GitHub Actions (`release-build.yml`'s `stage-draft` job) after all matrix jobs finish:
 * verifies every per-runner `report.json` and `SHA256SUMS`, merges `v<version>/` product assets into
 * `<out>/v<version>/`, checks the full product inventory, and writes `<out>/metadata/` (the tiny
 * artifact a maintainer downloads locally to sign without pulling the ~2.3 GB release).
 */

import { basename, join } from "node:path";
import { channelDir, loadReport, releaseNotesDocument } from "./build.ts";
import * as changelog from "./changelog.ts";
import { ReleaseError } from "./errors.ts";
import * as inventory from "./inventory.ts";
import { say } from "./runner.ts";
import * as signing from "./signing.ts";
import {
  chmod,
  copyFile,
  filesIn,
  git,
  isDir,
  isFile,
  isoNow,
  jsonDump,
  mkdirp,
  readText,
  rmrf,
  sorted,
  writeText,
} from "./util.ts";

export interface StagedManifest {
  schema_version: 1;
  version: string;
  tag: string;
  android_tag: string;
  mode: "release";
  commit: string;
  created: string;
  assets: { name: string; size: number; sha256: string }[];
  platform_checksums: string[];
  update_manifests: string[];
  notes: string[];
  sources: { name: string; host: string; components: string[]; report: string }[];
}

/** Verifies and merges per-runner `dist/release/<version>` directories into `<out>/v<version>` + `<out>/metadata`. */
export function stageCi(
  root: string,
  out: string,
  version: string,
  sources: string[],
  allowMissing: ReadonlySet<string> = new Set(),
): StagedManifest {
  if (!sources.length) throw new ReleaseError("stage-ci requires at least one source artifact directory");
  const productTargetIds = new Set(inventory.targets(inventory.PRODUCT).map((t) => t.id));
  const unknownAllow = sorted([...allowMissing].filter((id) => !productTargetIds.has(id)));
  if (unknownAllow.length) {
    throw new ReleaseError(`unknown product target(s) for --allow-missing: ${unknownAllow.join(", ")}`);
  }

  const commit = git(root, ["rev-parse", "HEAD"]);
  const productTag = inventory.tagFor(inventory.PRODUCT, version);
  const androidTag = inventory.tagFor(inventory.ANDROID, version);
  const changelogText = changelog.read(root);
  const problems = changelog.validate(changelogText);
  if (problems.length) throw new ReleaseError(`CHANGELOG.md: ${problems.join("; ")}`);
  const [notesBody] = changelog.releaseNotes(changelogText, version, false);

  const stagedAssets = join(out, productTag);
  const metadataDir = join(out, "metadata");
  const reportsDir = join(metadataDir, "reports");
  const notesDir = join(metadataDir, "notes");
  rmrf(stagedAssets);
  rmrf(metadataDir);
  for (const directory of [stagedAssets, reportsDir, notesDir]) mkdirp(directory);

  const seenHashes = new Map<string, string>();
  const seenSizes = new Map<string, number>();
  const sourceSummaries: StagedManifest["sources"] = [];
  const usedReportNames = new Set<string>();

  sources.forEach((source, index) => {
    if (!isDir(source)) throw new ReleaseError(`source artifact directory not found: ${source}`);
    const reportPath = join(source, "report.json");
    if (!isFile(reportPath)) throw new ReleaseError(`${source} is not a bento-release output folder (no report.json)`);
    const report = loadReport(reportPath);
    if (report.version !== version) throw new ReleaseError(`${source} is version ${report.version}, not ${version}`);
    if (report.mode !== "release") {
      throw new ReleaseError(`${source} is a ${report.mode} build; refusing to stage non-release artifacts`);
    }
    if (report.commit !== commit) {
      throw new ReleaseError(`${source} was built from ${report.commit.slice(0, 10)}, HEAD is ${commit.slice(0, 10)}`);
    }
    if (report.dirty) throw new ReleaseError(`${source} was built from a dirty working tree`);
    if (!Object.keys(report.components).length)
      throw new ReleaseError(`${source} has no built components in report.json`);
    const failed = Object.entries(report.components)
      .filter(([, info]) => info.status !== "built")
      .map(([name]) => name);
    if (failed.length) throw new ReleaseError(`${source} has failed components: ${failed.join(", ")}`);

    const origin = channelDir(source, inventory.PRODUCT, version);
    if (!isDir(origin)) throw new ReleaseError(`${source} has no ${productTag}/ directory`);
    const sumProblems = signing.checkSums(origin);
    if (sumProblems.length) {
      throw new ReleaseError(`${origin}: checksum verification failed: ${sumProblems.join("; ")}`);
    }
    const sums = signing.parseSums(readText(join(origin, signing.SUMS)));

    for (const path of signing.assetFiles(origin)) {
      const name = basename(path);
      const owner = inventory.classify(name, version);
      if (owner === null || owner.channel !== inventory.PRODUCT) {
        throw new ReleaseError(`${name} is not part of a ${productTag} release`);
      }
      const digest = sums.get(name) as string;
      const size = Bun.file(path).size;
      if (seenHashes.has(name)) {
        if (seenHashes.get(name) !== digest) {
          throw new ReleaseError(`${name} differs across runners (conflict in ${basename(source)})`);
        }
        continue;
      }
      const destination = join(stagedAssets, name);
      copyFile(path, destination);
      chmod(destination, 0o644);
      seenHashes.set(name, digest);
      seenSizes.set(name, size);
    }

    const base = basename(source) || `source-${index}`;
    let reportName = `${base}.json`;
    if (usedReportNames.has(reportName)) reportName = `${base}-${index}.json`;
    usedReportNames.add(reportName);
    const reportDest = join(reportsDir, reportName);
    copyFile(reportPath, reportDest);
    chmod(reportDest, 0o644);
    sourceSummaries.push({
      name: basename(source),
      host: report.host,
      components: sorted(Object.keys(report.components)),
      report: `reports/${reportName}`,
    });
  });

  const names = filesIn(stagedAssets).map((path) => basename(path));
  const unknown = sorted(
    names.filter((name) => !signing.EXCLUDED.has(name) && inventory.classify(name, version) === null),
  );
  if (unknown.length) throw new ReleaseError(`${productTag}: files outside the inventory: ${unknown.join(", ")}`);
  const missing = Object.entries(inventory.missing(names, inventory.PRODUCT, version)).filter(
    ([targetId]) => !allowMissing.has(targetId),
  );
  if (missing.length) {
    const details = missing
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([tid, pats]) => `${tid} (${pats.join(", ")})`)
      .join("; ");
    throw new ReleaseError(`${productTag}: missing product targets: ${details}`);
  }

  const stagedNames = sorted(seenHashes.keys());
  const stagedSumsPath = join(metadataDir, "SHA256SUMS-staged");
  writeText(stagedSumsPath, stagedNames.map((name) => `${seenHashes.get(name)}  ${name}\n`).join(""));
  chmod(stagedSumsPath, 0o644);

  const copiedSums: string[] = [];
  const copiedManifests: string[] = [];
  for (const path of filesIn(stagedAssets)) {
    const name = basename(path);
    if (name.startsWith("SHA256SUMS-")) copiedSums.push(name);
    else if (inventory.UPDATE_MANIFEST.test(name)) copiedManifests.push(name);
    else continue;
    const target = join(metadataDir, name);
    copyFile(path, target);
    chmod(target, 0o644);
  }

  const productNotes = join(notesDir, `${productTag}.md`);
  const androidNotes = join(notesDir, `${androidTag}.md`);
  writeText(productNotes, releaseNotesDocument(notesBody, productTag, inventory.PRODUCT));
  writeText(androidNotes, releaseNotesDocument(notesBody, androidTag, inventory.ANDROID));
  chmod(productNotes, 0o644);
  chmod(androidNotes, 0o644);

  const manifest: StagedManifest = {
    schema_version: 1,
    version,
    tag: productTag,
    android_tag: androidTag,
    mode: "release",
    commit,
    created: isoNow(),
    assets: stagedNames.map((name) => ({
      name,
      size: seenSizes.get(name) as number,
      sha256: seenHashes.get(name) as string,
    })),
    platform_checksums: copiedSums,
    update_manifests: copiedManifests,
    notes: [`notes/${productTag}.md`, `notes/${androidTag}.md`],
    sources: sourceSummaries,
  };
  const manifestPath = join(metadataDir, "manifest.json");
  writeText(manifestPath, jsonDump(manifest));
  chmod(manifestPath, 0o644);

  say(`staged ${seenHashes.size} product assets from ${sources.length} runner folders -> ${stagedAssets}`);
  return manifest;
}
