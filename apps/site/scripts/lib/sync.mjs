// Turns published GitHub releases into the `release` and `android.release` blocks of site.config.json,
// so the download buttons follow every release without anyone copying file names or hashes by hand.
// Pure functions only: scripts/sync-release.mjs does the network calls.
import { ANDROID_ASSET_IDS } from "./android.mjs";
import { ASSET_IDS, OPTIONAL_ASSET_IDS } from "./release.mjs";

const PRODUCT_TAG = /^v((0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*))$/u;
const ANDROID_TAG = /^android-v((0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*))$/u;
const DIGEST = /^sha256:([0-9a-f]{64})$/u;

// The names bento-release publishes, first match wins (scripts/release/src/inventory.ts).
const PRODUCT_ASSETS = Object.freeze({
  "windows-x64": (v) => [`Bento-${v}-Setup.exe`],
  "macos-arm64": (v) => [`Bento-${v}-arm64.dmg`],
  "macos-x64": (v) => [`Bento-${v}-x64.dmg`],
  "linux-x64-deb": (v) => [`bento-desktop_${v}_amd64.deb`, `bento_${v}_amd64.deb`],
  "linux-x64-zip": (v) => [`Bento-linux-x64-${v}.zip`],
  "linux-x64-appimage": (v) => [`Bento-${v}-x86_64.AppImage`],
});
const ANDROID_ASSETS = Object.freeze({
  "android-arm64": (v) => [`bento-android-${v}-arm64-v8a.apk`],
  "android-universal": (v) => [`bento-android-${v}-universal.apk`],
});
export const androidChecksumsName = (version) => `SHA256SUMS-android-${version}.txt`;

function isPublished(release) {
  return release && !release.draft && !release.prerelease;
}

function compareVersions(a, b) {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < 3; i += 1) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

/** The newest published release whose tag matches `pattern`, with its version, or null. */
export function newestRelease(releases, pattern) {
  let best = null;
  for (const release of releases) {
    const version = pattern.exec(release?.tag_name ?? "")?.[1];
    if (!version || !isPublished(release)) continue;
    if (best === null || compareVersions(version, best.version) > 0) best = { release, version };
  }
  return best;
}

export const newestProductRelease = (releases) => newestRelease(releases, PRODUCT_TAG);
export const newestAndroidRelease = (releases) => newestRelease(releases, ANDROID_TAG);

function assetNamed(release, names) {
  const wanted = [names].flat();
  const asset = wanted.map((name) => (release.assets ?? []).find((a) => a.name === name)).find(Boolean);
  if (!asset)
    throw new Error(`${release.tag_name}: asset ${wanted.join(" or ")} is missing from the published release`);
  return asset;
}

/** The `release` block for the newest published vX.Y.Z release; every required desktop download must exist. */
export function productBlock({ release, version }) {
  const assets = {};
  for (const id of ASSET_IDS) assets[id] = assetNamed(release, PRODUCT_ASSETS[id](version)).name;
  for (const id of OPTIONAL_ASSET_IDS) {
    const name = PRODUCT_ASSETS[id](version).find((wanted) => (release.assets ?? []).some((a) => a.name === wanted));
    if (name) assets[id] = name;
  }
  return { tag: release.tag_name, assets };
}

/** Parses a `sha256sum` listing into a Map of file name -> lowercase hash. */
export function parseSums(text) {
  const sums = new Map();
  for (const line of text.split(/\r?\n/u)) {
    const match = /^([0-9a-fA-F]{64}) [ *]?(.+)$/u.exec(line.trim());
    if (match) sums.set(match[2], match[1].toLowerCase());
  }
  return sums;
}

/**
 * The `android.release` block for the newest published android-vX.Y.Z release. The SHA-256 shown on the site
 * is GitHub's own digest of the uploaded APK, and it must agree with the release's signed checksum list.
 */
export function androidBlock({ release, version }, checksumsText) {
  const checksums = androidChecksumsName(version);
  assetNamed(release, checksums);
  const listed = parseSums(checksumsText);
  const assets = {};
  const sha256 = {};
  for (const id of ANDROID_ASSET_IDS) {
    const asset = assetNamed(release, ANDROID_ASSETS[id](version));
    const digest = DIGEST.exec(asset.digest ?? "")?.[1];
    if (!digest) throw new Error(`${release.tag_name}: GitHub reports no SHA-256 digest for ${asset.name}`);
    if (listed.get(asset.name) !== digest) {
      throw new Error(`${release.tag_name}: ${asset.name} does not match ${checksums} (GitHub digest ${digest})`);
    }
    assets[id] = asset.name;
    sha256[id] = digest;
  }
  return { tag: release.tag_name, assets, sha256, checksums };
}

/** A copy of `config` pointing at the given blocks; a null block keeps what the config already has. */
export function withReleases(config, product, android) {
  const next = structuredClone(config);
  if (product) next.release = product;
  if (android) next.android = { ...next.android, release: android };
  return next;
}
