/**
 * Which files a complete release contains, per GitHub release (channel) and per build target.
 *
 * Two GitHub releases share one product version:
 *
 * - `vX.Y.Z`: desktop (four targets), CLI (five targets), runtime addons (five targets), SBOMs, installers.
 * - `android-vX.Y.Z`: the APKs and their update manifests (`--latest=false`, so the desktop updater,
 *   which reads `releases/latest`, never sees them).
 *
 * Desktop and Android file names are the ones the site download buttons and the updaters already use.
 */

import { escapeRegExp } from "./util.ts";

export const PRODUCT = "product";
export const ANDROID = "android";
export type Channel = typeof PRODUCT | typeof ANDROID;

export class Target {
  constructor(
    readonly id: string,
    readonly channel: Channel,
    /** where it can be built */
    readonly builtOn: string,
    /** one file must match each pattern ({v} = version, escaped) */
    readonly patterns: readonly string[],
    /** recognized as belonging to this target when present */
    readonly optionalPatterns: readonly string[] = [],
  ) {}

  regexes(version: string): RegExp[] {
    return this.patterns.map((pattern) => compile(pattern, version));
  }

  allRegexes(version: string): RegExp[] {
    return [...this.patterns, ...this.optionalPatterns].map((pattern) => compile(pattern, version));
  }
}

function compile(pattern: string, version: string): RegExp {
  return new RegExp(`^${pattern.replaceAll("{v}", escapeRegExp(version))}$`);
}

// Optional runtime addons the slim desktop and CLI download from releases/latest/download/ and verify against
// SHA256SUMS (apps/engine/crates/bento-adapters/src/runtime/addon_manager.rs): unversioned names, Node's platform
// names (linux|darwin|win32), zip on Windows.
const ADDON_HOSTS: [string, string, string, string][] = [
  ["linux-x64", "linux-x64", "tar\\.gz", "Linux x64"],
  ["linux-arm64", "linux-arm64", "tar\\.gz", "Linux arm64"],
  ["macos-x64", "darwin-x64", "tar\\.gz", "macOS Intel"],
  ["macos-arm64", "darwin-arm64", "tar\\.gz", "macOS Apple silicon"],
  ["windows-x64", "win32-x64", "zip", "Windows x64"],
];

export const TARGETS: readonly Target[] = [
  new Target(
    "desktop-linux-x64",
    PRODUCT,
    "Linux x64",
    [
      "bento(?:-desktop)?_{v}_amd64\\.deb",
      "Bento-linux-x64-{v}\\.zip",
      "Bento-linux-x64-{v}\\.tar\\.xz",
      "Bento-{v}-x86_64\\.AppImage",
      "install-desktop\\.sh",
      "bento-update-linux-x64\\.json",
      "SHA256SUMS-linux-x64",
    ],
    ["bento-desktop-{v}-\\d+-x86_64\\.pkg\\.tar\\.zst"],
  ),
  new Target("desktop-windows-x64", PRODUCT, "Windows x64", [
    "Bento-{v}-Setup\\.exe",
    "bento-{v}-full\\.nupkg",
    "RELEASES",
    "bento-update-win32-x64\\.json",
    "SHA256SUMS-windows-x64",
  ]),
  new Target("desktop-macos-x64", PRODUCT, "macOS Intel", [
    "Bento-{v}-x64\\.dmg",
    "Bento-darwin-x64-{v}\\.zip",
    "bento-update-darwin-x64\\.json",
    "SHA256SUMS-macos-x64",
  ]),
  new Target("desktop-macos-arm64", PRODUCT, "macOS Apple silicon", [
    "Bento-{v}-arm64\\.dmg",
    "Bento-darwin-arm64-{v}\\.zip",
    "bento-update-darwin-arm64\\.json",
    "SHA256SUMS-macos-arm64",
  ]),
  new Target("cli-linux-x64", PRODUCT, "Linux x64", [
    "bento-cli-{v}-linux-x64\\.tar\\.gz",
    "bento-cli_{v}_amd64\\.deb",
  ]),
  new Target("cli-linux-arm64", PRODUCT, "Linux arm64", [
    "bento-cli-{v}-linux-arm64\\.tar\\.gz",
    "bento-cli_{v}_arm64\\.deb",
  ]),
  new Target("cli-macos-x64", PRODUCT, "macOS Intel", ["bento-cli-{v}-macos-x64\\.tar\\.gz"]),
  new Target("cli-macos-arm64", PRODUCT, "macOS Apple silicon", ["bento-cli-{v}-macos-arm64\\.tar\\.gz"]),
  new Target("cli-windows-x64", PRODUCT, "Windows x64", ["bento-cli-{v}-windows-x64\\.zip"]),
  new Target("cli-installers", PRODUCT, "any", ["install\\.sh", "install\\.ps1"]),
  ...ADDON_HOSTS.map(
    ([hostId, node, ext, builtOn]) =>
      new Target(`addons-${hostId}`, PRODUCT, builtOn, [
        `bento-ocr-${node}\\.${ext}`,
        `bento-faces-${node}\\.${ext}`,
        `bento-pets-${node}\\.${ext}`,
        `bento-llama-server-${node}\\.${ext}`,
      ]),
  ),
  new Target("sbom", PRODUCT, "any", [
    "bento-{v}-cargo\\.cdx\\.json",
    "bento-{v}-npm-web\\.cdx\\.json",
    "bento-{v}-npm-desktop\\.cdx\\.json",
  ]),
  new Target("android", ANDROID, "Linux x64 (JDK 17, Android SDK)", [
    "bento-android-{v}-arm64-v8a\\.apk",
    "bento-android-{v}-universal\\.apk",
    "bento-update-android-arm64\\.json",
    "bento-update-android-universal\\.json",
    "SHA256SUMS-android-{v}\\.txt",
  ]),
  new Target("android-sbom", ANDROID, "Linux x64 (JDK 17, Android SDK)", [
    "bento-{v}-android-gradle\\.cdx\\.json",
    "bento-{v}-android-cargo\\.cdx\\.json",
  ]),
];

// Update manifests are signed with the Ed25519 update key; each needs its detached `.sig` in a release.
export const UPDATE_MANIFEST = /^bento-update-[a-z0-9]+-[a-z0-9]+\.json$/;
export const DESKTOP_UPDATE_MANIFEST = /^bento-update-(?:darwin|linux|win32)-(?:x64|arm64)\.json$/;

export function tagFor(channel: string, version: string): string {
  return channel === PRODUCT ? `v${version}` : `android-v${version}`;
}

export function targets(channel: string): Target[] {
  return TARGETS.filter((candidate) => candidate.channel === channel);
}

export function target(targetId: string): Target {
  const found = TARGETS.find((candidate) => candidate.id === targetId);
  if (!found) throw new Error(`unknown target ${targetId}`);
  return found;
}

/** The target a file name belongs to (update-manifest signatures belong to their manifest's target). */
export function classify(name: string, version: string): Target | null {
  const unsigned = name.endsWith(".sig") ? name.slice(0, -4) : name;
  const base = UPDATE_MANIFEST.test(unsigned) ? unsigned : name;
  return TARGETS.find((candidate) => candidate.allRegexes(version).some((regex) => regex.test(base))) ?? null;
}

/** Per target, the patterns no file satisfies (targets that are complete are omitted). */
export function missing(names: Iterable<string>, channel: string, version: string): Record<string, string[]> {
  const list = [...names];
  const result: Record<string, string[]> = {};
  for (const candidate of targets(channel)) {
    const absent = candidate
      .regexes(version)
      .filter((regex) => !list.some((name) => regex.test(name)))
      .map((regex) => regex.source);
    if (absent.length) result[candidate.id] = absent;
  }
  return result;
}

export function unsignedManifests(names: Iterable<string>): string[] {
  const set = new Set(names);
  return [...set].filter((name) => UPDATE_MANIFEST.test(name) && !set.has(`${name}.sig`)).sort();
}
