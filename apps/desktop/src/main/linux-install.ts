import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { constants, createReadStream } from "node:fs";
import { access, lstat, mkdir, open, readdir, readFile, rename, rm } from "node:fs/promises";
// Linux-only paths: posix even when the tests run on Windows.
import { createRequire } from "node:module";
import { posix as path } from "node:path";
import { type AppImageFileInfo, mountedAppImage, trustedAppImage } from "./appimage";

/**
 * How Bento Desktop was installed on Linux, read from where its executable lives. It decides how an update is
 * installed: `portable` (the `install.sh` folder, by default ~/.local/opt/bento) is swapped in place from the
 * release's portable archive; `appimage` (an AppImage file in a folder the user can write) is replaced by the
 * release's AppImage; `deb` goes through `pkexec apt-get`; anything another package manager owns (an AUR package,
 * an AppImage Bento cannot replace, Flatpak, Snap or a read-only folder) is updated by that manager, so Bento only
 * points to it.
 */
export type LinuxInstall =
  | { kind: "portable"; installDir: string; executable: string }
  | { kind: "appimage"; appImage: string; installDir: string }
  | { kind: "deb"; installDir: string; installer: string[] }
  | { kind: "managed"; manager: LinuxPackageManager; installDir: string };

export type LinuxPackageManager = "deb" | "pacman" | "rpm" | "appimage" | "flatpak" | "snap" | "system";

export interface LinuxInstallProbe {
  execPath: string;
  env: NodeJS.ProcessEnv;
  readText?: (file: string) => Promise<string | null>;
  listDirectory?: (directory: string) => Promise<string[]>;
  writable?: (directory: string) => Promise<boolean>;
  findExecutable?: (name: string) => Promise<string | null>;
  /** `lstat` of the AppImage file; defaults to the real one. */
  fileInfo?: (file: string) => Promise<AppImageFileInfo>;
  /** Current POSIX user id (defaults to `process.getuid()`). */
  uid?: number;
}

const DEB_PACKAGE = "bento-desktop";
const DPKG_INFO = "/var/lib/dpkg/info";
const PACMAN_LOCAL = "/var/lib/pacman/local";
const RPM_DATABASES = ["/var/lib/rpm", "/usr/lib/sysimage/rpm"];

export async function detectLinuxInstall(probe: LinuxInstallProbe): Promise<LinuxInstall> {
  const readText = probe.readText ?? readTextFile;
  const listDirectory = probe.listDirectory ?? listNames;
  const writable = probe.writable ?? isWritable;
  const findExecutable = probe.findExecutable ?? ((name: string) => findInPath(name, probe.env.PATH));
  const executable = probe.execPath;
  const installDir = path.dirname(executable);
  const managed = (manager: LinuxPackageManager): LinuxInstall => ({ kind: "managed", manager, installDir });

  if (probe.env.APPIMAGE) {
    // Replaceable only when this executable runs from that very AppImage, the file is the user's own regular file
    // and its folder takes the new file next to it (same filesystem, so the swap is one rename).
    const appImage = mountedAppImage(probe.env, executable);
    if (
      appImage &&
      (await trustedAppImage(appImage, probe.fileInfo ?? lstat, probe.uid ?? process.getuid?.())) &&
      (await writable(path.dirname(appImage)))
    )
      return { kind: "appimage", appImage, installDir: path.dirname(appImage) };
    return managed("appimage");
  }
  if (probe.env.FLATPAK_ID || executable.startsWith("/app/")) return managed("flatpak");
  if (probe.env.SNAP || executable.startsWith("/snap/")) return managed("snap");

  for (const list of [`${DEB_PACKAGE}.list`, `${DEB_PACKAGE}:amd64.list`, `${DEB_PACKAGE}:arm64.list`]) {
    const files = await readText(path.join(DPKG_INFO, list));
    if (files && listsPath(files, executable)) {
      const pkexec = await findExecutable("pkexec");
      const apt = await findExecutable("apt-get");
      const dpkg = await findExecutable("dpkg");
      if (!pkexec || (!apt && !dpkg)) return managed("deb");
      const installer = apt
        ? [pkexec, apt, "install", "-y", "--allow-downgrades", "--reinstall"]
        : [pkexec, dpkg!, "-i"];
      return { kind: "deb", installDir, installer };
    }
  }

  const relative = executable.replace(/^\/+/u, "");
  for (const entry of await listDirectory(PACMAN_LOCAL)) {
    if (!entry.startsWith("bento")) continue;
    const files = await readText(path.join(PACMAN_LOCAL, entry, "files"));
    if (files && listsPath(files, relative)) return managed("pacman");
  }

  if (await ownedBySystem(installDir, writable)) {
    for (const database of RPM_DATABASES) {
      if ((await listDirectory(database)).length > 0) return managed("rpm");
    }
    return managed("system");
  }
  return { kind: "portable", installDir, executable };
}

async function ownedBySystem(installDir: string, writable: (directory: string) => Promise<boolean>) {
  return !(await writable(installDir)) || !(await writable(path.dirname(installDir)));
}

function listsPath(listing: string, file: string): boolean {
  return listing.split(/\r?\n/u).some((line) => line.trim() === file);
}

async function readTextFile(file: string): Promise<string | null> {
  try {
    return await readFile(file, "utf8");
  } catch {
    return null;
  }
}

async function listNames(directory: string): Promise<string[]> {
  try {
    return await readdir(directory);
  } catch {
    return [];
  }
}

async function isWritable(directory: string): Promise<boolean> {
  try {
    await access(directory, constants.W_OK);
    return true;
  } catch {
    return false;
  }
}

export async function findInPath(name: string, searchPath: string | undefined): Promise<string | null> {
  const directories = (searchPath || "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin").split(":");
  for (const directory of directories) {
    if (!path.isAbsolute(directory)) continue;
    const candidate = path.join(directory, name);
    try {
      await access(candidate, constants.X_OK);
      return candidate;
    } catch {
      // keep looking
    }
  }
  return null;
}

export type RunCommand = (command: string, args: string[]) => Promise<{ code: number | null; stderr: string }>;

export const runCommand: RunCommand = (command, args) =>
  new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "ignore", "pipe"] });
    let stderr = "";
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk: string) => {
      if (stderr.length < 8192) stderr += chunk;
    });
    child.once("error", reject);
    child.once("close", (code) => resolve({ code, stderr }));
  });

export class LinuxInstallError extends Error {
  constructor(readonly code: string) {
    super(code);
  }
}

type RemoveTree = (target: string) => Promise<void>;

/**
 * Deletes a folder tree. Inside Electron, `node:fs` reads every `.asar` file as a folder, so a recursive `rm` of an
 * app folder fails at `resources/app.asar` and leaves it behind; `original-fs` is the unpatched module that sees it
 * as a plain file.
 */
export function treeRemover(
  versions: NodeJS.ProcessVersions = process.versions,
  load: (id: string) => unknown = (id) => createRequire(process.execPath)(id),
): RemoveTree {
  const fs = versions.electron ? (load("original-fs") as typeof import("node:fs")) : null;
  const remove = fs ? fs.promises.rm : rm;
  return (target) => remove(target, { recursive: true, force: true });
}

let defaultRemoveTree: RemoveTree | null = null;
const removeTree: RemoveTree = (target) => {
  defaultRemoveTree ??= treeRemover();
  return defaultRemoveTree(target);
};

/** Sibling folders of a portable install used while swapping it. */
export function portablePaths(installDir: string) {
  return { staging: `${installDir}.update`, previous: `${installDir}.old` };
}

/**
 * Unpacks the verified portable archive next to the install (same filesystem, so the swap is two renames) while
 * Bento keeps running. Returns the unpacked app folder.
 */
export async function preparePortable(
  archive: string,
  installDir: string,
  executable: string,
  options: { run?: RunCommand; findExecutable?: (name: string) => Promise<string | null> } = {},
): Promise<string> {
  const run = options.run ?? runCommand;
  const find = options.findExecutable ?? ((name: string) => findInPath(name, process.env.PATH));
  const { staging } = portablePaths(installDir);
  await removeTree(staging);
  await mkdir(staging, { recursive: true, mode: 0o755 });
  const unzip = await find("unzip");
  const bsdtar = unzip ? null : await find("bsdtar");
  if (!unzip && !bsdtar) throw new LinuxInstallError("updates_extractor_missing");
  const result = unzip
    ? await run(unzip, ["-q", "-o", archive, "-d", staging])
    : await run(bsdtar!, ["-xf", archive, "-C", staging]);
  if (result.code !== 0) {
    await removeTree(staging);
    throw new LinuxInstallError("updates_extract_failed");
  }
  const root = await findAppRoot(staging, path.basename(executable));
  if (!root) {
    await removeTree(staging);
    throw new LinuxInstallError("updates_archive_layout_invalid");
  }
  return root;
}

async function findAppRoot(directory: string, executable: string): Promise<string | null> {
  if (await isExecutableFile(path.join(directory, executable))) return directory;
  for (const entry of await listNames(directory)) {
    const candidate = path.join(directory, entry);
    const info = await lstat(candidate).catch(() => null);
    if (info?.isDirectory() && (await isExecutableFile(path.join(candidate, executable)))) return candidate;
  }
  return null;
}

async function isExecutableFile(file: string): Promise<boolean> {
  const info = await lstat(file).catch(() => null);
  return Boolean(info?.isFile() && info.mode & 0o111);
}

/** Two renames: the running process keeps its open files, the next launch starts the new version. */
export async function swapPortable(prepared: string, installDir: string): Promise<void> {
  const { staging, previous } = portablePaths(installDir);
  await removeTree(previous);
  await rename(installDir, previous);
  try {
    await rename(prepared, installDir);
  } catch (error) {
    await rename(previous, installDir).catch(() => undefined);
    throw error;
  }
  await removeTree(staging).catch(() => undefined);
}

/** Removes what a finished (or interrupted) swap left next to the install. */
export async function cleanupPortable(installDir: string): Promise<void> {
  const { staging, previous } = portablePaths(installDir);
  await Promise.all([
    removeTree(staging).catch(() => undefined),
    removeTree(previous).catch(() => undefined),
  ]);
}

/** The hidden file next to the AppImage that receives the new version before the swap. */
export function appImageStaging(appImage: string): string {
  return path.join(path.dirname(appImage), `.${path.basename(appImage)}.update`);
}

/**
 * Copies the verified AppImage next to the installed one (same filesystem) while Bento keeps running, makes it
 * executable and flushes it to disk, then checks the copy against the manifest's size and SHA-256. Returns the
 * staged file; nothing is left behind when a step fails.
 */
export async function prepareAppImage(
  source: string,
  appImage: string,
  expected: { sha256: string; size: number },
): Promise<string> {
  const staging = appImageStaging(appImage);
  await rm(staging, { force: true });
  try {
    // `wx` refuses a file or link someone put there in the meantime.
    const file = await open(staging, "wx", 0o700);
    const digest = createHash("sha256");
    let size = 0;
    try {
      for await (const chunk of createReadStream(source) as AsyncIterable<Buffer>) {
        digest.update(chunk);
        size += chunk.byteLength;
        await file.write(chunk);
      }
      await file.chmod(0o755);
      await file.sync();
    } finally {
      await file.close();
    }
    if (size !== expected.size || digest.digest("hex") !== expected.sha256)
      throw new LinuxInstallError("updates_staging_invalid");
    return staging;
  } catch (error) {
    await rm(staging, { force: true }).catch(() => undefined);
    throw error;
  }
}

/**
 * One rename over the old AppImage: the running copy keeps its mounted file, the next launch starts the new one.
 * The folder is flushed too so the new entry survives a crash.
 */
export async function swapAppImage(prepared: string, appImage: string): Promise<void> {
  await rename(prepared, appImage);
  const directory = await open(path.dirname(appImage), "r").catch(() => null);
  if (directory)
    await directory
      .sync()
      .catch(() => undefined)
      .finally(() => directory.close());
}

/** Removes the staged AppImage a failed (or interrupted) update left next to the install. */
export async function cleanupAppImage(appImage: string): Promise<void> {
  await rm(appImageStaging(appImage), { force: true }).catch(() => undefined);
}

/** `pkexec apt-get install` (or `dpkg -i`): the desktop's polkit agent asks for the password. */
export async function installDeb(installer: string[], file: string, run: RunCommand = runCommand): Promise<void> {
  const [command, ...args] = installer;
  const result = await run(command!, [...args, file]);
  // pkexec: 126 = the person dismissed the password prompt, 127 = not authorized.
  if (result.code === 126 || result.code === 127) throw new LinuxInstallError("updates_install_cancelled");
  if (result.code !== 0) throw new LinuxInstallError("updates_package_manager_failed");
}
