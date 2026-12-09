/** Small filesystem, process and text helpers shared by every module (no third-party dependencies). */

import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { ReleaseError } from "./errors.ts";

export function expandUser(path: string): string {
  if (path === "~") return homedir();
  if (path.startsWith("~/") || path.startsWith("~\\")) return join(homedir(), path.slice(2));
  return path;
}

/** `Path(value).expanduser().resolve()` */
export function resolvePath(value: string): string {
  return resolve(expandUser(value));
}

export function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

export function isDir(path: string): boolean {
  try {
    return statSync(path).isDirectory();
  } catch {
    return false;
  }
}

export function isSymlink(path: string): boolean {
  try {
    return lstatSync(path).isSymbolicLink();
  } catch {
    return false;
  }
}

export function exists(path: string): boolean {
  return existsSync(path);
}

export function fileSize(path: string): number {
  return statSync(path).size;
}

export function readText(path: string): string {
  return readFileSync(path, "utf8");
}

export function writeText(path: string, text: string): void {
  writeFileSync(path, text, "utf8");
}

export function mkdirp(path: string): void {
  mkdirSync(path, { recursive: true });
}

/** `shutil.rmtree(path, ignore_errors=True)` (also removes a plain file or link). */
export function rmrf(path: string): void {
  rmSync(path, { recursive: true, force: true });
}

/** Names in a directory, sorted (code-point order, like Python's `sorted`). */
export function listDir(path: string): string[] {
  return readdirSync(path).sort(compare);
}

/** Paths of the regular files directly inside `path`, sorted by name. */
export function filesIn(path: string): string[] {
  if (!isDir(path)) return [];
  return listDir(path)
    .map((name) => join(path, name))
    .filter((entry) => isFile(entry));
}

export function compare(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

export function sorted<T extends string>(values: Iterable<T>): T[] {
  return [...values].sort(compare);
}

/** `shutil.copy2`: content, permission bits and timestamps. */
export function copyFile(source: string, destination: string): void {
  copyFileSync(source, destination);
  const info = statSync(source);
  chmodSync(destination, info.mode & 0o7777);
  utimesSync(destination, info.atime, info.mtime);
}

export function chmod(path: string, mode: number): void {
  chmodSync(path, mode);
}

/** Python's `str.splitlines()` for `\n` / `\r\n` text. */
export function splitLines(text: string): string[] {
  if (text === "") return [];
  const lines = text.split(/\r?\n/);
  if (lines.at(-1) === "") lines.pop();
  return lines;
}

/** Python's `str.strip(chars)`. */
export function stripChars(text: string, chars: string): string {
  let start = 0;
  let end = text.length;
  while (start < end && chars.includes(text[start] as string)) start++;
  while (end > start && chars.includes(text[end - 1] as string)) end--;
  return text.slice(start, end);
}

export function lstripChars(text: string, chars: string): string {
  let start = 0;
  while (start < text.length && chars.includes(text[start] as string)) start++;
  return text.slice(start);
}

export function rstripChars(text: string, chars: string): string {
  let end = text.length;
  while (end > 0 && chars.includes(text[end - 1] as string)) end--;
  return text.slice(0, end);
}

export function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\/-]/g, "\\$&");
}

/** The first match of a global/multiline regex at or after `position` (Python's `pattern.search(text, pos)`). */
export function searchFrom(pattern: RegExp, text: string, position = 0): RegExpExecArray | null {
  const flags = pattern.flags.includes("g") ? pattern.flags : `${pattern.flags}g`;
  const regex = new RegExp(pattern.source, flags);
  regex.lastIndex = position;
  return regex.exec(text);
}

/** Every match at or after `position` (Python's `pattern.finditer(text, pos)`). */
export function matchesFrom(pattern: RegExp, text: string, position = 0): RegExpExecArray[] {
  const flags = pattern.flags.includes("g") ? pattern.flags : `${pattern.flags}g`;
  const regex = new RegExp(pattern.source, flags);
  regex.lastIndex = position;
  const found: RegExpExecArray[] = [];
  for (let match = regex.exec(text); match; match = regex.exec(text)) {
    found.push(match);
    if (match[0] === "") regex.lastIndex++;
  }
  return found;
}

export function matchEnd(match: RegExpExecArray): number {
  return match.index + match[0].length;
}

/** UTC timestamp without fractions, like `datetime.now(UTC).replace(microsecond=0).isoformat()`. */
export function isoNow(): string {
  return `${new Date().toISOString().slice(0, 19)}+00:00`;
}

/** The operator's local calendar day as YYYY-MM-DD (the release date). */
export function localToday(): string {
  const now = new Date();
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}

export function git(root: string, args: string[], check = true): string {
  const result = spawnSync("git", ["-C", root, ...args], { encoding: "utf8" });
  if (check && result.status !== 0) {
    throw new ReleaseError(`git ${args.join(" ")} failed: ${(result.stderr ?? "").trim()}`);
  }
  return (result.stdout ?? "").trim();
}

export function jsonDump(value: unknown): string {
  return `${JSON.stringify(value, null, 2)}\n`;
}
