/**
 * SHA256SUMS and its detached OpenSSH signature (`ssh-keygen -Y sign`, namespace `bento-release`).
 *
 * Why ssh-keygen rather than minisign or GPG: it ships with OpenSSH on Linux, macOS and Windows 10+, so
 * neither the owner nor a user verifying a download installs anything; it works with keys held by
 * ssh-agent or a hardware token (pass the `.pub` path and the private half never touches disk); and the
 * same Ed25519 key can sign the git tags (`gpg.format=ssh`) because the namespace keeps the two
 * signature domains apart. The trust anchor is `scripts/release/allowed_signers`, committed to the
 * repository, never a file shipped next to the signature.
 *
 * Private keys are never generated, read or printed here: only their path is passed to ssh-keygen.
 */

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { closeSync, lstatSync, openSync, readSync, unlinkSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { SigningError } from "./errors.ts";
import { host } from "./runner.ts";
import { chmod, exists, isFile, listDir, readText, splitLines, writeText } from "./util.ts";

export const NAMESPACE = "bento-release";
export const PRINCIPAL = "bento-release";
export const SUMS = "SHA256SUMS";
export const SIGNATURE = "SHA256SUMS.sig";
// Never listed in SHA256SUMS: the list itself, its signature and stray platform files.
export const EXCLUDED: ReadonlySet<string> = new Set([SUMS, SIGNATURE, ".DS_Store", "Thumbs.db"]);

export function sha256(path: string): string {
  const digest = createHash("sha256");
  const buffer = Buffer.allocUnsafe(1 << 20);
  const fd = openSync(path, "r");
  try {
    for (let read = readSync(fd, buffer); read > 0; read = readSync(fd, buffer))
      digest.update(buffer.subarray(0, read));
  } finally {
    closeSync(fd);
  }
  return digest.digest("hex");
}

/** Release assets are a flat directory: subdirectories, links and empty files are refused. */
export function assetFiles(directory: string): string[] {
  const files: string[] = [];
  const seen = new Map<string, string>();
  for (const name of listDir(directory)) {
    if (EXCLUDED.has(name)) continue;
    const entry = join(directory, name);
    const info = lstatSync(entry);
    if (info.isSymbolicLink() || !info.isFile())
      throw new SigningError(`release assets must be regular files: ${entry}`);
    if (info.size === 0) throw new SigningError(`release asset is empty: ${entry}`);
    const key = name.toLowerCase();
    const other = seen.get(key);
    if (other !== undefined) throw new SigningError(`asset names collide case-insensitively: ${other} and ${name}`);
    seen.set(key, name);
    files.push(entry);
  }
  if (!files.length) throw new SigningError(`no release assets in ${directory}`);
  return files;
}

export function writeSums(directory: string): string {
  const lines = assetFiles(directory).map((path) => `${sha256(path)}  ${basename(path)}\n`);
  const output = join(directory, SUMS);
  writeText(output, lines.join(""));
  const stale = join(directory, SIGNATURE);
  if (exists(stale)) unlinkSync(stale);
  return output;
}

export function parseSums(text: string): Map<string, string> {
  const entries = new Map<string, string>();
  splitLines(text).forEach((line, index) => {
    const separator = line.indexOf("  ");
    const digest = separator < 0 ? line : line.slice(0, separator);
    let name = separator < 0 ? "" : line.slice(separator + 2);
    if (name.startsWith("*")) name = name.slice(1);
    if (separator < 0 || !/^[0-9a-f]{64}$/.test(digest) || !name || name.includes("/")) {
      throw new SigningError(`${SUMS} line ${index + 1} is not \`<sha256>  <file>\``);
    }
    if (entries.has(name)) throw new SigningError(`${SUMS} lists ${name} twice`);
    entries.set(name, digest);
  });
  return entries;
}

/** Compares SHA256SUMS with the directory; returns the problems (empty means every file matches). */
export function checkSums(directory: string): string[] {
  const sums = join(directory, SUMS);
  if (!isFile(sums)) return [`${SUMS} is missing`];
  const entries = parseSums(readText(sums));
  const problems: string[] = [];
  const present = new Map(assetFiles(directory).map((path) => [basename(path), path]));
  for (const [name, digest] of entries) {
    const path = present.get(name);
    if (path === undefined) problems.push(`${name} is listed but missing`);
    else if (sha256(path) !== digest) problems.push(`${name} does not match its SHA-256`);
  }
  for (const name of [...present.keys()].sort()) {
    if (!entries.has(name)) problems.push(`${name} is not listed in ${SUMS}`);
  }
  return problems;
}

function sshKeygen(): string {
  const tool = host.which("ssh-keygen");
  if (!tool) throw new SigningError("ssh-keygen (OpenSSH 8.1 or later) is required to sign or verify SHA256SUMS");
  return tool;
}

function lastLine(text: string | null | undefined): string {
  return splitLines((text ?? "").trim()).at(-1) ?? "";
}

/** Signs SHA256SUMS with `key` (a private key file, or a `.pub` whose private half is in ssh-agent). */
export function sign(directory: string, key: string): string {
  if (!isFile(key)) throw new SigningError(`signing key not found: ${key}`);
  const sums = join(directory, SUMS);
  const signature = join(directory, SIGNATURE);
  if (exists(signature)) unlinkSync(signature);
  // ssh-keygen may prompt for the key passphrase on the terminal; nothing it prints contains key material.
  const result = spawnSync(sshKeygen(), ["-Y", "sign", "-f", key, "-n", NAMESPACE, sums], {
    encoding: "utf8",
    stdio: ["inherit", "pipe", "pipe"],
  });
  if (result.status !== 0 || !isFile(signature)) {
    throw new SigningError(`ssh-keygen -Y sign failed (exit ${result.status}): ${lastLine(result.stderr)}`);
  }
  chmod(signature, 0o644);
  return signature;
}

/** The public key line for a key path (reads a `.pub` directly, otherwise asks ssh-keygen -y). */
export function publicKeyOf(key: string): string {
  if (key.endsWith(".pub")) return readText(key).trim();
  const pub = join(dirname(key), `${basename(key)}.pub`);
  if (isFile(pub)) return readText(pub).trim();
  const result = spawnSync(sshKeygen(), ["-y", "-f", key], { encoding: "utf8", stdio: ["inherit", "pipe", "pipe"] });
  if (result.status !== 0) throw new SigningError("could not derive the public key (ssh-keygen -y failed)");
  return (result.stdout ?? "").trim();
}

export function allowedSignersEntries(path: string): string[] {
  if (!isFile(path)) return [];
  return splitLines(readText(path))
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith("#"));
}

export function allowedSignersLine(publicKey: string): string {
  const fields = publicKey.split(/\s+/).filter(Boolean);
  if (fields.length < 2) throw new SigningError("not an OpenSSH public key");
  return `${PRINCIPAL} namespaces="${NAMESPACE}" ${fields[0]} ${fields[1]}`;
}

/** Verifies SHA256SUMS.sig against an allowed_signers file; returns ssh-keygen's success line. */
export function verify(directory: string, allowedSigners: string): string {
  const sums = join(directory, SUMS);
  const signature = join(directory, SIGNATURE);
  if (!isFile(signature)) throw new SigningError(`${SIGNATURE} is missing (the release is unsigned)`);
  if (!allowedSignersEntries(allowedSigners).length) {
    throw new SigningError(`${allowedSigners} lists no release key yet`);
  }
  const tool = sshKeygen();
  const stdin = openSync(sums, "r");
  let result: ReturnType<typeof spawnSync>;
  try {
    result = spawnSync(
      tool,
      ["-Y", "verify", "-f", allowedSigners, "-I", PRINCIPAL, "-n", NAMESPACE, "-s", signature],
      { encoding: "utf8", stdio: [stdin, "pipe", "pipe"] },
    );
  } finally {
    closeSync(stdin);
  }
  const stdout = String(result.stdout ?? "");
  const stderr = String(result.stderr ?? "");
  if (result.status !== 0) throw new SigningError(`signature does not verify: ${(stderr || stdout).trim()}`);
  return stdout.trim();
}
