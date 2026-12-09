/**
 * The optional smart search model mirror (decision D3): a Bento GitHub release that holds a copy of each
 * managed model file, the downloader's fallback after Hugging Face.
 *
 * The model manifest (`apps/engine/crates/bento-infrastructure/src/models/manifest.json`, reviewed like code) lists
 * each file's URLs: the Hugging Face URL pinned to a commit first, then
 * `https://github.com/invrnt/bento/releases/download/<tag>/<file>`. Each model revision gets its own
 * release (`models-<name>-<revision[:8]>`, never "latest"), so a 310 MB file is uploaded once per pin
 * instead of on every product release. Both URLs must yield the manifest's SHA-256.
 *
 *     bento-release models plan                    the mirror releases the manifest expects, and any problem
 *     bento-release models stage --source DIR      verify local copies against the manifest, add the license
 *     bento-release models publish                 upload a staged mirror release (explicit, never automatic)
 *
 * The model files come from the pinned Hugging Face URL (or a previous download); this module never
 * downloads anything. `publish` is the only code path here that talks to GitHub.
 */

import { basename, dirname, join } from "node:path";
import { ReleaseError, SigningError } from "./errors.ts";
import { confirm, gh, REPOSITORY, releaseExists } from "./github.ts";
import { sameSizes } from "./publish.ts";
import { say } from "./runner.ts";
import * as signing from "./signing.ts";
import {
  chmod,
  copyFile,
  filesIn,
  git,
  isDir,
  isFile,
  listDir,
  mkdirp,
  readText,
  rmrf,
  sorted,
  writeText,
} from "./util.ts";

export const MANIFEST = "apps/engine/crates/bento-infrastructure/src/models/manifest.json";
export const LICENSES = "apps/engine/crates/bento-infrastructure/src/models/licenses";
export const STAGE = "dist/release/models";
const MIRROR_URL = /^https:\/\/github\.com\/(?<repo>[^/]+\/[^/]+)\/releases\/download\/(?<tag>[^/]+)\/(?<name>[^/]+)$/;
const MIRROR_TAG = /^models-[a-z0-9][a-z0-9.-]*-(?<rev>[0-9a-f]{8})$/;
// GitHub refuses release assets of 2 GiB or more.
export const MAX_ASSET_BYTES = 2 * 1024 ** 3 - 1;

export interface MirrorFile {
  modelId: string;
  displayName: string;
  revision: string;
  licenseSpdx: string;
  sourceUrl: string;
  name: string;
  sizeBytes: number;
  sha256: string;
  url: string;
  tag: string;
  repository: string;
}

// biome-ignore lint/suspicious/noExplicitAny: the manifest is checked field by field.
type Manifest = { schema_version: number; models: any[] };

/** The canonical mirror tag for a model name (e.g. `embeddinggemma-2`) at a revision. */
export function mirrorTag(name: string, revision: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9.]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return `models-${slug}-${revision.slice(0, 8)}`;
}

export function mirrorUrl(tag: string, name: string, repository = REPOSITORY): string {
  return `https://github.com/${repository}/releases/download/${tag}/${name}`;
}

export function loadManifest(path: string): Manifest {
  if (!isFile(path)) throw new ReleaseError(`model manifest not found: ${path}`);
  let data: unknown;
  try {
    data = JSON.parse(readText(path));
  } catch (error) {
    throw new ReleaseError(`${path} is not valid JSON: ${(error as Error).message}`);
  }
  const record = data as Manifest;
  if (typeof data !== "object" || data === null || record.schema_version !== 1 || !Array.isArray(record.models)) {
    throw new ReleaseError(`${path} is not a schema 1 model manifest`);
  }
  return record;
}

/** Every manifest file with a GitHub Releases mirror URL, plus the problems with those URLs. */
export function mirrorFiles(manifest: Manifest): [MirrorFile[], string[]] {
  const files: MirrorFile[] = [];
  const problems: string[] = [];
  for (const model of manifest.models) {
    const modelId = String(model.model_id ?? "?");
    const revision = String(model.revision ?? "");
    for (const entry of model.files ?? []) {
      const name = String(entry.name ?? "");
      const mirrors = (entry.urls ?? []).filter((url: unknown) => String(url).startsWith("https://github.com/"));
      for (const url of mirrors) {
        const match = MIRROR_URL.exec(String(url));
        const where = `${modelId}/${name}`;
        if (!match?.groups) {
          problems.push(`${where}: ${url} is not a GitHub release asset URL`);
          continue;
        }
        const { repo, tag, name: assetName } = match.groups as { repo: string; tag: string; name: string };
        if (repo !== REPOSITORY) problems.push(`${where}: the mirror points at ${repo}, not ${REPOSITORY}`);
        if (assetName !== name) problems.push(`${where}: the mirror asset is named ${assetName}`);
        const tagMatch = MIRROR_TAG.exec(tag);
        if (!tagMatch || tagMatch.groups?.rev !== revision.slice(0, 8)) {
          problems.push(`${where}: mirror tag ${tag} must be models-<name>-${revision.slice(0, 8)}`);
        }
        const size = Number.parseInt(String(entry.size_bytes ?? 0), 10);
        if (size > MAX_ASSET_BYTES)
          problems.push(`${where}: ${entry.size_bytes} bytes exceeds GitHub's 2 GiB asset limit`);
        files.push({
          modelId,
          displayName: String(model.display_name ?? modelId),
          revision,
          licenseSpdx: String(model.license_spdx ?? ""),
          sourceUrl: String(model.source_url ?? ""),
          name,
          sizeBytes: size,
          sha256: String(entry.sha256 ?? ""),
          url: String(url),
          tag,
          repository: repo,
        });
      }
    }
  }
  return [files, problems];
}

/** The license text shipped with the engine for an SPDX id (`Apache-2.0.txt`, `LICENSE-Apache-2.0`, ...). */
export function licenseFile(licenses: string, spdx: string): string {
  if (isDir(licenses) && spdx) {
    for (const name of listDir(licenses)) {
      const candidate = join(licenses, name);
      if (isFile(candidate) && name.toLowerCase().includes(spdx.toLowerCase())) return candidate;
    }
  }
  throw new ReleaseError(`no ${spdx || "license"} text in ${licenses}: the mirror must carry the model's license`);
}

export function plan(root: string, manifestPath?: string | null): [Map<string, MirrorFile[]>, string[]] {
  const [files, problems] = mirrorFiles(loadManifest(manifestPath ?? join(root, MANIFEST)));
  const grouped = new Map<string, MirrorFile[]>();
  for (const item of files) {
    const list = grouped.get(item.tag) ?? [];
    list.push(item);
    grouped.set(item.tag, list);
  }
  return [grouped, problems];
}

export interface StageOptions {
  manifestPath?: string | null;
  licenses?: string | null;
  key?: string | null;
}

/** Copies verified model files into `<out>/<tag>/` with their license, notes and SHA256SUMS. */
export function stage(root: string, source: string, out: string, options: StageOptions = {}): Map<string, string[]> {
  const [grouped, problems] = plan(root, options.manifestPath);
  if (problems.length) {
    throw new ReleaseError(`the manifest's mirror URLs are not publishable:\n  - ${problems.join("\n  - ")}`);
  }
  if (!grouped.size) throw new ReleaseError("the manifest lists no GitHub Releases mirror URL");
  const licenses = options.licenses ?? join(root, LICENSES);
  const staged = new Map<string, string[]>();
  for (const [tag, items] of grouped) {
    const directory = join(out, tag);
    rmrf(directory);
    mkdirp(directory);
    try {
      for (const item of items) {
        const local = join(source, item.name);
        if (!isFile(local)) {
          throw new ReleaseError(`${item.name} is not in ${source} (download it from the pinned Hugging Face URL)`);
        }
        const size = Bun.file(local).size;
        if (size !== item.sizeBytes)
          throw new ReleaseError(`${item.name}: ${size} bytes, the manifest pins ${item.sizeBytes}`);
        const digest = signing.sha256(local);
        if (digest !== item.sha256) {
          throw new ReleaseError(`${item.name}: SHA-256 ${digest} does not match the manifest's ${item.sha256}`);
        }
        copyFile(local, join(directory, item.name));
        chmod(join(directory, item.name), 0o644);
      }
      for (const identifier of sorted(new Set(items.map((item) => item.licenseSpdx)))) {
        copyFile(licenseFile(licenses, identifier), join(directory, `LICENSE-${identifier}.txt`));
      }
      mkdirp(dirname(notesPath(out, tag)));
      writeText(notesPath(out, tag), notes(tag, items));
      signing.writeSums(directory);
      if (options.key) signing.sign(directory, options.key);
    } catch (error) {
      rmrf(directory);
      throw error;
    }
    staged.set(
      tag,
      filesIn(directory).map((path) => basename(path)),
    );
    say(`staged ${tag}: ${items.map((item) => item.name).join(", ")}`);
  }
  return staged;
}

/** Release notes live outside the asset folder, so SHA256SUMS lists exactly the uploaded files. */
export function notesPath(out: string, tag: string): string {
  return join(out, "notes", `${tag}.md`);
}

export function notes(tag: string, items: MirrorFile[]): string {
  const lines = [
    `# ${tag}`,
    "",
    "Mirror of the model files Bento's smart search downloads when the person turns it on. Bento tries the",
    "pinned Hugging Face URL first and this release only as a fallback; both must match the SHA-256 below,",
    "which is pinned in the app's model manifest. This release is not a Bento version.",
    "",
    "Espejo de los archivos del modelo que la búsqueda inteligente de Bento descarga cuando la activas.",
    "Bento usa primero Hugging Face y este release solo como alternativa; ambos deben coincidir con el SHA-256.",
    "",
  ];
  for (const item of items) {
    lines.push(
      `- \`${item.name}\`: ${item.displayName} (\`${item.modelId}\`), revision \`${item.revision}\``,
      `  - ${item.sizeBytes} bytes, SHA-256 \`${item.sha256}\``,
      `  - License ${item.licenseSpdx} (\`LICENSE-${item.licenseSpdx}.txt\`); source ${item.sourceUrl}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

export interface MirrorPublishOptions {
  manifestPath?: string | null;
  allowedSigners?: string | null;
  assumeYes?: boolean;
}

export function publishProblems(
  root: string,
  out: string,
  tags: string[],
  options: MirrorPublishOptions = {},
): string[] {
  const [grouped, problems] = plan(root, options.manifestPath);
  const allowed = options.allowedSigners ?? join(root, "scripts/release/allowed_signers");
  for (const tag of tags) {
    const items = grouped.get(tag);
    if (!items) {
      problems.push(`${tag} is not a mirror tag in the manifest`);
      continue;
    }
    const directory = join(out, tag);
    if (!isDir(directory)) {
      problems.push(`${tag}: nothing staged in ${directory} (run \`bento-release models stage\`)`);
      continue;
    }
    problems.push(...signing.checkSums(directory).map((problem) => `${tag}: ${problem}`));
    try {
      signing.verify(directory, allowed);
    } catch (error) {
      if (!(error instanceof SigningError)) throw error;
      problems.push(`${tag}: ${error.message}`);
    }
    const present = new Set(filesIn(directory).map((path) => basename(path)));
    for (const item of items) {
      if (!present.has(item.name)) problems.push(`${tag}: ${item.name} is not staged`);
      else if (signing.sha256(join(directory, item.name)) !== item.sha256) {
        problems.push(`${tag}: ${item.name} does not match the manifest's SHA-256`);
      }
    }
    if (![...present].some((name) => name.startsWith("LICENSE-"))) problems.push(`${tag}: the license text is missing`);
    if (!isFile(notesPath(out, tag))) problems.push(`${tag}: release notes are missing`);
  }
  return problems;
}

/** Creates each mirror release as a draft, checks the uploaded inventory, then publishes it (never latest). */
export function publish(
  root: string,
  out: string,
  tags: string[] | null,
  options: MirrorPublishOptions = {},
): string[] {
  const [grouped] = plan(root, options.manifestPath);
  const chosen = tags?.length ? tags : sorted(grouped.keys());
  const problems = publishProblems(root, out, chosen, options);
  if (problems.length) throw new ReleaseError(`refusing to publish the model mirror:\n  - ${problems.join("\n  - ")}`);
  const commit = git(root, ["rev-parse", "HEAD"]);
  say("about to publish the model mirror (public; a published release is never modified):");
  for (const tag of chosen) {
    say(`  gh release create ${tag} --latest=false (${(grouped.get(tag) ?? []).map((item) => item.name).join(", ")})`);
  }
  confirm("mirror", "Type 'mirror' to publish: ", Boolean(options.assumeYes));
  const published: string[] = [];
  for (const tag of chosen) {
    const files = filesIn(join(out, tag));
    if (releaseExists(tag)) {
      throw new ReleaseError(
        `release ${tag} already exists on GitHub; a mirror for a pinned revision is never replaced`,
      );
    }
    const displayNames = sorted(new Set((grouped.get(tag) ?? []).map((item) => item.displayName)));
    const title = `Model mirror: ${displayNames.join(", ")} (${tag.split("-").at(-1)})`;
    gh([
      "release",
      "create",
      tag,
      "--repo",
      REPOSITORY,
      "--target",
      commit,
      "--draft",
      "--latest=false",
      "--title",
      title,
      "--notes-file",
      notesPath(out, tag),
      ...files,
    ]);
    const listed = JSON.parse(
      gh(["release", "view", tag, "--repo", REPOSITORY, "--json", "assets"], { capture: true }),
    ) as {
      assets?: { name: string; size: number }[];
    };
    const remoteAssets = new Map((listed.assets ?? []).map((asset) => [asset.name, asset.size]));
    const localAssets = new Map(files.map((path) => [basename(path), Bun.file(path).size]));
    if (!sameSizes(remoteAssets, localAssets)) {
      throw new ReleaseError(
        `${tag}: the uploaded draft does not match the staged files; inspect the draft before retrying`,
      );
    }
    gh(["release", "edit", tag, "--repo", REPOSITORY, "--draft=false", "--latest=false"]);
    say(`published https://github.com/${REPOSITORY}/releases/tag/${tag}`);
    published.push(tag);
  }
  return published;
}
