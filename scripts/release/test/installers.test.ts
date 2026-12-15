/** The installers carry the release key and refuse a SHA256SUMS whose signature does not verify. */

import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { arch, platform } from "node:os";
import { join } from "node:path";
import { writeTarGz, writeZip } from "../src/archive.ts";
import * as signing from "../src/signing.ts";
import { HAVE_SSH_KEYGEN, makeExecutable, REPO, TempDir } from "./helpers.ts";

const INSTALLERS = [
  "scripts/install/install.sh",
  "scripts/install/install-desktop.sh",
  "scripts/install/install.ps1",
  "scripts/install/install-desktop.ps1",
];
const EMBEDDED_SH = /^RELEASE_ALLOWED_SIGNERS='([^']*)'/gm;
const EMBEDDED_PS1 = /^\$ReleaseAllowedSigners = '([^']*)'/gm;
const VERSION = "9.9.9";

function embeddedSigners(path: string): string[] {
  const text = readFileSync(join(REPO, path), "utf8");
  const found = [...text.matchAll(path.endsWith(".ps1") ? EMBEDDED_PS1 : EMBEDDED_SH)].map((m) => m[1] as string);
  if (found.length !== 1) throw new Error(`${path}: expected one embedded release key block, found ${found.length}`);
  return (found[0] as string)
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
}

describe("embedded key", () => {
  test("installers embed exactly the committed allowed_signers", () => {
    const committed = signing.allowedSignersEntries(join(REPO, "scripts/release/allowed_signers"));
    expect(committed.length).toBeGreaterThan(0);
    for (const path of INSTALLERS) expect([path, embeddedSigners(path)]).toEqual([path, committed]);
  });

  test("installers fetch and check the signature", () => {
    for (const path of INSTALLERS) {
      const text = readFileSync(join(REPO, path), "utf8");
      expect(text).toContain("SHA256SUMS.sig");
      expect(text).toMatch(/"-Y",? "verify"|-Y verify -f/);
    }
  });
});

const OS_NAME = ({ linux: "linux", darwin: "macos" } as Record<string, string>)[platform()];
const ARCH = ({ x64: "x64", arm64: "arm64" } as Record<string, string>)[arch()];
const CAN_INSTALL = HAVE_SSH_KEYGEN && !!Bun.which("sh") && !!Bun.which("curl") && !!OS_NAME && !!ARCH;

describe.skipIf(!CAN_INSTALL)("install.sh signature", () => {
  const t = new TempDir();
  let release = "";
  let home = "";
  let key = "";
  let allowed = "";

  function setUp(): void {
    release = t.path("release");
    const app = t.path("bento");
    makeExecutable(join(app, "bento"), "#!/bin/sh\necho bento\n");
    writeTarGz(app, join(release, `bento-cli-${VERSION}-${OS_NAME}-${ARCH}.tar.gz`), "bento");
    signing.writeSums(release);
    key = t.sshKey();
    allowed = t.path("allowed_signers");
    writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    home = t.path("home");
    mkdirSync(home);
  }

  function install(extra: Record<string, string> = {}) {
    const env = {
      PATH: process.env.PATH ?? "",
      HOME: home,
      TMPDIR: t.tmp,
      BENTO_CLI_VERSION: VERSION,
      BENTO_CLI_BASE_URL: `file://${release}`,
      ...extra,
    };
    return spawnSync("sh", [join(REPO, "scripts/install/install.sh")], { env, encoding: "utf8" });
  }

  const installed = (): boolean => existsSync(join(home, ".local/bin/bento"));

  test("a good signature installs", () => {
    setUp();
    signing.sign(release, key);
    const result = install({ BENTO_ALLOWED_SIGNERS: allowed });
    expect([result.status, result.stderr]).toEqual([0, result.stderr]);
    expect(installed()).toBe(true);
    expect(result.stdout).not.toContain("signature was not checked");
  });

  test("with progress on, the archive still installs", () => {
    setUp();
    signing.sign(release, key);
    const result = install({ BENTO_ALLOWED_SIGNERS: allowed, BENTO_INSTALL_PROGRESS: "1" });
    expect([result.status, result.stderr]).toEqual([0, result.stderr]);
    expect(installed()).toBe(true);
    expect(result.stdout).toContain("Verified (SHA-256");
  });

  test.skipIf(OS_NAME !== "linux")("deb mode verifies the .deb and hands it to apt", () => {
    setUp();
    const debArch = ARCH === "x64" ? "amd64" : "arm64";
    const deb = `bento-cli_${VERSION}_${debArch}.deb`;
    writeFileSync(join(release, deb), "not really a deb");
    signing.writeSums(release);
    signing.sign(release, key);
    const bin = t.path("fake-bin");
    const log = t.path("apt.log");
    // Root runs apt-get itself; anyone else goes through sudo: both fakes log their arguments.
    makeExecutable(join(bin, "apt-get"), `#!/bin/sh\necho "apt-get $*" >> "${log}"\n`);
    makeExecutable(join(bin, "sudo"), `#!/bin/sh\necho "sudo" >> "${log}"\nexec "$@"\n`);
    const result = install({
      BENTO_ALLOWED_SIGNERS: allowed,
      BENTO_CLI_PACKAGE: "deb",
      PATH: `${bin}:${process.env.PATH ?? ""}`,
    });
    expect([result.status, result.stderr]).toEqual([0, result.stderr]);
    expect(readFileSync(log, "utf8")).toMatch(new RegExp(`apt-get install -y --allow-downgrades \\S+/${deb}`));
    expect(installed()).toBe(false);
  });

  test.skipIf(OS_NAME !== "linux")("deb mode refuses a .deb that does not match SHA256SUMS", () => {
    setUp();
    const debArch = ARCH === "x64" ? "amd64" : "arm64";
    const deb = `bento-cli_${VERSION}_${debArch}.deb`;
    writeFileSync(join(release, deb), "signed bytes");
    signing.writeSums(release);
    signing.sign(release, key);
    writeFileSync(join(release, deb), "swapped bytes");
    const bin = t.path("fake-bin");
    const log = t.path("apt.log");
    makeExecutable(join(bin, "apt-get"), `#!/bin/sh\necho "apt-get $*" >> "${log}"\n`);
    const result = install({
      BENTO_ALLOWED_SIGNERS: allowed,
      BENTO_CLI_PACKAGE: "deb",
      PATH: `${bin}:${process.env.PATH ?? ""}`,
    });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("checksum mismatch");
    expect(existsSync(log)).toBe(false);
  });

  test("a missing signature is refused", () => {
    setUp();
    const result = install({ BENTO_ALLOWED_SIGNERS: allowed });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("SHA256SUMS.sig");
    expect(installed()).toBe(false);
  });

  test("tampered sums are refused", () => {
    setUp();
    signing.sign(release, key);
    const sums = join(release, "SHA256SUMS");
    writeFileSync(sums, `${readFileSync(sums, "utf8")}${"0".repeat(64)}  extra.bin\n`);
    const result = install({ BENTO_ALLOWED_SIGNERS: allowed });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("not signed by the Bento release key");
    expect(installed()).toBe(false);
  });

  test("the embedded release key rejects another key", () => {
    setUp();
    signing.sign(release, key);
    const result = install();
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("not signed by the Bento release key");
    expect(installed()).toBe(false);
  });

  test("without ssh-keygen only the checksum is checked", () => {
    setUp();
    const bin = t.path("bin");
    mkdirSync(bin);
    for (const tool of [
      "sh",
      "uname",
      "tar",
      "gzip",
      "awk",
      "sed",
      "grep",
      "mktemp",
      "curl",
      "sha256sum",
      "shasum",
      "tr",
      "mkdir",
      "chmod",
      "rm",
      "mv",
      "ln",
      "cat",
      "head",
      "printf",
    ]) {
      const found = Bun.which(tool);
      if (found && !existsSync(join(bin, tool))) symlinkSync(found, join(bin, tool));
    }
    const result = install({ PATH: bin });
    expect([result.status, result.stderr]).toEqual([0, result.stderr]);
    expect(result.stdout).toContain("signature was not checked");
    expect(installed()).toBe(true);
  });
});

describe.skipIf(!HAVE_SSH_KEYGEN || !Bun.which("bash"))("Arch PKGBUILD", () => {
  const t = new TempDir();

  test("fills the version and the real checksum, and refuses a bad signature", () => {
    const release = t.path("release");
    mkdirSync(release);
    const tarball = `Bento-linux-x64-${VERSION}.tar.xz`;
    writeFileSync(join(release, tarball), "tarball");
    signing.writeSums(release);
    const key = t.sshKey();
    signing.sign(release, key);
    const allowed = t.path("allowed_signers");
    writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    const pkgbuild = t.path("PKGBUILD");
    copyFileSync(join(REPO, "packaging/arch/PKGBUILD"), pkgbuild);
    const update = () =>
      spawnSync("bash", [join(REPO, "packaging/arch/update-pkgbuild.sh"), VERSION, release], {
        env: { ...process.env, BENTO_ALLOWED_SIGNERS: allowed, PKGBUILD: pkgbuild, TMPDIR: t.tmp },
        encoding: "utf8",
      });

    let result = update();
    expect([result.status, result.stderr]).toEqual([0, result.stderr]);
    const text = readFileSync(pkgbuild, "utf8");
    expect(text).toContain(`pkgver=${VERSION}\n`);
    expect(text).toContain(`sha256sums=('${signing.sha256(join(release, tarball))}')`);
    expect(text).not.toContain("SKIP");

    writeFileSync(join(release, "SHA256SUMS"), `${"0".repeat(64)}  ${tarball}\n`);
    result = update();
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("does not verify");
    expect(readFileSync(pkgbuild, "utf8")).toBe(text);
  });
});

/** A signed fake release served over http://127.0.0.1 (PowerShell's Invoke-WebRequest has no file:// support). */
function fakeRelease(t: TempDir, assets: Record<string, string>): { release: string; allowed: string; key: string } {
  const release = t.path("release");
  mkdirSync(release, { recursive: true });
  for (const [name, body] of Object.entries(assets)) writeFileSync(join(release, name), body);
  signing.writeSums(release);
  const key = t.sshKey();
  signing.sign(release, key);
  const allowed = t.path("allowed_signers");
  writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
  return { release, allowed, key };
}

const PWSH = Bun.which("pwsh");
/** A cold pwsh start on a CI runner (no module cache, since HOME is a temp dir) can take more than the 5 s default. */
const PWSH_TIMEOUT_MS = 30_000;

describe.skipIf(!PWSH || !HAVE_SSH_KEYGEN)("install-desktop.ps1 (PowerShell 7 off Windows)", () => {
  const t = new TempDir();
  const SETUP = `Bento-${VERSION}-Setup.exe`;

  /** Runs the installer the way people do (`irm | iex`); `epilogue` runs afterwards in the same session. */
  async function run(release: string, env: Record<string, string> = {}, epilogue = "") {
    const server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch(request) {
        const file = join(release, new URL(request.url).pathname.slice(1));
        return existsSync(file) ? new Response(Bun.file(file)) : new Response("", { status: 404 });
      },
    });
    try {
      const installer = join(REPO, "scripts/install/install-desktop.ps1");
      const failure = epilogue ? "" : "; exit 1";
      const script = `try { Get-Content -Raw '${installer}' | iex } catch { [Console]::Error.WriteLine($_.Exception.Message)${failure} }; ${epilogue}`;
      const child = Bun.spawn([PWSH as string, "-NoProfile", "-NonInteractive", "-Command", script], {
        env: {
          PATH: process.env.PATH ?? "",
          HOME: t.tmp,
          TMPDIR: t.tmp,
          POWERSHELL_TELEMETRY_OPTOUT: "1",
          POWERSHELL_UPDATECHECK: "Off",
          BENTO_DESKTOP_VERSION: VERSION,
          BENTO_DESKTOP_BASE_URL: `http://127.0.0.1:${server.port}`,
          ...env,
        },
        stdout: "pipe",
        stderr: "pipe",
      });
      const [stdout, stderr] = await Promise.all([
        new Response(child.stdout).text(),
        new Response(child.stderr).text(),
      ]);
      return { status: await child.exited, stdout, stderr };
    } finally {
      server.stop(true);
    }
  }

  test(
    "a good signature and checksum reach the install step",
    async () => {
      const { release, allowed } = fakeRelease(t, { [SETUP]: "setup" });
      const result = await run(release, { BENTO_ALLOWED_SIGNERS: allowed });
      expect(result.stdout).toContain("Release signature OK");
      expect(result.stdout).toContain("SHA-256 OK");
      // Off Windows it stops right before running Setup.exe.
      expect(result.stderr).toContain(`verified ${SETUP}, but it only runs on Windows`);
    },
    PWSH_TIMEOUT_MS,
  );

  test(
    "the embedded release key rejects another key",
    async () => {
      const { release } = fakeRelease(t, { [SETUP]: "setup" });
      const result = await run(release);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("not signed by the Bento release key");
      expect(result.stdout).not.toContain("Downloading");
    },
    PWSH_TIMEOUT_MS,
  );

  test(
    "a missing signature is refused",
    async () => {
      const { release, allowed } = fakeRelease(t, { [SETUP]: "setup" });
      rmSync(join(release, "SHA256SUMS.sig"));
      const result = await run(release, { BENTO_ALLOWED_SIGNERS: allowed });
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("SHA256SUMS.sig");
    },
    PWSH_TIMEOUT_MS,
  );

  test(
    "a tampered installer is refused",
    async () => {
      const { release, allowed } = fakeRelease(t, { [SETUP]: "setup" });
      writeFileSync(join(release, SETUP), "something else");
      const result = await run(release, { BENTO_ALLOWED_SIGNERS: allowed });
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(`SHA-256 mismatch for ${SETUP}`);
    },
    PWSH_TIMEOUT_MS,
  );

  test(
    "leaves nothing behind in the caller's session",
    async () => {
      const { release, allowed } = fakeRelease(t, { [SETUP]: "setup" });
      const epilogue = '"fail=$(Test-Path function:Fail) eap=$ErrorActionPreference"';
      const result = await run(release, { BENTO_ALLOWED_SIGNERS: allowed }, epilogue);
      expect(result.stdout).toContain("fail=False eap=Continue");
    },
    PWSH_TIMEOUT_MS,
  );
});

const CAN_FAKE_MACOS = HAVE_SSH_KEYGEN && !!Bun.which("sh") && !!Bun.which("curl") && !!Bun.which("unzip");

describe.skipIf(!CAN_FAKE_MACOS)("install-desktop.sh on macOS (uname, ditto and sysctl faked)", () => {
  const t = new TempDir();
  const ZIP = `Bento-darwin-arm64-${VERSION}.zip`;

  function setUp(): { release: string; allowed: string; bin: string } {
    const app = t.path("app");
    makeExecutable(join(app, "Bento.app/Contents/MacOS/bento"), "#!/bin/sh\necho bento\n");
    const release = t.path("release");
    mkdirSync(release, { recursive: true });
    writeZip(join(app, "Bento.app"), join(release, ZIP), "Bento.app");
    signing.writeSums(release);
    const key = t.sshKey();
    signing.sign(release, key);
    const allowed = t.path("allowed_signers");
    writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    const bin = t.path("bin");
    // An Intel shell (Rosetta) on Apple silicon: the installer must still pick the arm64 build.
    makeExecutable(join(bin, "uname"), '#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Darwin ;; esac\n');
    makeExecutable(join(bin, "sysctl"), "#!/bin/sh\necho 1\n");
    makeExecutable(join(bin, "sw_vers"), "#!/bin/sh\necho 15.1\n");
    makeExecutable(join(bin, "ditto"), '#!/bin/sh\nexec unzip -q "$3" -d "$4"\n');
    makeExecutable(join(bin, "xattr"), "#!/bin/sh\nexit 0\n");
    return { release, allowed, bin };
  }

  function install(bin: string, release: string, extra: Record<string, string> = {}, args: string[] = []) {
    mkdirSync(t.path("home"), { recursive: true });
    const env = {
      PATH: `${bin}:${process.env.PATH ?? ""}`,
      HOME: t.path("home"),
      TMPDIR: t.tmp,
      BENTO_DESKTOP_VERSION: VERSION,
      BENTO_DESKTOP_BASE_URL: `file://${release}`,
      ...extra,
    };
    return spawnSync("sh", [join(REPO, "scripts/install/install-desktop.sh"), ...args], { env, encoding: "utf8" });
  }

  const app = () => t.path("home/Applications/Bento.app/Contents/MacOS/bento");

  test("installs Bento.app in ~/Applications, and --uninstall removes it", () => {
    const { release, allowed, bin } = setUp();
    let result = install(bin, release, { BENTO_ALLOWED_SIGNERS: allowed });
    expect([result.status, result.stderr]).toEqual([0, ""]);
    expect(result.stdout).toContain("(darwin-arm64)");
    expect(existsSync(app())).toBe(true);
    result = install(bin, release, { BENTO_ALLOWED_SIGNERS: allowed });
    expect([result.status, result.stderr]).toEqual([0, ""]);
    result = install(bin, release, {}, ["--uninstall"]);
    expect(result.status).toBe(0);
    expect(existsSync(t.path("home/Applications/Bento.app"))).toBe(false);
  });

  test("the embedded release key rejects another key", () => {
    const { release, bin } = setUp();
    const result = install(bin, release);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("not signed by the Bento release key");
    expect(existsSync(app())).toBe(false);
  });

  test("a tampered archive is refused", () => {
    const { release, allowed, bin } = setUp();
    writeFileSync(join(release, ZIP), "not the signed zip");
    const result = install(bin, release, { BENTO_ALLOWED_SIGNERS: allowed });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("SHA-256 mismatch");
    expect(existsSync(app())).toBe(false);
  });
});
