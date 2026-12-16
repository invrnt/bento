// Adds Bento's own F-Droid repository to dist/fdroid/repo (served at https://bentocloud.app/fdroid/repo).
//
//   node scripts/fdroid-repo.mjs     after scripts/build.mjs; the Site deploy workflow runs it before deploying
//
// The signed index comes from the newest published android-v* release that carries bento-fdroid-repo.tar.gz
// (attached by apps/android/scripts/fdroid-repo.sh on the release machine; the key never reaches Actions). The APK it
// lists is downloaded from the same release and must match the size and SHA-256 in index-v2.json, which the signed
// entry.jar covers. With no such release yet, nothing is added. GITHUB_TOKEN (optional) raises the API rate limit.
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

export const ASSET_NAME = "bento-fdroid-repo.tar.gz";
export const APP_ID = "dev.bento.app";
const ANDROID_TAG = /^android-v(\d+)\.(\d+)\.(\d+)$/;
const SAFE_ENTRY = /^repo(\/[A-Za-z0-9._=-]+)*\/?$/;

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const run = promisify(execFile);

/** Newest published android-v* release (by version) that has the F-Droid repository asset, or null. */
export function newestRepoRelease(releases) {
  const candidates = releases
    .filter((r) => !r.draft && ANDROID_TAG.test(r.tag_name) && r.assets?.some((a) => a.name === ASSET_NAME))
    .map((r) => ({ release: r, parts: r.tag_name.match(ANDROID_TAG).slice(1).map(Number) }));
  candidates.sort((a, b) => b.parts[0] - a.parts[0] || b.parts[1] - a.parts[1] || b.parts[2] - a.parts[2]);
  return candidates[0]?.release ?? null;
}

/** Rejects archive entries that could escape the repo/ folder (absolute paths, `..`, odd characters). */
export function assertSafeEntries(entries) {
  for (const entry of entries) {
    if (!SAFE_ENTRY.test(entry) || entry.split("/").includes("..")) {
      throw new Error(`unexpected entry in ${ASSET_NAME}: ${JSON.stringify(entry)}`);
    }
  }
}

/** The APK file named by index-v2.json for Bento, with its expected size and SHA-256. */
export function apkFromIndex(index) {
  const versions = Object.values(index.packages?.[APP_ID]?.versions ?? {});
  if (versions.length !== 1) throw new Error(`index-v2.json must list exactly one ${APP_ID} version`);
  const { name, sha256, size } = versions[0].file ?? {};
  const file = String(name ?? "").replace(/^\//, "");
  if (!/^bento-android-\d+\.\d+\.\d+-arm64-v8a\.apk$/.test(file) || !/^[0-9a-f]{64}$/.test(sha256 ?? "")) {
    throw new Error(`index-v2.json has an unexpected APK entry: ${JSON.stringify(versions[0].file)}`);
  }
  return { file, sha256, size };
}

export function verifyApk(bytes, expected) {
  if (bytes.length !== expected.size) {
    throw new Error(`${expected.file}: ${bytes.length} bytes, expected ${expected.size}`);
  }
  const actual = createHash("sha256").update(bytes).digest("hex");
  if (actual !== expected.sha256) throw new Error(`${expected.file}: SHA-256 ${actual}, expected ${expected.sha256}`);
}

async function github(url, accept = "application/vnd.github+json") {
  const headers = { Accept: accept, "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "bento-site-fdroid" };
  if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  const response = await fetch(url, { headers, redirect: "follow" });
  if (!response.ok) throw new Error(`GET ${url}: HTTP ${response.status}`);
  return accept.includes("json") ? response.json() : Buffer.from(await response.arrayBuffer());
}

export async function addFdroidRepo({ repository, dist = path.join(root, "dist") }) {
  const releases = await github(`https://api.github.com/repos/${repository}/releases?per_page=100`);
  const release = newestRepoRelease(releases);
  if (!release) {
    console.log(`fdroid: no published android-v* release carries ${ASSET_NAME}; skipping`);
    return null;
  }
  const asset = (name) => release.assets.find((a) => a.name === name);
  const work = await mkdtemp(path.join(tmpdir(), "bento-fdroid-"));
  try {
    const archive = path.join(work, ASSET_NAME);
    await writeFile(archive, await github(asset(ASSET_NAME).url, "application/octet-stream"));
    const { stdout } = await run("tar", ["-tzf", archive]);
    assertSafeEntries(stdout.split("\n").filter(Boolean));
    const target = path.join(dist, "fdroid");
    await rm(target, { recursive: true, force: true });
    await mkdir(target, { recursive: true });
    await run("tar", ["-xzf", archive, "-C", target, "--no-same-owner", "--no-same-permissions"]);

    const index = JSON.parse(await readFile(path.join(target, "repo", "index-v2.json"), "utf8"));
    const apk = apkFromIndex(index);
    const apkAsset = asset(apk.file);
    if (!apkAsset) throw new Error(`${release.tag_name} has no asset ${apk.file}`);
    const bytes = await github(apkAsset.url, "application/octet-stream");
    verifyApk(bytes, apk);
    await writeFile(path.join(target, "repo", apk.file), bytes);
    console.log(`fdroid: ${release.tag_name} → dist/fdroid/repo (${apk.file}, ${apk.sha256})`);
    return { tag: release.tag_name, apk };
  } finally {
    await rm(work, { recursive: true, force: true });
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const config = JSON.parse(await readFile(path.join(root, "site.config.json"), "utf8"));
  await addFdroidRepo({ repository: config.repository });
}
