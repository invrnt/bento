/**
 * `bento-release build`: everything this machine can build for one version, into dist/release/<version>/.
 *
 * Layout of the output directory:
 *
 *     v<version>/           assets of the GitHub release vX.Y.Z (desktop, CLI, runtime addons, SBOMs, installers)
 *     android-v<version>/   assets of the GitHub release android-vX.Y.Z (APKs, update manifests, Android SBOMs)
 *     notes/<tag>.md        release notes from CHANGELOG.md
 *     private/              never published (R8 mappings)
 *     logs/                 one log per step
 *     report.json, REPORT.md
 *
 * A dry run (the default) never needs a tag, a clean tree or production credentials, and its output can
 * never be published. `--release` is strict: signed tags at HEAD, clean tree, local-CI evidence, every key.
 */

import { spawnSync } from "node:child_process";
import { readdirSync, renameSync, statfsSync, unlinkSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join } from "node:path";
import { listArchive, writeTarGz, writeZip } from "./archive.ts";
import { cargoSbom } from "./cargo-sbom.ts";
import * as changelog from "./changelog.ts";
import { ChangelogError, ReleaseError, StepError } from "./errors.ts";
import * as inventory from "./inventory.ts";
import { type Env, envWithPathFirst, host, Runner, type StepRunner, say, toolVersion } from "./runner.ts";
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
  isoNow,
  jsonDump,
  listDir,
  mkdirp,
  readText,
  rmrf,
  sorted,
  splitLines,
  writeText,
} from "./util.ts";
import * as versioning from "./versioning.ts";

export const COMPONENTS = ["sbom", "cli", "desktop", "addons", "android", "android-sbom"] as const;
export type Component = (typeof COMPONENTS)[number];
export const LINUX_ONLY: ReadonlySet<string> = new Set(["android", "android-sbom"]);
export const CYCLONEDX_NPM = "@cyclonedx/cyclonedx-npm@6.0.1";
export const CYCLONEDX_GRADLE_INIT = "scripts/release/sbom/cyclonedx.init.gradle.kts";
export const MIN_FREE_GB: Record<string, number> = {
  desktop: 6,
  android: 6,
  "android-sbom": 1,
  cli: 2,
  addons: 3,
  sbom: 1,
};
// Machine-local log that `scripts/local-ci.sh --record` appends to; kept out of the repository.
export const EVIDENCE_ENV = "BENTO_LOCAL_CI_LOG";

export function evidencePath(): string {
  const configured = process.env[EVIDENCE_ENV];
  if (configured) return expandUser(configured);
  const state = process.env.XDG_STATE_HOME || join(homedir(), ".local", "state");
  return join(state, "bento", "local-ci.md");
}

// Smart search runtime: downloaded on demand by default; BENTO_BUNDLE_LLAMA_SERVER=1 bundles it in the desktop app.
export const LLAMA_BUILD_SH = "scripts/build-llama-server.sh";
export const SKIP_LLAMA_SERVER_ENV = "BENTO_SKIP_LLAMA_SERVER";
export const BUNDLE_LLAMA_SERVER_ENV = "BENTO_BUNDLE_LLAMA_SERVER";
export const ALLOWED_SIGNERS = "scripts/release/allowed_signers";
// The Rust engine (`bento` CLI and `bento-sidecar`) for this machine.
export const BUILD_ENGINE_SH = "scripts/build-engine.sh";
// Optional runtime addons (OCR helper, face and pet analyzers, llama-server) the base desktop and CLI download on demand.
export const BUILD_ADDONS_SH = "scripts/build-addons.sh";
// The Rust workspace the Cargo SBOMs describe.
export const ENGINE_MANIFEST = "apps/engine/Cargo.toml";
export const ENGINE_LOCK = "apps/engine/Cargo.lock";
// Keys of apps/desktop/resources/build-config.json that the CLI reads next to its executable
// (apps/engine/crates/bento-cli/src/daemon.rs BUILD_CONFIG_KEYS).
export const CLI_BUILD_CONFIG_KEYS = [
  "BENTO_TELEGRAM_API_ID",
  "BENTO_TELEGRAM_API_HASH",
  "BENTO_RELAY_URL",
  "BENTO_PUBLIC_SITE_URL",
] as const;

export interface Options {
  root: string;
  version: string;
  out: string;
  release?: boolean;
  components?: readonly string[];
  signingKey?: string | null;
  keepWork?: boolean;
  skipCiEvidence?: boolean;
  /**
   * A strict build on a Windows/macOS/arm64 machine whose folder is imported on the Linux release machine:
   * SHA256SUMS and the update manifests are signed there, and local CI ran there.
   */
  forImport?: boolean;
}

export interface Report {
  version: string;
  mode: string;
  commit: string;
  dirty: boolean;
  host: string;
  created: string;
  components: Record<string, Record<string, string>>;
  notes: string[];
  imported: Record<string, unknown>[];
  tools: Record<string, string>;
}

export function newReport(
  fields: Pick<Report, "version" | "mode" | "commit" | "dirty" | "host" | "created"> & Partial<Report>,
): Report {
  return {
    version: fields.version,
    mode: fields.mode,
    commit: fields.commit,
    dirty: fields.dirty,
    host: fields.host,
    created: fields.created,
    components: fields.components ?? {},
    notes: fields.notes ?? [],
    imported: fields.imported ?? [],
    tools: fields.tools ?? {},
  };
}

export function loadReport(path: string): Report {
  const data = JSON.parse(readText(path)) as Report;
  return newReport(data);
}

// ---------------------------------------------------------------------------------------------- helpers

export function hostId(): string {
  const systems: Record<string, string> = { linux: "linux", darwin: "macos", win32: "windows" };
  const arches: Record<string, string> = { x64: "x64", x86_64: "x64", amd64: "x64", aarch64: "arm64", arm64: "arm64" };
  const machine = host.arch.toLowerCase();
  return `${systems[host.platform] ?? host.platform}-${arches[machine] ?? machine}`;
}

/** Env var naming the pinned AppImage type2 runtime (scripts/install-appimagetool.sh); passed to appimagetool. */
export const APPIMAGE_RUNTIME_ENV = "BENTO_APPIMAGE_RUNTIME";

/** What this host lacks to build the Linux x64 AppImage, or null when appimagetool and its pinned runtime are there. */
export function appImageToolsProblem(): string | null {
  const missing: string[] = [];
  if (!host.which("appimagetool")) missing.push("appimagetool on PATH");
  const runtime = process.env[APPIMAGE_RUNTIME_ENV];
  if (!runtime || !isFile(runtime)) missing.push(`${APPIMAGE_RUNTIME_ENV} naming the type2 runtime`);
  if (!missing.length) return null;
  return `${missing.join(" and ")} (scripts/install-appimagetool.sh --dir DIR installs the pinned pair)`;
}

/** Every host that builds the desktop app or the CLI also builds the runtime addons they download. */
export function defaultComponents(): string[] {
  if (host.platform === "linux" && hostId() === "linux-x64") return [...COMPONENTS];
  if (host.platform === "linux") return ["cli", "addons"]; // Linux arm64: no desktop build there
  return ["desktop", "cli", "addons"];
}

/** <platform>-<arch> with Node's names (linux|darwin|win32): llama-server folders and addon archives. */
export function nodeTarget(hostName?: string): string {
  const [system, arch] = (hostName ?? hostId()).split(/-(.*)/s) as [string, string];
  const nodeSystem = ({ linux: "linux", macos: "darwin", windows: "win32" } as Record<string, string>)[system];
  if (!nodeSystem) throw new ReleaseError(`no Node platform name for ${system}`);
  return `${nodeSystem}-${arch}`;
}

/** Addon id -> archive file name, exactly as the addon manager's `addon_archive_name` builds it. */
export type AddonId = "ocr" | "faces" | "pets" | "llama-server";

export function addonArchiveNames(hostName?: string): Record<AddonId, string> {
  const target = nodeTarget(hostName);
  const ext = target.startsWith("win32-") ? "zip" : "tar.gz";
  return {
    ocr: `bento-ocr-${target}.${ext}`,
    faces: `bento-faces-${target}.${ext}`,
    pets: `bento-pets-${target}.${ext}`,
    "llama-server": `bento-llama-server-${target}.${ext}`,
  };
}

export function addonExecutable(addonId: string, windows?: boolean): string {
  const base = addonId === "llama-server" ? addonId : `bento-${addonId}`;
  return (windows ?? host.platform === "win32") ? `${base}.exe` : base;
}

/** True when a regular file named `executable` is inside the archive (the installer finds it by name). */
export function archiveHasExecutable(archive: string, executable: string): boolean {
  return listArchive(archive).some((member) => member.isFile && member.name.split("/").at(-1) === executable);
}

/** Creates a .tar.xz archive using multithreaded `xz -T0 -6` when `xz` is on PATH. */
export function tarXzCommand(source: string, tarball: string): string[] {
  if (host.which("xz")) return ["tar", "-c", "-I", "xz -T0 -6", "-f", tarball, "-C", dirname(source), basename(source)];
  return ["tar", "-cJf", tarball, "-C", dirname(source), basename(source)];
}

export function channelDir(out: string, channel: string, version: string): string {
  return join(out, inventory.tagFor(channel, version));
}

/** The Ed25519 update-manifest signing key (PEM) from BENTO_UPDATE_SIGNING_KEY_FILE or _KEY. Never printed. */
export function updateKeyText(): string | null {
  const path = (process.env.BENTO_UPDATE_SIGNING_KEY_FILE ?? "").trim();
  if (path) {
    const file = expandUser(path);
    if (!isFile(file)) throw new ReleaseError("BENTO_UPDATE_SIGNING_KEY_FILE does not name a readable file");
    return readText(file);
  }
  const text = process.env.BENTO_UPDATE_SIGNING_KEY ?? "";
  return text.trim() ? text : null;
}

export function signedTagAt(root: string, tag: string, commit: string): string[] {
  const problems: string[] = [];
  if (git(root, ["rev-parse", "-q", "--verify", `refs/tags/${tag}`], false) === "") {
    return [`tag ${tag} does not exist (create it with \`bento-release tag\`)`];
  }
  if (git(root, ["cat-file", "-t", `refs/tags/${tag}`]) !== "tag") {
    problems.push(`tag ${tag} is lightweight; it must be an annotated, signed tag`);
  } else {
    const body = git(root, ["cat-file", "tag", `refs/tags/${tag}`]);
    if (!body.includes("-----BEGIN SSH SIGNATURE-----") && !body.includes("-----BEGIN PGP SIGNATURE-----")) {
      problems.push(`tag ${tag} is not signed (\`git tag -s\`)`);
    }
  }
  if (git(root, ["rev-parse", `${tag}^{commit}`]) !== commit) problems.push(`tag ${tag} does not point at HEAD`);
  return problems;
}

/** Release builds need a recorded local-CI PASS for HEAD, or for a commit with the same tree. */
export function ciEvidenceProblems(root: string, commit: string, evidence?: string): string[] {
  const path = evidence ?? evidencePath();
  if (!isFile(path)) return [`${path} is missing (run scripts/local-ci.sh --full --record ${path})`];
  const passed = [
    ...readText(path).matchAll(
      /^### Local CI PASS — `[0-9a-f]+`.*\n\n- Commit `([0-9a-f]{40})` · tree `([0-9a-f]+)`/gm,
    ),
  ].map((match) => [match[1] as string, match[2] as string] as const);
  const tree = git(root, ["rev-parse", `${commit}^{tree}`]);
  for (const [candidate, candidateTree] of passed.reverse()) {
    if (candidate === commit || (candidateTree.length >= 7 && tree.startsWith(candidateTree))) return [];
  }
  return [`no local-CI PASS recorded in ${path} for HEAD (run scripts/local-ci.sh --full --record ${path})`];
}

/** Deletes the files of the targets about to be rebuilt; artifacts imported from other machines stay. */
export function removeTargets(directory: string, version: string, targetIds: ReadonlySet<string>): void {
  if (!isDir(directory)) return;
  for (const name of readdirSync(directory)) {
    const entry = join(directory, name);
    const owner = inventory.classify(name, version);
    if (isFile(entry) && owner !== null && targetIds.has(owner.id)) unlinkSync(entry);
  }
}

export function copyInto(files: string[], directory: string): string[] {
  mkdirp(directory);
  const names: string[] = [];
  for (const source of files) {
    if (!isFile(source) || Bun.file(source).size === 0) {
      throw new ReleaseError(`expected artifact is missing or empty: ${source}`);
    }
    const destination = join(directory, basename(source));
    copyFile(source, destination);
    chmod(destination, 0o644);
    names.push(basename(source));
  }
  return names;
}

function freeGigabytes(path: string): number | null {
  try {
    const stats = statfsSync(path);
    return (Number(stats.bavail) * Number(stats.bsize)) / 1e9;
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------------------------- the build

export interface Injected {
  runner?: StepRunner;
  commit?: string;
  dirty?: boolean;
  report?: Report;
}

export class Build {
  readonly o: Required<Options>;
  readonly root: string;
  readonly version: string;
  readonly tag: string;
  readonly work: string;
  readonly product: string;
  readonly android: string;
  readonly nodeDir: string | null;
  readonly env: Env;
  readonly runner: StepRunner;
  readonly commit: string;
  readonly dirty: boolean;
  readonly report: Report;

  constructor(options: Options, injected: Injected = {}) {
    this.o = {
      release: false,
      components: [],
      signingKey: null,
      keepWork: false,
      skipCiEvidence: false,
      forImport: false,
      ...options,
    } as Required<Options>;
    this.root = options.root;
    this.version = options.version;
    this.tag = `v${options.version}`;
    this.work = join(options.out, "work");
    this.product = channelDir(options.out, inventory.PRODUCT, options.version);
    this.android = channelDir(options.out, inventory.ANDROID, options.version);
    this.nodeDir = host.findNodeDir();
    const env = envWithPathFirst(this.nodeDir);
    delete env.BENTO_UPDATE_SIGNING_KEY; // only the finalize step receives the update key
    delete env.BENTO_UPDATE_SIGNING_KEY_FILE;
    this.env = env;
    this.runner = injected.runner ?? new Runner(this.root, join(options.out, "logs"), env);
    this.commit = injected.commit ?? git(this.root, ["rev-parse", "HEAD"]);
    this.dirty = injected.dirty ?? Boolean(git(this.root, ["status", "--porcelain"]));
    this.report =
      injected.report ??
      newReport({
        version: this.version,
        mode: this.o.release ? "release" : "dry-run",
        commit: this.commit,
        dirty: this.dirty,
        host: hostId(),
        created: isoNow(),
      });
  }

  private has(...names: string[]): boolean {
    return names.some((name) => this.o.components.includes(name));
  }

  // -------------------------------------------------------------------------------------- preflight

  preflight(): void {
    const o = this.o;
    const problems = versioning.check(this.root);
    const current = versioning.readVersion(this.root);
    if (current !== this.version) problems.push(`--version ${this.version} differs from VERSION (${current})`);
    const text = changelog.read(this.root);
    problems.push(...changelog.validate(text).map((problem) => `CHANGELOG.md: ${problem}`));
    try {
      const [, fromUnreleased] = changelog.releaseNotes(text, this.version, !o.release);
      if (fromUnreleased) {
        this.report.notes.push(
          "release notes come from [Unreleased]: run `bento-release changelog cut` before a release",
        );
      }
    } catch (error) {
      if (!(error instanceof ChangelogError)) throw error;
      problems.push(error.message);
    }
    const unsupported = o.components.filter((c) => LINUX_ONLY.has(c) && host.platform !== "linux");
    if (unsupported.length) problems.push(`${unsupported.join(", ")} can only be built on Linux`);
    if (this.has("android") && o.forImport) {
      problems.push(
        "android builds signed APKs locally; use apps/android/scripts/release.sh --unsigned " +
          "and --only android-sbom with --for-import",
      );
    }
    if (this.has("desktop", "cli", "addons") && !host.which("cargo")) {
      problems.push(
        "cargo not found: the desktop app, the CLI and the OCR addon build the Rust engine (https://rustup.rs)",
      );
    }
    if (this.has("android") && !host.which("cargo-ndk")) {
      problems.push("cargo-ndk not found: the APKs embed the Rust engine (cargo install cargo-ndk)");
    }
    if (this.has("desktop")) {
      const bundleLlama = process.env[BUNDLE_LLAMA_SERVER_ENV] === "1" && process.env[SKIP_LLAMA_SERVER_ENV] !== "1";
      if (bundleLlama && !host.which("cmake")) {
        problems.push(`cmake not found: ${BUNDLE_LLAMA_SERVER_ENV}=1 compiles llama-server (${LLAMA_BUILD_SH})`);
      }
    }
    if (this.has("addons") && process.env[SKIP_LLAMA_SERVER_ENV] !== "1" && !host.which("cmake")) {
      problems.push(`cmake not found: the addons component compiles llama-server (${LLAMA_BUILD_SH})`);
    }
    if (this.has("sbom", "cli", "desktop", "android") && !this.nodeDir) {
      problems.push(
        "Node.js 22-25 not found (desktop refuses 26): install node@24 with mise or set BENTO_RELEASE_NODE_DIR",
      );
    }
    const freeAt = exists(o.out) ? o.out : exists(dirname(o.out)) ? dirname(o.out) : this.root;
    const free = freeGigabytes(freeAt);
    const needed = o.components.reduce((sum, component) => sum + (MIN_FREE_GB[component] ?? 1), 0);
    if (free !== null && free < needed) {
      problems.push(`only ${free.toFixed(1)} GB free; this build needs about ${needed} GB`);
    }

    if (o.release) {
      if (this.dirty) problems.push("the working tree is not clean");
      problems.push(...signedTagAt(this.root, this.tag, this.commit));
      if (this.has("android")) {
        problems.push(...signedTagAt(this.root, inventory.tagFor(inventory.ANDROID, this.version), this.commit));
      }
      if (!o.skipCiEvidence && !o.forImport) problems.push(...ciEvidenceProblems(this.root, this.commit));
      if (!o.signingKey && !o.forImport) {
        problems.push("a release needs the SHA256SUMS signing key (--signing-key or BENTO_RELEASE_SIGNING_KEY)");
      }
      if (!signing.allowedSignersEntries(join(this.root, ALLOWED_SIGNERS)).length) {
        problems.push(`${ALLOWED_SIGNERS} has no release key: add the public key before the first release`);
      }
      if (this.has("desktop", "cli")) {
        for (const name of CLI_BUILD_CONFIG_KEYS) {
          if (!process.env[name]) problems.push(`${name} is not set (production builds embed it)`);
        }
      }
      if (host.platform === "linux" && this.has("desktop", "cli")) {
        const missingTools = ["dpkg-deb", "fakeroot"].filter((tool) => !host.which(tool));
        if (missingTools.length) {
          problems.push(`${missingTools.join(" and ")} needed for the .deb packages (Arch: pacman -S dpkg fakeroot)`);
        }
      }
      if (hostId() === "linux-x64" && this.has("desktop")) {
        const appImage = appImageToolsProblem();
        if (appImage) problems.push(`the Linux AppImage needs ${appImage}`);
      }
      if (this.has("desktop", "android")) {
        if (!process.env.BENTO_UPDATE_PUBLIC_KEY) problems.push("BENTO_UPDATE_PUBLIC_KEY is not set");
        if (updateKeyText() === null && !o.forImport) {
          problems.push("set BENTO_UPDATE_SIGNING_KEY_FILE (Ed25519 PEM that signs update manifests)");
        }
      }
    } else if (this.dirty) {
      this.report.notes.push("built from a working tree with uncommitted changes");
    }
    if (o.skipCiEvidence && o.release) this.report.notes.push("local-CI evidence check skipped (--skip-ci-evidence)");
    if (o.forImport) {
      this.report.notes.push("built for import: SHA256SUMS and update manifests are signed on the release machine");
    }
    if (problems.length) throw new ReleaseError(`preflight failed:\n  - ${problems.join("\n  - ")}`);
  }

  // -------------------------------------------------------------------------------------- components

  buildConfig(): void {
    const args = ["node", "apps/desktop/scripts/write-build-config.mjs"];
    if (this.o.release) args.push("--require-telegram");
    this.runner.run("build-config", args);
  }

  /** A CycloneDX 1.5 SBOM of the crates one engine crate links, from apps/engine/Cargo.lock (see cargo-sbom.ts). */
  cargoSbom(crate: string, productName: string, output: string): string {
    const lock = readText(join(this.root, ENGINE_LOCK));
    writeText(
      output,
      jsonDump(cargoSbom(lock, crate, { name: productName, version: this.version, timestamp: isoNow() })),
    );
    return output;
  }

  cSbom(): string[] {
    const v = this.version;
    const out = join(this.work, "sbom");
    mkdirp(out);
    const cargo = this.cargoSbom("bento-cli", "Bento CLI", join(out, `bento-${v}-cargo.cdx.json`));
    const npm: string[] = [];
    for (const [app, omit] of [
      ["web", ["--omit", "dev"]],
      ["desktop", []],
    ] as const) {
      const target = join(out, `bento-${v}-npm-${app}.cdx.json`);
      // --ignore-npm-errors: npm reports optional, platform-specific packages (e.g. wasm32 builds of
      // native tools) that the lock file lists without their own dependencies; the tree is still complete.
      this.runner.run(
        `sbom-npm-${app}`,
        [
          "npx",
          "--yes",
          CYCLONEDX_NPM,
          "--package-lock-only",
          "--ignore-npm-errors",
          "--output-reproducible",
          "--spec-version",
          "1.5",
          "--mc-type",
          "application",
          ...omit,
          "--output-file",
          target,
        ],
        { cwd: join(this.root, "apps", app) },
      );
      npm.push(target);
    }
    return copyInto([cargo, ...npm], this.product);
  }

  /** The Rust `bento` binary (scripts/build-engine.sh), smoke-tested, archived, packaged as .deb on Linux. */
  cCli(): string[] {
    const v = this.version;
    const windows = host.platform === "win32";
    const engine = join(this.work, "cli-engine");
    const bundle = join(this.work, "cli", "bento");
    const archives = join(this.work, "cli-release");
    for (const path of [engine, dirname(bundle), archives]) rmrf(path);
    // Native libraries come from BENTO_LIBHEIF_PREFIX / BENTO_PDFIUM_LIBRARY (see scripts/build-engine.sh).
    this.runner.run("cli-build", ["bash", BUILD_ENGINE_SH, "--out", engine], { timeout: 10800 });
    mkdirp(bundle);
    for (const name of listDir(engine)) {
      // The daemon runs `bento` itself; bento-sidecar is the desktop's process.
      if (name === "bento-sidecar" || name === "bento-sidecar.exe") continue;
      copyFile(join(engine, name), join(bundle, name));
    }
    this.copyCliBuildConfig(
      join(this.root, "apps/desktop/resources/build-config.json"),
      join(bundle, "build-config.json"),
    );
    const executable = join(bundle, windows ? "bento.exe" : "bento");
    const home = join(this.work, "cli-smoke");
    const smokeEnv: Env = {
      STORAGE_BACKEND: "local",
      BENTO_LANG: "en",
      BENTO_HOME: home,
      BENTO_DESKTOP_USER_DATA: join(this.work, "no-desktop"),
    };
    this.runner.run("cli-smoke-version", [executable, "--version"], { env: smokeEnv });
    try {
      this.runner.run("cli-smoke-daemon-start", [executable, "--json", "daemon", "start"], { env: smokeEnv });
    } catch (error) {
      // The daemon writes its own startup errors under BENTO_HOME, which is deleted with work/: keep them.
      for (const log of findFiles(home, (name) => name.endsWith(".log"))) {
        copyFile(log, join(this.runner.logDir, `cli-smoke-${basename(log)}`));
      }
      throw error;
    }
    try {
      this.runner.run("cli-smoke-daemon-status", [executable, "--json", "daemon", "status"], { env: smokeEnv });
    } finally {
      this.runner.run("cli-smoke-daemon-stop", [executable, "--json", "daemon", "stop"], { env: smokeEnv });
    }
    rmrf(home);
    const stem = `bento-cli-${v}-${hostId()}`;
    const files = [
      windows
        ? writeZip(bundle, join(archives, `${stem}.zip`), "bento")
        : writeTarGz(bundle, join(archives, `${stem}.tar.gz`), "bento"),
    ];
    if (host.platform === "linux") {
      const arch = ({ "linux-x64": "amd64", "linux-arm64": "arm64" } as Record<string, string>)[hostId()];
      if (!arch) throw new StepError("cli-deb", `no Debian architecture for ${hostId()}`);
      if (host.which("dpkg-deb")) {
        this.runner.run("cli-deb", ["sh", "scripts/install/build_deb.sh", bundle, v, archives, arch]);
        files.push(join(archives, `bento-cli_${v}_${arch}.deb`));
      } else if (this.o.release) {
        throw new StepError("cli-deb", "dpkg-deb is required for the CLI .deb (Arch: pacman -S dpkg)");
      } else {
        this.report.notes.push("CLI .deb skipped: dpkg-deb not installed");
      }
    }
    files.push(join(this.root, "scripts/install/install.sh"), join(this.root, "scripts/install/install.ps1"));
    return copyInto(files, this.product);
  }

  /** Only the public build keys the CLI reads go next to the executable; values are never printed. */
  copyCliBuildConfig(source: string, target: string): void {
    let document: unknown;
    try {
      document = JSON.parse(readText(source));
    } catch (error) {
      throw new StepError("cli-build-config", `cannot read ${source} (${(error as Error).name})`);
    }
    if (typeof document !== "object" || document === null || Array.isArray(document)) {
      throw new StepError("cli-build-config", "build configuration must be a JSON object");
    }
    const config: Record<string, string> = {};
    for (const key of CLI_BUILD_CONFIG_KEYS) {
      const value = (document as Record<string, unknown>)[key];
      if (typeof value === "string" && value) config[key] = value;
    }
    writeText(target, `${JSON.stringify(config, null, 2)}\n`);
    // World-readable on purpose: system installs are root-owned and the CLI reads it as the user.
    chmod(target, 0o644);
    say(`cli: build configuration keys: ${Object.keys(config).join(", ") || "none"}`);
  }

  cDesktop(): string[] {
    const hostName = hostId();
    const known: Record<string, [string, string]> = {
      "linux-x64": ["linux", "x64"],
      "macos-x64": ["darwin", "x64"],
      "macos-arm64": ["darwin", "arm64"],
      "windows-x64": ["win32", "x64"],
    };
    const pair = known[hostName];
    if (!pair) throw new StepError("desktop", `no desktop target for ${hostName}`);
    const [platformName, arch] = pair;
    const debTools = Boolean(host.which("dpkg-deb") && host.which("fakeroot"));
    const zipOnly = platformName === "linux" && !debTools;
    if (zipOnly && this.o.release) {
      throw new StepError("desktop", "the .deb maker needs dpkg-deb and fakeroot (Arch: pacman -S dpkg fakeroot)");
    }
    // The AppImage is listed in the Linux update manifest, so a build without it writes no manifest either.
    const appImageProblem = platformName === "linux" && arch === "x64" ? appImageToolsProblem() : null;
    if (appImageProblem && this.o.release)
      throw new StepError("desktop", `the Linux AppImage needs ${appImageProblem}`);
    if (appImageProblem) {
      this.report.notes.push(`desktop AppImage skipped: it needs ${appImageProblem}; no linux update manifest`);
    }
    const npmCi = ["npm", "ci", "--prefer-offline", "--no-audit", "--no-fund"];
    this.runner.run("desktop-npm-ci-web", npmCi, { cwd: join(this.root, "apps/web") });
    this.runner.run("desktop-npm-ci", npmCi, { cwd: join(this.root, "apps/desktop") });
    rmrf(join(this.root, "dist/desktop"));
    const make = ["npm", "--prefix", "apps/desktop", "run", "make"];
    if (zipOnly) {
      make.push("--", "--targets", "@electron-forge/maker-zip");
      this.report.notes.push(
        "desktop .deb skipped: dpkg-deb/fakeroot not installed (zip only, no linux update manifest)",
      );
    }
    this.runner.run("desktop-make", make, { timeout: 10800 });
    const smoke = (...args: string[]): string[] => {
      const command = [
        "npm",
        "--prefix",
        "apps/desktop",
        "run",
        "smoke:packaged",
        ...(args.length ? ["--", ...args] : []),
      ];
      const headless = !(process.env.DISPLAY || process.env.WAYLAND_DISPLAY) && host.which("xvfb-run");
      return host.platform === "linux" && headless ? ["xvfb-run", "-a", ...command] : command;
    };
    this.runner.run("desktop-smoke", smoke());
    this.runner.run("desktop-verify", [
      "node",
      "apps/desktop/scripts/verify-artifacts.mjs",
      ...(zipOnly ? ["--package-only"] : []),
    ]);
    const siteId = `${({ linux: "linux", darwin: "macos", win32: "windows" } as Record<string, string>)[platformName]}-${arch}`;
    const stage = join(this.work, `desktop-${siteId}`);
    this.runner.run("desktop-stage", ["node", "apps/desktop/scripts/stage-artifacts.mjs", "dist/desktop", stage]);
    if (platformName === "linux") {
      const unpacked = join(this.root, "dist/desktop", `Bento-${platformName}-${arch}`);
      if (isDir(unpacked)) {
        const tarball = join(stage, `Bento-${platformName}-${arch}-${this.version}.tar.xz`);
        this.runner.run("desktop-tar-xz", tarXzCommand(unpacked, tarball));
        if (host.which("makepkg")) {
          this.runner.run("desktop-arch-pkg", [
            "bash",
            "scripts/install/build_arch_pkg.sh",
            unpacked,
            this.version,
            stage,
          ]);
        }
        if (arch === "x64" && !appImageProblem) {
          // The commit time fixes the squashfs timestamps and the AppStream release date.
          const epoch = git(this.root, ["log", "-1", "--format=%ct", this.commit]);
          this.runner.run(
            "desktop-appimage",
            ["bash", "scripts/install/build_appimage.sh", unpacked, this.version, stage],
            { env: { SOURCE_DATE_EPOCH: epoch } },
          );
          const appImage = join(stage, `Bento-${this.version}-x86_64.AppImage`);
          if (!isFile(appImage)) throw new StepError("desktop", `${basename(appImage)} was not produced`);
          this.runner.run("desktop-appimage-smoke", smoke("--appimage", appImage));
        }
      }
      copyFile(join(this.root, "scripts/install/install-desktop.sh"), join(stage, "install-desktop.sh"));
      chmod(join(stage, "install-desktop.sh"), 0o755);
    }
    // GitHub turns spaces in asset names into dots, which would break the update manifest URL and the
    // SHA256SUMS entry of Squirrel's "Bento-X.Y.Z Setup.exe"; the manifest is written after this rename.
    for (const name of readdirSync(stage)) {
      if (name.includes(" ")) renameSync(join(stage, name), join(stage, name.replaceAll(" ", "-")));
    }
    if (!zipOnly && !appImageProblem) {
      const publishedAt = git(this.root, ["log", "-1", "--format=%cI", this.commit]);
      this.runner.run("desktop-update-manifest", [
        "node",
        "apps/desktop/scripts/generate-update-manifest.mjs",
        "--stage",
        stage,
        "--platform",
        platformName,
        "--arch",
        arch,
        "--tag",
        this.tag,
        "--published-at",
        publishedAt,
        "--commit",
        this.commit,
      ]);
    }
    this.runner.run("desktop-checksums", ["node", "apps/desktop/scripts/checksums.mjs", stage, `SHA256SUMS-${siteId}`]);
    const names = copyInto(filesIn(stage), this.product);
    rmrf(join(this.root, "dist/desktop"));
    return names;
  }

  /** The addon archives for this host, downloaded on demand by the slim desktop and CLI. */
  cAddons(): string[] {
    const out = join(this.work, "addons");
    rmrf(out);
    const names = addonArchiveNames();
    let addons: AddonId[] = ["ocr", "faces", "pets", "llama-server"];
    if (process.env[SKIP_LLAMA_SERVER_ENV] === "1") {
      if (this.o.release) {
        throw new StepError("addons", `${SKIP_LLAMA_SERVER_ENV}=1: a release needs the llama-server addon`);
      }
      addons = ["ocr", "faces", "pets"];
      this.report.notes.push(`llama-server addon skipped (${SKIP_LLAMA_SERVER_ENV}=1)`);
    }
    // One script on every platform (Git Bash on Windows): it builds, smoke-tests and archives each addon.
    const only = addons.includes("llama-server") ? "all" : addons.join(",");
    this.runner.run("addons-build", ["bash", BUILD_ADDONS_SH, "--out", out, "--only", only], { timeout: 10800 });
    const files: string[] = [];
    for (const addon of addons) {
      const archive = join(out, names[addon]);
      if (!isFile(archive)) throw new StepError("addons", `${basename(archive)} was not produced`);
      if (!archiveHasExecutable(archive, addonExecutable(addon))) {
        throw new StepError("addons", `${basename(archive)} does not contain ${addonExecutable(addon)}`);
      }
      files.push(archive);
    }
    return copyInto(files, this.product);
  }

  androidEnv(): Env {
    // JDK 17 like scripts/local-ci.sh: BENTO_JAVA17, else the mise temurin-17 install, else JAVA_HOME.
    const mise17 = join(homedir(), ".local/share/mise/installs/java/temurin-17");
    const java = process.env.BENTO_JAVA17 || (isDir(mise17) ? mise17 : (process.env.JAVA_HOME ?? ""));
    const sdk = process.env.ANDROID_HOME || join(homedir(), "Android/Sdk");
    return { JAVA_HOME: java, ANDROID_HOME: sdk, ANDROID_SDK_ROOT: sdk };
  }

  cAndroid(): string[] {
    const out = join(this.work, "android");
    const args = ["bash", "apps/android/scripts/release.sh", "--version", this.version, "--out", out];
    if (!this.o.release) {
      args.splice(2, 0, "--dry-run");
      this.report.notes.push("Android APKs are dry-run builds: throwaway keystore and update key, local feed URL");
    }
    const env = this.androidEnv();
    if (this.o.release) env.BENTO_UPDATE_SIGNING_KEY = updateKeyText() ?? "";
    this.runner.run("android-release", args, { env, timeout: 10800 });
    const v = this.version;
    const inOut = filesIn(out).map((path) => basename(path));
    const files = [
      ...inOut.filter((name) => name.startsWith(`bento-android-${v}-`) && name.endsWith(".apk")),
      ...inOut.filter((name) => name.startsWith("bento-update-android-") && name.includes(".json")),
    ].map((name) => join(out, name));
    files.push(join(out, `SHA256SUMS-android-${v}.txt`));
    const names = copyInto(files, this.android);
    const mapping = join(out, "mapping");
    if (isDir(mapping)) {
      const privateDir = join(this.o.out, "private", "mapping");
      mkdirp(privateDir);
      for (const path of filesIn(mapping)) copyFile(path, join(privateDir, basename(path)));
    }
    return names;
  }

  cAndroidSbom(): string[] {
    const v = this.version;
    const out = join(this.work, "android-sbom");
    mkdirp(out);
    const env = this.androidEnv();
    this.runner.run(
      "android-sbom-gradle",
      [
        "./gradlew",
        "--no-daemon",
        "--init-script",
        join(this.root, CYCLONEDX_GRADLE_INIT),
        "--console=plain",
        "--max-workers=3",
        "-Dorg.gradle.jvmargs=-Xmx2g",
        "-PbentoAbis=arm64-v8a,x86_64",
        ":app:cyclonedxDirectBom",
      ],
      { cwd: join(this.root, "apps/android"), env, timeout: 5400 },
    );
    const gradle = join(out, `bento-${v}-android-gradle.cdx.json`);
    // :app's releaseRuntimeClasspath is exactly what the APK ships (feature and core modules included);
    // the aggregate would add the benchmark, baseline-profile and smoke test modules.
    const bom = JSON.parse(readText(join(this.root, "apps/android/app/build/reports/cyclonedx-direct/bom.json"))) as {
      metadata?: { component?: Record<string, unknown> };
    };
    bom.metadata ??= {};
    bom.metadata.component ??= {};
    // Gradle reports the module as `app`, version unspecified.
    Object.assign(bom.metadata.component, { name: "bento-android", version: v });
    writeText(gradle, jsonDump(bom));
    // The engine the APK embeds: bento-ffi, resolved for the Android target.
    const cargo = this.cargoSbom(
      "bento-ffi",
      "Bento for Android (engine)",
      join(out, `bento-${v}-android-cargo.cdx.json`),
    );
    return copyInto([gradle, cargo], this.android);
  }

  private component(component: string): string[] {
    switch (component) {
      case "sbom":
        return this.cSbom();
      case "cli":
        return this.cCli();
      case "desktop":
        return this.cDesktop();
      case "addons":
        return this.cAddons();
      case "android":
        return this.cAndroid();
      case "android-sbom":
        return this.cAndroidSbom();
      default:
        throw new ReleaseError(`unknown component ${component}`);
    }
  }

  // -------------------------------------------------------------------------------------- run

  run(): number {
    const o = this.o;
    mkdirp(o.out);
    const previous = join(o.out, "report.json");
    if (isFile(previous)) {
      const old = loadReport(previous);
      if (old.commit !== this.commit || old.mode !== this.report.mode) {
        say(`discarding ${o.out}: it was built from ${old.commit.slice(0, 10)} (${old.mode})`);
        for (const name of [`v${this.version}`, `android-v${this.version}`, "private", "notes", "logs"]) {
          rmrf(join(o.out, name));
        }
      } else {
        this.report.imported = old.imported;
        this.report.components = old.components;
      }
    }
    this.preflight();
    this.report.tools = {
      bun: Bun.version,
      cargo: host.which("cargo") ? toolVersion(["cargo", "--version"]).replace(/^cargo /, "") : "unavailable",
      node: this.nodeDir ? toolVersion([join(this.nodeDir, "node"), "--version"]) : "unavailable",
      "ssh-keygen": host.which("ssh-keygen") ? "OpenSSH" : "unavailable",
      "cyclonedx-npm": CYCLONEDX_NPM,
      "cargo-sbom": "apps/engine/Cargo.lock (scripts/release/src/cargo-sbom.ts)",
      "cyclonedx-gradle": "org.cyclonedx.bom 3.6.1 (init script)",
    };
    if (this.has("cli", "desktop")) this.buildConfig();
    let failed = false;
    for (const component of COMPONENTS) {
      if (!o.components.includes(component)) continue;
      const channel = component.startsWith("android") ? inventory.ANDROID : inventory.PRODUCT;
      const owned = new Set(
        inventory
          .targets(channel)
          .filter((t) => Build.owns(component, t.id))
          .map((t) => t.id),
      );
      removeTargets(channelDir(o.out, channel, this.version), this.version, owned);
      const key = `${component}@${hostId()}`;
      try {
        const names = this.component(component);
        this.report.components[key] = { status: "built", files: sorted(names).join(", ") };
      } catch (error) {
        if (!(error instanceof StepError || error instanceof ReleaseError)) throw error;
        failed = true;
        const log = error instanceof StepError ? error.log : undefined;
        this.report.components[key] = { status: "failed", detail: `${error.message}${log ? ` (log ${log})` : ""}` };
        if (o.release) break;
      }
    }
    finalize(o.root, o.out, this.version, this.report, o.signingKey, o.release);
    if (!o.keepWork) rmrf(this.work);
    return failed ? 1 : 0;
  }

  static owns(component: string, targetId: string): boolean {
    const hostName = hostId();
    if (["sbom", "android", "android-sbom"].includes(component)) return targetId === component;
    if (component === "cli") return targetId === `cli-${hostName}` || targetId === "cli-installers";
    if (component === "desktop") return targetId === `desktop-${hostName}`;
    if (component === "addons") return targetId === `addons-${hostName}`;
    return false;
  }
}

function findFiles(directory: string, accept: (name: string) => boolean): string[] {
  if (!isDir(directory)) return [];
  const found: string[] = [];
  for (const name of listDir(directory)) {
    const path = join(directory, name);
    if (isDir(path)) found.push(...findFiles(path, accept));
    else if (isFile(path) && accept(name)) found.push(path);
  }
  return found;
}

// ---------------------------------------------------------------------------------------------- finalize

/** Signs desktop update manifests that have no `.sig` yet (Android's are signed by release.sh). */
export function signUpdateManifests(root: string, directory: string, keyText: string, runnerEnv: Env): string[] {
  const manifests = listDir(directory)
    .filter((name) => inventory.DESKTOP_UPDATE_MANIFEST.test(name) && !exists(join(directory, `${name}.sig`)))
    .map((name) => join(directory, name));
  if (!manifests.length) return [];
  const env: Env = { ...runnerEnv, BENTO_UPDATE_SIGNING_KEY: keyText };
  const node = host.which("node", env.PATH) ?? "node";
  const result = spawnSync(node, [join(root, "apps/desktop/scripts/sign-update-manifest.mjs"), ...manifests], {
    env: env as NodeJS.ProcessEnv,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  if (result.status !== 0) {
    const last = splitLines((result.stderr ?? "").trim()).at(-1) ?? "";
    throw new ReleaseError(`update manifest signing failed: ${last}`);
  }
  return manifests.map((path) => basename(path));
}

export interface ChannelInfo {
  tag: string;
  update_manifests_signed?: string[];
  signed?: boolean;
  signature_checked_against?: string;
  assets?: string[];
  missing?: Record<string, string[]>;
  unsigned_update_manifests?: string[];
  unknown?: string[];
}

/** Signs update manifests, writes and signs SHA256SUMS per channel, writes notes and the report. */
export function finalize(
  root: string,
  out: string,
  version: string,
  report: Report,
  key: string | null | undefined,
  release: boolean,
): Record<string, ChannelInfo> {
  const text = changelog.read(root);
  const notesDir = join(out, "notes");
  mkdirp(notesDir);
  const channels: Record<string, ChannelInfo> = {};
  const env = envWithPathFirst(host.findNodeDir());
  const updateKey = updateKeyText();
  for (const channel of [inventory.PRODUCT, inventory.ANDROID]) {
    const directory = channelDir(out, channel, version);
    const tag = inventory.tagFor(channel, version);
    if (!isDir(directory) || !readdirSync(directory).length) continue;
    const info: ChannelInfo = { tag };
    if (updateKey && channel === inventory.PRODUCT) {
      info.update_manifests_signed = signUpdateManifests(root, directory, updateKey, env);
    }
    signing.writeSums(directory);
    if (key) {
      signing.sign(directory, key);
      let allowed = join(root, ALLOWED_SIGNERS);
      const ownLine = signing.allowedSignersLine(signing.publicKeyOf(key));
      const ownKey = ownLine.split(/\s+/).at(-1);
      const listed = signing.allowedSignersEntries(allowed).some((entry) => entry.split(/\s+/).at(-1) === ownKey);
      if (!release && !listed) {
        // Dry runs may use a throwaway key; a release must verify against the committed allowed_signers.
        allowed = join(out, "work", "allowed_signers.dry-run");
        mkdirp(dirname(allowed));
        writeText(allowed, `${ownLine}\n`);
        info.signature_checked_against = "the signing key's own public key (it is not in allowed_signers)";
      } else {
        info.signature_checked_against = ALLOWED_SIGNERS;
      }
      signing.verify(directory, allowed);
      info.signed = true;
    } else {
      info.signed = false;
    }
    const names = filesIn(directory).map((path) => basename(path));
    info.assets = sorted(names);
    info.missing = inventory.missing(names, channel, version);
    info.unsigned_update_manifests = inventory.unsignedManifests(names);
    info.unknown = sorted(names.filter((n) => !signing.EXCLUDED.has(n) && inventory.classify(n, version) === null));
    const [body] = changelog.releaseNotes(text, version, !release);
    writeText(join(notesDir, `${tag}.md`), releaseNotesDocument(body, tag, channel));
    channels[tag] = info;
  }
  const data = { ...report, channels };
  writeText(join(out, "report.json"), jsonDump(data));
  writeText(join(out, "REPORT.md"), renderReport(data));
  say(`report: ${join(out, "REPORT.md")}`);
  return channels;
}

export function releaseNotesDocument(body: string, tag: string, channel: string): string {
  const title = channel === inventory.PRODUCT ? "Bento" : "Bento para Android";
  return (
    `${body.trimEnd()}\n\n` +
    "## Verify your download · Verifica tu descarga\n\n" +
    `Every file of ${title} \`${tag}\` is listed in \`SHA256SUMS\`, signed with the Bento release key ` +
    "(`SHA256SUMS.sig`, OpenSSH signature, namespace `bento-release`):\n\n" +
    "```sh\n" +
    "curl -fsSLO https://raw.githubusercontent.com/invrnt/bento/main/scripts/release/allowed_signers\n" +
    "ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release -s SHA256SUMS.sig < SHA256SUMS\n" +
    "sha256sum --check --ignore-missing SHA256SUMS\n" +
    "```\n\n" +
    "Guía: https://github.com/invrnt/bento/blob/main/docs/user/es/verificar-descargas.md · " +
    "Guide: https://github.com/invrnt/bento/blob/main/docs/user/en/verify-downloads.md\n"
  );
}

export function renderReport(data: Report & { channels: Record<string, ChannelInfo> }): string {
  const tools = Object.entries(data.tools ?? {});
  const lines = [
    `# Bento ${data.version} — ${data.mode}`,
    "",
    `- Commit \`${data.commit}\`${data.dirty ? " (uncommitted changes)" : ""} · built on ${data.host} · ${data.created}`,
    tools.length ? `- Tools: ${tools.map(([k, v]) => `${k} ${v}`).join(", ")}` : "- Tools: (finalize only)",
  ];
  if (data.mode !== "release") lines.push("- **Dry run: these files must never be published.**");
  lines.push("", "## Components", "", "| Component | Status | Detail |", "|---|---|---|");
  for (const [name, info] of Object.entries(data.components)) {
    lines.push(`| ${name} | ${info.status} | ${info.detail || info.files || ""} |`);
  }
  for (const item of data.imported ?? []) {
    lines.push(`| import ${item.host} | imported | ${item.files} files from ${item.from} |`);
  }
  for (const [tag, info] of Object.entries(data.channels)) {
    lines.push("", `## ${tag}`, "", `- SHA256SUMS signed: ${info.signed ? "yes" : "**no**"}`);
    if (info.signature_checked_against) lines.push(`- Signature verified against ${info.signature_checked_against}`);
    if (info.unsigned_update_manifests?.length) {
      lines.push(`- Update manifests without \`.sig\`: ${info.unsigned_update_manifests.join(", ")}`);
    }
    if (info.unknown?.length) lines.push(`- Files outside the inventory: ${info.unknown.join(", ")}`);
    const missing = Object.entries(info.missing ?? {});
    if (missing.length) {
      lines.push("- Missing for a complete release:");
      for (const [targetId, patterns] of missing) {
        const builtOn = inventory.target(targetId).builtOn;
        const shown = patterns.map((p) => `\`${p.replace(/^\^|\$$/g, "").replace(/\\(.)/g, "$1")}\``);
        lines.push(`  - \`${targetId}\` (build on ${builtOn}): ${shown.join(", ")}`);
      }
    } else {
      lines.push("- Complete: every target is present.");
    }
    lines.push(
      `- Assets (${info.assets?.length ?? 0}): ${(info.assets ?? []).map((name) => `\`${name}\``).join(", ")}`,
    );
  }
  if (data.notes?.length) lines.push("", "## Notes", "", ...data.notes.map((note) => `- ${note}`));
  return `${lines.join("\n")}\n`;
}
