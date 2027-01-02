import { describe, expect, test } from "bun:test";
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { listArchive, writeTarGz, writeZip } from "../src/archive.ts";
import * as build from "../src/build.ts";
import * as changelog from "../src/changelog.ts";
import { components, main, parseArgs } from "../src/cli.ts";
import { ReleaseError, StepError } from "../src/errors.ts";
import * as inventory from "../src/inventory.ts";
import { host, Runner, type RunOptions, type StepRunner } from "../src/runner.ts";
import * as signing from "../src/signing.ts";
import { git, HAVE_SSH_KEYGEN, REPO, REPO_VERSION, run, TempDir, throwsType, write, writeFile } from "./helpers.ts";

const V = "0.1.0";

describe("inventory", () => {
  test("classifies the names the site and updaters use", () => {
    const cases: Record<string, string> = {
      "bento_0.1.0_amd64.deb": "desktop-linux-x64",
      "bento-desktop_0.1.0_amd64.deb": "desktop-linux-x64",
      "Bento-linux-x64-0.1.0.zip": "desktop-linux-x64",
      "bento-update-linux-x64.json.sig": "desktop-linux-x64",
      "Bento-0.1.0-Setup.exe": "desktop-windows-x64",
      RELEASES: "desktop-windows-x64",
      "Bento-0.1.0-arm64.dmg": "desktop-macos-arm64",
      "SHA256SUMS-macos-x64": "desktop-macos-x64",
      "bento-cli-0.1.0-linux-arm64.tar.gz": "cli-linux-arm64",
      "bento-cli_0.1.0_amd64.deb": "cli-linux-x64",
      "bento-cli-0.1.0-windows-x64.zip": "cli-windows-x64",
      "install.ps1": "cli-installers",
      "bento-0.1.0-cargo.cdx.json": "sbom",
      "bento-0.1.0-npm-web.cdx.json": "sbom",
      "bento-android-0.1.0-universal.apk": "android",
      "bento-update-android-arm64.json.sig": "android",
      "SHA256SUMS-android-0.1.0.txt": "android",
      "bento-0.1.0-android-gradle.cdx.json": "android-sbom",
      "bento-0.1.0-android-cargo.cdx.json": "android-sbom",
    };
    for (const [name, target] of Object.entries(cases))
      expect([name, inventory.classify(name, V)?.id]).toEqual([name, target]);
    for (const name of [
      "Bento-0.2.0-Setup.exe",
      "notes.txt",
      "bento-cli-0.1.0-linux-x64.tar.gz.sha256",
      "Bento-0.1.0 Setup.exe",
      // Python-era assets are no longer part of a release.
      "bento_api-0.1.0-py3-none-any.whl",
      "bento-0.1.0-python.cdx.json",
      "bento-0.1.0-android-python.cdx.json",
    ]) {
      expect([name, inventory.classify(name, V)]).toEqual([name, null]);
    }
  });

  test("the site's checksum targets are produced", () => {
    // apps/site/scripts/lib/release.mjs links SHA256SUMS-<target> for these targets.
    const site = readFileSync(join(REPO, "apps/site/scripts/lib/release.mjs"), "utf8");
    for (const target of ["linux-x64", "windows-x64", "macos-x64", "macos-arm64"]) {
      expect(site).toContain(`"${target}": "${target}"`);
      expect(inventory.classify(`SHA256SUMS-${target}`, V)).not.toBeNull();
    }
  });

  test("missing and unsigned", () => {
    const names = ["bento-0.1.0-npm-web.cdx.json", "bento-update-linux-x64.json"];
    const missing = inventory.missing(names, inventory.PRODUCT, V);
    expect(missing.sbom).toEqual([
      "^bento-0\\.1\\.0-cargo\\.cdx\\.json$",
      "^bento-0\\.1\\.0-npm-desktop\\.cdx\\.json$",
    ]);
    expect(missing).toHaveProperty("desktop-windows-x64");
    expect(inventory.unsignedManifests(names)).toEqual(["bento-update-linux-x64.json"]);
    expect(inventory.tagFor(inventory.ANDROID, V)).toBe("android-v0.1.0");
  });
});

describe("removeTargets", () => {
  const t = new TempDir();
  test("rebuilding a target keeps imported files", () => {
    const directory = t.path("v0.1.0");
    write(directory, ["Bento-linux-x64-0.1.0.zip", "Bento-0.1.0-x64.dmg", "SHA256SUMS"]);
    build.removeTargets(directory, V, new Set(["desktop-linux-x64"]));
    expect(readdirSync(directory).sort()).toEqual(["Bento-0.1.0-x64.dmg", "SHA256SUMS"]);
  });
});

function report(mode = "dry-run"): build.Report {
  return build.newReport({
    version: V,
    mode,
    commit: "0".repeat(40),
    dirty: false,
    host: "linux-x64",
    created: "2026-11-24T00:00:00+00:00",
  });
}

describe("finalize", () => {
  const t = new TempDir();

  test("unsigned dry-run report", () => {
    const out = t.path("out");
    write(join(out, "v0.1.0"), ["bento-0.1.0-cargo.cdx.json", "install.sh", "install.ps1", "stray.bin"]);
    const channels = build.finalize(REPO, out, V, report(), null, false);
    const info = channels["v0.1.0"] as build.ChannelInfo;
    expect(info.signed).toBe(false);
    expect(info.missing).not.toHaveProperty("cli-installers");
    expect(info.unknown).toEqual(["stray.bin"]);
    expect(signing.checkSums(join(out, "v0.1.0"))).toEqual([]);
    const rendered = readFileSync(join(out, "REPORT.md"), "utf8");
    expect(rendered).toContain("Dry run: these files must never be published");
    expect(rendered).toContain("`desktop-windows-x64` (build on Windows x64)");
    expect(rendered).toContain("`bento-0.1.0-npm-web.cdx.json`");
    const notes = readFileSync(join(out, "notes", "v0.1.0.md"), "utf8");
    expect(notes).toContain("### ");
    expect(notes).toContain("ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release");
    expect(JSON.parse(readFileSync(join(out, "report.json"), "utf8")).channels["v0.1.0"].tag).toBe("v0.1.0");
  });

  test.skipIf(!HAVE_SSH_KEYGEN)("a dry run signs and checks against the key itself", () => {
    const out = t.path("out");
    write(join(out, "v0.1.0"), ["install.sh"]);
    write(join(out, "android-v0.1.0"), ["bento-0.1.0-android-gradle.cdx.json"]);
    const channels = build.finalize(REPO, out, V, report(), t.sshKey(), false);
    for (const tag of ["v0.1.0", "android-v0.1.0"]) {
      expect(channels[tag]?.signed).toBe(true);
      expect(Bun.file(join(out, tag, "SHA256SUMS.sig")).size).toBeGreaterThan(0);
    }
    expect(channels["v0.1.0"]?.signature_checked_against).toContain("own public key");
  });
});

describe("preflight", () => {
  const t = new TempDir();

  test("release mode is strict", () => {
    const root = t.gitFixture();
    writeFileSync(join(root, "untracked.txt"), "x");
    process.env[build.EVIDENCE_ENV] = t.path("missing-local-ci.md");
    const b = new build.Build({ root, version: REPO_VERSION, out: t.path("out"), release: true, components: ["sbom"] });
    const message = throwsType(() => b.preflight(), ReleaseError);
    for (const expected of [
      `no ## [${REPO_VERSION}] section`,
      "not clean",
      `tag v${REPO_VERSION} does not exist`,
      "local-ci.md",
      "signing key",
      "allowed_signers",
    ]) {
      expect(message).toContain(expected);
    }
  });

  test("a dry run tolerates what a release refuses", () => {
    const root = t.gitFixture();
    writeFileSync(join(root, "untracked.txt"), "x");
    host.which = (command: string) => `/usr/bin/${command}`;
    host.findNodeDir = () => "/usr/bin";
    const b = new build.Build({ root, version: REPO_VERSION, out: t.path("out"), components: ["sbom"] });
    b.preflight();
    expect(b.report.notes).toContain("built from a working tree with uncommitted changes");
  });

  test("a Linux x64 desktop release needs appimagetool and the pinned AppImage runtime", () => {
    const root = t.gitFixture();
    host.platform = "linux";
    host.arch = "x64";
    host.which = (command: string) => (command === "appimagetool" ? null : `/usr/bin/${command}`);
    host.findNodeDir = () => "/usr/bin";
    process.env[build.APPIMAGE_RUNTIME_ENV] = "";
    const b = new build.Build({
      root,
      version: REPO_VERSION,
      out: t.path("out"),
      release: true,
      components: ["desktop"],
    });
    expect(throwsType(() => b.preflight(), ReleaseError)).toContain(
      `the Linux AppImage needs appimagetool on PATH and ${build.APPIMAGE_RUNTIME_ENV} naming the type2 runtime`,
    );
    host.which = (command: string) => `/usr/bin/${command}`;
    process.env[build.APPIMAGE_RUNTIME_ENV] = t.path("runtime-x86_64");
    expect(build.appImageToolsProblem()).toContain(build.APPIMAGE_RUNTIME_ENV);
    writeFile(t.path("runtime-x86_64"), "runtime");
    expect(build.appImageToolsProblem()).toBeNull();
    delete process.env[build.APPIMAGE_RUNTIME_ENV];
  });

  test("a version mismatch fails even in a dry run", () => {
    const root = t.gitFixture();
    throwsType(
      () => new build.Build({ root, version: "99.0.0", out: t.path("out"), components: ["sbom"] }).preflight(),
      ReleaseError,
    );
  });

  test("tools the components need are checked", () => {
    const root = t.gitFixture();
    host.which = () => null;
    host.findNodeDir = () => null;
    const b = new build.Build({
      root,
      version: REPO_VERSION,
      out: t.path("out"),
      components: ["sbom", "cli", "addons"],
    });
    const message = throwsType(() => b.preflight(), ReleaseError);
    for (const expected of ["cargo not found", "cmake not found", "Node.js 22-25"]) {
      expect(message).toContain(expected);
    }
  });

  test("CI evidence accepts HEAD or a commit with the same tree", () => {
    const root = t.gitFixture();
    const tested = git(root, "rev-parse", "HEAD");
    const tree = git(root, "rev-parse", "HEAD^{tree}");
    const evidence = t.path("state", "local-ci.md");
    writeFile(
      evidence,
      `# Local CI\n\n### Local CI PASS — \`${tested.slice(0, 10)}\` (HEAD)\n\n- Commit \`${tested}\` · tree \`${tree}\` · x\n`,
    );
    expect(build.ciEvidenceProblems(root, tested, evidence)).toEqual([]);
    git(root, "commit", "-q", "--allow-empty", "-m", "same tree");
    expect(build.ciEvidenceProblems(root, git(root, "rev-parse", "HEAD"), evidence)).toEqual([]);
    writeFileSync(join(root, "VERSION"), "0.1.0\n\n");
    git(root, "commit", "-qam", "untested change");
    expect(build.ciEvidenceProblems(root, git(root, "rev-parse", "HEAD"), evidence).length).toBeGreaterThan(0);
  });

  test("the CI evidence path follows the environment", () => {
    process.env[build.EVIDENCE_ENV] = t.path("log.md");
    expect(build.evidencePath()).toBe(t.path("log.md"));
  });

  function signedReleaseFixture(): string {
    const root = t.gitFixture();
    const notes = join(root, "CHANGELOG.md");
    writeFileSync(notes, changelog.cut(readFileSync(notes, "utf8"), REPO_VERSION, "2026-12-07"));
    const key = t.sshKey();
    writeFile(join(root, build.ALLOWED_SIGNERS), `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "cut release");
    git(root, "config", "gpg.format", "ssh");
    git(root, "config", "user.signingkey", key);
    git(root, "tag", "-s", `v${REPO_VERSION}`, "-m", `Bento ${REPO_VERSION}`);
    return root;
  }

  const releaseEnv = (): void => {
    for (const name of [
      "BENTO_RELEASE_SIGNING_KEY",
      "BENTO_UPDATE_SIGNING_KEY",
      "BENTO_UPDATE_SIGNING_KEY_FILE",
      "BENTO_UPDATE_PUBLIC_KEY",
      "BENTO_TELEGRAM_API_ID",
      "BENTO_TELEGRAM_API_HASH",
      "BENTO_RELAY_URL",
      "BENTO_PUBLIC_SITE_URL",
    ]) {
      process.env[name] = "";
    }
    process.env[build.EVIDENCE_ENV] = t.path("missing-local-ci.md");
    host.which = (command: string) => `/usr/bin/${command}`;
    host.findNodeDir = () => "/usr/bin";
  };

  test.skipIf(!HAVE_SSH_KEYGEN)("--for-import sbom needs no signing keys or CI evidence", () => {
    const root = signedReleaseFixture();
    releaseEnv();
    new build.Build({
      root,
      version: REPO_VERSION,
      out: t.path("out"),
      release: true,
      components: ["sbom"],
      forImport: true,
    }).preflight();
  });

  test.skipIf(!HAVE_SSH_KEYGEN)("--for-import android-sbom needs no signing keys or Android tag", () => {
    const root = signedReleaseFixture();
    releaseEnv();
    host.platform = "linux";
    new build.Build({
      root,
      version: REPO_VERSION,
      out: t.path("out"),
      release: true,
      components: ["android-sbom"],
      forImport: true,
    }).preflight();
  });

  test("--for-import rejects the signed android component", () => {
    const root = t.gitFixture();
    host.platform = "linux";
    host.which = (command: string) => `/usr/bin/${command}`;
    host.findNodeDir = () => "/usr/bin";
    const b = new build.Build({
      root,
      version: REPO_VERSION,
      out: t.path("out"),
      components: ["android"],
      forImport: true,
    });
    expect(throwsType(() => b.preflight(), ReleaseError)).toContain("release.sh --unsigned");
  });

  test("the android component needs cargo-ndk", () => {
    const root = t.gitFixture();
    host.platform = "linux";
    host.which = (command: string) => (command === "cargo-ndk" ? null : `/usr/bin/${command}`);
    host.findNodeDir = () => "/usr/bin";
    const b = new build.Build({ root, version: REPO_VERSION, out: t.path("out"), components: ["android"] });
    expect(throwsType(() => b.preflight(), ReleaseError)).toContain("cargo-ndk not found");
  });

  test("tar.xz uses multithreaded xz when available", () => {
    const source = t.path("dist", "Bento-linux-x64");
    const tarball = t.path("stage", "Bento-linux-x64-0.1.0.tar.xz");
    host.which = () => "/usr/bin/xz";
    expect(build.tarXzCommand(source, tarball).slice(0, 4)).toEqual(["tar", "-c", "-I", "xz -T0 -6"]);
    host.which = () => null;
    expect(build.tarXzCommand(source, tarball).slice(0, 2)).toEqual(["tar", "-cJf"]);
  });
});

describe("runner", () => {
  const t = new TempDir();

  test("logs redact secret values and failures throw", () => {
    const env = { ...process.env, BENTO_TELEGRAM_API_HASH: "0123456789abcdef-not-a-real-hash" };
    const runner = new Runner(t.tmp, t.path("logs"), env);
    const log = runner.run("echo", [
      process.execPath,
      "-e",
      "console.log('hash=' + process.env.BENTO_TELEGRAM_API_HASH)",
    ]);
    const text = readFileSync(log, "utf8");
    expect(text).toContain("hash=[redacted]");
    expect(text).not.toContain("not-a-real-hash");
    throwsType(() => runner.run("fail", [process.execPath, "-e", "process.exit(3)"]), StepError);
  });

  test("recreates a log dir discarded after the constructor", () => {
    const runner = new Runner(t.tmp, t.path("logs"), process.env);
    rmSync(t.path("logs"), { recursive: true }); // Build.run discards logs/ of a stale build after creating the Runner
    expect(Bun.file(runner.run("ok", [process.execPath, "-e", ""])).size).toBeGreaterThan(0);
  });
});

const HOSTS: Record<string, [string, string]> = {
  "linux-x64": ["linux", "x64"],
  "linux-arm64": ["linux", "arm64"],
  "macos-x64": ["darwin", "x64"],
  "macos-arm64": ["darwin", "arm64"],
  "windows-x64": ["win32", "x64"],
};

describe("addons inventory", () => {
  const t = new TempDir();

  test("archive names match the Rust addon manager", () => {
    // apps/engine/crates/bento-adapters/src/runtime/addon_manager.rs: `addon_archive_name`, `addon_executable_name`.
    const source = readFileSync(join(REPO, "apps/engine/crates/bento-adapters/src/runtime/addon_manager.rs"), "utf8");
    expect(source).toContain('format!("{prefix}-{os_name}-{arch_name}.{ext}")');
    expect(source).toContain('let ext = if os_name == "win32" { "zip" } else { "tar.gz" };');
    expect(source).toContain('"faces" => "bento-faces",');
    expect(source).toContain('"pets" => "bento-pets",');
    const node: Record<string, string> = { linux: "linux", macos: "darwin", windows: "win32" };
    for (const hostName of Object.keys(HOSTS)) {
      const [system, arch] = hostName.split("-") as [string, string];
      const names = build.addonArchiveNames(hostName);
      const ext = system === "windows" ? "zip" : "tar.gz";
      expect(names.ocr).toBe(`bento-ocr-${node[system]}-${arch}.${ext}`);
      expect(names.faces).toBe(`bento-faces-${node[system]}-${arch}.${ext}`);
      expect(names.pets).toBe(`bento-pets-${node[system]}-${arch}.${ext}`);
      expect(names["llama-server"]).toBe(`bento-llama-server-${node[system]}-${arch}.${ext}`);
      for (const name of Object.values(names)) expect(inventory.classify(name, V)?.id).toBe(`addons-${hostName}`);
      const windows = system === "windows";
      expect(build.addonExecutable("ocr", windows)).toBe(windows ? "bento-ocr.exe" : "bento-ocr");
      expect(build.addonExecutable("faces", windows)).toBe(windows ? "bento-faces.exe" : "bento-faces");
      expect(build.addonExecutable("pets", windows)).toBe(windows ? "bento-pets.exe" : "bento-pets");
      expect(build.addonExecutable("llama-server", windows)).toBe(windows ? "llama-server.exe" : "llama-server");
    }
  });

  test("every addon host is a target and missing until built", () => {
    const ids = new Set(inventory.targets(inventory.PRODUCT).map((target) => target.id));
    for (const hostName of Object.keys(HOSTS)) expect(ids.has(`addons-${hostName}`)).toBe(true);
    const missing = inventory.missing(["bento-ocr-linux-x64.tar.gz"], inventory.PRODUCT, V);
    expect(missing["addons-linux-x64"]).toEqual([
      "^bento-faces-linux-x64\\.tar\\.gz$",
      "^bento-pets-linux-x64\\.tar\\.gz$",
      "^bento-llama-server-linux-x64\\.tar\\.gz$",
    ]);
    expect(missing["addons-windows-x64"]).toEqual([
      "^bento-ocr-win32-x64\\.zip$",
      "^bento-faces-win32-x64\\.zip$",
      "^bento-pets-win32-x64\\.zip$",
      "^bento-llama-server-win32-x64\\.zip$",
    ]);
    for (const name of ["bento-ocr-macos-arm64.tar.gz", "bento-ocr-win32-x64.tar.gz", "bento-ocr-linux-x64.zip"]) {
      expect(inventory.classify(name, V)).toBeNull();
    }
  });

  test("hosts that build the desktop app or the CLI build the addons", () => {
    void t;
    for (const [hostName, [platform, arch]] of Object.entries(HOSTS)) {
      host.platform = platform;
      host.arch = arch;
      expect(build.hostId()).toBe(hostName);
      const chosen = build.defaultComponents();
      expect(chosen).toContain("addons");
      expect(chosen.some((c) => c === "desktop" || c === "cli")).toBe(true);
      expect(build.Build.owns("addons", `addons-${hostName}`)).toBe(true);
      expect(build.Build.owns("addons", hostName !== "linux-x64" ? "addons-linux-x64" : "cli")).toBe(false);
      expect(build.Build.owns("cli", `addons-${hostName}`)).toBe(false);
    }
    expect(build.MIN_FREE_GB).toHaveProperty("addons");
    expect(build.COMPONENTS).toContain("addons");
  });
});

describe("archives", () => {
  const t = new TempDir();

  test("archiveHasExecutable reads tar.gz and zip; exec bits and layout survive", () => {
    const bundle = t.path("linux-x64");
    write(bundle, ["llama-server", "libllama.so"]);
    write(join(bundle, "licenses"), ["LICENSE-llama.cpp"]);
    const archive = writeTarGz(bundle, t.path("bento-llama-server-linux-x64.tar.gz"), "linux-x64");
    expect(build.archiveHasExecutable(archive, "llama-server")).toBe(true);
    expect(build.archiveHasExecutable(archive, "bento-ocr")).toBe(false);
    const zipped = writeZip(bundle, t.path("bento-llama-server-win32-x64.zip"), "linux-x64");
    expect(build.archiveHasExecutable(zipped, "llama-server")).toBe(true);
    expect(build.archiveHasExecutable(zipped, "llama-server.exe")).toBe(false);
    expect(listArchive(zipped).map((m) => m.name)).toContain("linux-x64/licenses/LICENSE-llama.cpp");
  });

  test("system tools extract what the writers produce", () => {
    const bundle = t.path("bento");
    write(bundle, ["bento", "build-config.json"]);
    Bun.spawnSync(["chmod", "755", join(bundle, "bento")]);
    const tarball = writeTarGz(bundle, t.path("out", "bento-cli.tar.gz"), "bento");
    mkdirSync(t.path("x"));
    run(["tar", "-xzf", tarball, "-C", t.path("x")]);
    expect(readFileSync(t.path("x", "bento", "bento"), "utf8")).toBe("content of bento");
    expect(run(["tar", "-tvzf", tarball])).toContain("rwxr-xr-x");
    if (Bun.which("unzip")) {
      const zipped = writeZip(bundle, t.path("out", "bento-cli.zip"), "bento");
      mkdirSync(t.path("z"));
      run(["unzip", "-q", zipped, "-d", t.path("z")]);
      expect(readFileSync(t.path("z", "bento", "build-config.json"), "utf8")).toBe("content of build-config.json");
    }
  });
});

/** Stands in for build-addons.sh: writes the archives it would produce into its --out directory. */
class FakeAddonsRunner implements StepRunner {
  calls: [string, string[]][] = [];
  constructor(
    readonly logDir: string,
    private names: Record<string, string>,
    private withExecutables = true,
  ) {}

  run(step: string, command: string[], _options?: RunOptions): string {
    this.calls.push([step, command]);
    const out = command[command.indexOf("--out") + 1] as string;
    const only = command[command.indexOf("--only") + 1] as string;
    mkdirSync(out, { recursive: true });
    for (const [addon, name] of Object.entries(this.names)) {
      if (only !== "all" && !only.split(",").includes(addon)) continue;
      const staging = join(out, `stage-${addon}`, "bundle");
      write(staging, [this.withExecutables ? build.addonExecutable(addon, false) : "README"]);
      writeTarGz(staging, join(out, name), "bundle");
    }
    return out;
  }
}

describe.skipIf(process.platform === "win32")("addons component", () => {
  const t = new TempDir();

  function buildObject(runner: FakeAddonsRunner, release = false): build.Build {
    return new build.Build(
      { root: t.tmp, version: V, out: t.path("out"), release, components: ["addons"] },
      { runner, commit: "0".repeat(40), dirty: false, report: report() },
    );
  }

  test("archives land in the product channel and its SHA256SUMS", () => {
    const names = build.addonArchiveNames();
    const runner = new FakeAddonsRunner(t.path("logs"), names);
    const b = buildObject(runner);
    delete process.env[build.SKIP_LLAMA_SERVER_ENV];
    expect(b.cAddons().sort()).toEqual(Object.values(names).sort());
    const command = runner.calls[0]?.[1] as string[];
    expect(command.slice(0, 2)).toEqual(["bash", build.BUILD_ADDONS_SH]);
    expect(command[command.indexOf("--only") + 1]).toBe("all");
    build.finalize(REPO, b.o.out, V, b.report, null, false);
    const sums = signing.parseSums(readFileSync(join(b.product, signing.SUMS), "utf8"));
    for (const name of Object.values(names)) expect(sums.has(name)).toBe(true);
    const info = JSON.parse(readFileSync(join(b.o.out, "report.json"), "utf8")).channels["v0.1.0"];
    expect(info.missing).not.toHaveProperty(`addons-${build.hostId()}`);
    expect(info.unknown).toEqual([]);
  });

  test("an archive without its executable fails", () => {
    delete process.env[build.SKIP_LLAMA_SERVER_ENV];
    const b = buildObject(new FakeAddonsRunner(t.path("logs"), build.addonArchiveNames(), false));
    throwsType(() => b.cAddons(), StepError);
  });

  test("skipping llama-server is a dry-run-only shortcut", () => {
    const names = build.addonArchiveNames();
    const runner = new FakeAddonsRunner(t.path("logs"), names);
    const b = buildObject(runner);
    process.env[build.SKIP_LLAMA_SERVER_ENV] = "1";
    expect(b.cAddons()).toEqual([names.ocr, names.faces, names.pets]);
    expect(runner.calls[0]?.[1].at(-1)).toBe("ocr,faces,pets");
    expect(b.report.notes.some((note) => note.includes("llama-server addon skipped"))).toBe(true);
    throwsType(() => buildObject(runner, true).cAddons(), StepError);
  });
});

/** Stands in for build-engine.sh and the smoke steps of the CLI component. */
class FakeCliRunner implements StepRunner {
  calls: [string, string[]][] = [];
  constructor(readonly logDir: string) {}
  run(step: string, command: string[]): string {
    this.calls.push([step, command]);
    if (step === "cli-build") {
      const out = command[command.indexOf("--out") + 1] as string;
      write(out, ["bento", "bento-sidecar", "libheif.so.1"]);
    }
    if (step === "cli-deb") {
      write(command[4] as string, [`bento-cli_${V}_${command[5]}.deb`]);
    }
    return "";
  }
}

describe.skipIf(process.platform === "win32")("CLI component", () => {
  const t = new TempDir();

  test("archives the Rust binary with its libraries and public build config", () => {
    const root = t.path("root");
    write(join(root, "scripts/install"), ["install.sh", "install.ps1"]);
    writeFile(
      join(root, "apps/desktop/resources/build-config.json"),
      JSON.stringify({ BENTO_RELAY_URL: "https://relay.bento.example", engine: "rust", BENTO_TELEGRAM_API_HASH: "" }),
    );
    host.platform = "linux";
    host.arch = "x64";
    host.which = (command: string) => (command === "dpkg-deb" ? "/usr/bin/dpkg-deb" : null);
    const runner = new FakeCliRunner(t.path("logs"));
    const b = new build.Build(
      { root, version: V, out: t.path("out"), components: ["cli"] },
      { runner, commit: "0".repeat(40), dirty: false, report: report() },
    );
    const names = b.cCli();
    expect(names.sort()).toEqual([
      `bento-cli-${V}-linux-x64.tar.gz`,
      `bento-cli_${V}_amd64.deb`,
      "install.ps1",
      "install.sh",
    ]);
    expect(runner.calls[0]?.[1].slice(0, 2)).toEqual(["bash", build.BUILD_ENGINE_SH]);
    expect(runner.calls.map(([step]) => step)).toEqual([
      "cli-build",
      "cli-smoke-version",
      "cli-smoke-daemon-start",
      "cli-smoke-daemon-status",
      "cli-smoke-daemon-stop",
      "cli-deb",
    ]);
    const members = listArchive(join(b.product, `bento-cli-${V}-linux-x64.tar.gz`)).map((m) => m.name);
    expect(members).toContain("bento/bento");
    expect(members).toContain("bento/libheif.so.1");
    expect(members).toContain("bento/build-config.json");
    expect(members).not.toContain("bento/bento-sidecar");
    const config = JSON.parse(readFileSync(join(b.work, "cli", "bento", "build-config.json"), "utf8"));
    expect(config).toEqual({ BENTO_RELAY_URL: "https://relay.bento.example" });
  });
});

describe("cli", () => {
  test("components and aliases", () => {
    expect(components(parseArgs(["build", "--only", "sbom,cli", "--skip", "cli"]))).toEqual(["sbom"]);
    expect(components(parseArgs(["build", "--only", "addons,cli"]))).toEqual(["cli", "addons"]);
    throwsType(() => components(parseArgs(["build", "--only", "ios"])), ReleaseError);
    throwsType(() => components(parseArgs(["build", "--only", "backend"])), ReleaseError);
    expect(main(["version", "check"])).toBe(0);
  });

  test("usage errors exit 2", () => {
    expect(main(["version", "frob"])).toBe(2);
    expect(main(["build", "--nope"])).toBe(2);
    expect(main(["tag", "--channel", "ios"])).toBe(2);
  });
});
