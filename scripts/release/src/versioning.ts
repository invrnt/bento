/**
 * The product version: `VERSION` at the repository root is the single source of truth.
 *
 * Every manifest that carries the version is a *site* below. `check` compares each site with `VERSION`;
 * `setVersion` rewrites all of them (the text is edited in place, so formatting and comments survive).
 * The Rust engine and Android read `VERSION` themselves, so they are checked to keep doing so rather than edited.
 * The relay and the public site deploy by commit and are deliberately not version sites.
 */

import { join } from "node:path";
import { VersionError } from "./errors.ts";
import { isFile, readText, sorted, writeText } from "./util.ts";

const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
// Android derives versionCode = X*10^6 + Y*10^3 + Z, so each part must stay below 1000.
export const ANDROID_PART_LIMIT = 1000;

export interface Site {
  path: string;
  label: string;
  /** Exactly one capture group (the version); must match exactly once. Flags `gmd`. */
  pattern: RegExp;
  /** JSON files are also parsed after editing to prove the result is still valid JSON. */
  jsonCheck?: string[];
}

function site(path: string, label: string, pattern: string, jsonCheck?: string[]): Site {
  return { path, label, pattern: new RegExp(pattern, "gmd"), jsonCheck };
}

const ROOT_VERSION = '^  "version": "([^"]*)"';
const LOCK_PACKAGE_VERSION = '^    "": \\{\\n(?:      .*\\n)*?      "version": "([^"]*)"';

export const SITES: readonly Site[] = [
  site("apps/desktop/package.json", "desktop package.json", ROOT_VERSION, ["version"]),
  site("apps/desktop/package-lock.json", "desktop lock (root)", ROOT_VERSION, ["version"]),
  site("apps/desktop/package-lock.json", "desktop lock (packages[''])", LOCK_PACKAGE_VERSION, [
    "packages",
    "",
    "version",
  ]),
  site("apps/web/package.json", "web package.json", ROOT_VERSION, ["version"]),
  site("apps/web/package-lock.json", "web lock (root)", ROOT_VERSION, ["version"]),
  site("apps/web/package-lock.json", "web lock (packages[''])", LOCK_PACKAGE_VERSION, ["packages", "", "version"]),
];

// Android reads VERSION itself (apps/android/app/build.gradle.kts); this proves it still does.
export const ANDROID_GRADLE = "apps/android/app/build.gradle.kts";
export const ANDROID_READS_VERSION = /rootProject\.file\("\.\.\/\.\.\/VERSION"\)/;
// The Rust engine (CLI, desktop sidecar, Android engine) compiles VERSION in as APP_VERSION.
export const ENGINE_VERSION_SOURCE = "apps/engine/crates/bento-domain/src/lib.rs";
export const ENGINE_READS_VERSION = /APP_VERSION: &str = include_str!\("(?:\.\.\/)+VERSION"\)/;

export function parse(version: string): [number, number, number] {
  const match = SEMVER.exec(version);
  if (!match) {
    throw new VersionError(`'${version}' is not a stable SemVer version (MAJOR.MINOR.PATCH, no pre-release)`);
  }
  const parts = match.slice(1, 4).map((part) => Number(part)) as [number, number, number];
  if (parts.some((part) => part >= ANDROID_PART_LIMIT)) {
    throw new VersionError(`'${version}': each part must be below ${ANDROID_PART_LIMIT} (Android versionCode)`);
  }
  return parts;
}

export function bumped(version: string, kind: string): string {
  if (SEMVER.test(kind)) {
    parse(kind);
    return kind;
  }
  const [major, minor, patch] = parse(version);
  const candidates: Record<string, string> = {
    major: `${major + 1}.0.0`,
    minor: `${major}.${minor + 1}.0`,
    patch: `${major}.${minor}.${patch + 1}`,
  };
  const candidate = Object.hasOwn(candidates, kind) ? candidates[kind] : undefined;
  if (candidate === undefined) {
    throw new VersionError(`bump must be major, minor, patch or an explicit X.Y.Z, got '${kind}'`);
  }
  parse(candidate);
  return candidate;
}

export function readVersion(root: string): string {
  const path = join(root, "VERSION");
  if (!isFile(path)) throw new VersionError("VERSION is missing at the repository root");
  const version = readText(path).trim();
  parse(version);
  return version;
}

function matches(target: Site, text: string): RegExpExecArray[] {
  return [...text.matchAll(new RegExp(target.pattern.source, "gmd"))];
}

/** One message per disagreement (an empty list means every manifest equals VERSION). */
export function check(root: string): string[] {
  const expected = readVersion(root);
  const problems: string[] = [];
  for (const target of SITES) {
    const path = join(root, target.path);
    if (!isFile(path)) {
      problems.push(`${target.label}: ${target.path} is missing`);
      continue;
    }
    const found = matches(target, readText(path));
    if (found.length !== 1) {
      problems.push(`${target.label}: expected one version field in ${target.path}, found ${found.length}`);
    } else if (found[0]?.[1] !== expected) {
      problems.push(`${target.label}: ${target.path} has ${found[0]?.[1]}, VERSION has ${expected}`);
    }
  }
  const gradle = join(root, ANDROID_GRADLE);
  if (!isFile(gradle) || !ANDROID_READS_VERSION.test(readText(gradle))) {
    problems.push(`Android versionName: ${ANDROID_GRADLE} no longer falls back to the VERSION file`);
  }
  const engine = join(root, ENGINE_VERSION_SOURCE);
  if (!isFile(engine) || !ENGINE_READS_VERSION.test(readText(engine))) {
    problems.push(`Rust engine APP_VERSION: ${ENGINE_VERSION_SOURCE} no longer reads the VERSION file`);
  }
  return problems;
}

function jsonValue(text: string, keys: string[]): unknown {
  let value: unknown = JSON.parse(text);
  for (const key of keys) {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
    value = (value as Record<string, unknown>)[key];
  }
  return value;
}

/** Writes `version` to VERSION and every site. All-or-nothing: nothing is written if any site fails. */
export function setVersion(root: string, version: string): string[] {
  parse(version);
  const problems = check(root);
  if (problems.length) {
    throw new VersionError(`refusing to bump inconsistent manifests (run \`version check\`): ${problems.join("; ")}`);
  }
  const pending = new Map<string, string>();
  for (const target of SITES) {
    let text = pending.get(target.path) ?? readText(join(root, target.path));
    const match = matches(target, text)[0] as RegExpExecArray;
    const [start, end] = (match.indices as RegExpIndicesArray)[1] as [number, number];
    text = text.slice(0, start) + version + text.slice(end);
    if (target.jsonCheck) {
      let ok = false;
      try {
        ok = jsonValue(text, target.jsonCheck) === version;
      } catch {
        ok = false;
      }
      if (!ok) throw new VersionError(`${target.label}: edit did not produce valid JSON with the new version`);
    }
    pending.set(target.path, text);
  }
  pending.set("VERSION", `${version}\n`);
  for (const [relative, text] of pending) writeText(join(root, relative), text);
  return sorted(pending.keys());
}
