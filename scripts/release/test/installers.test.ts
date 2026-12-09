/** The installers carry the release key and refuse a SHA256SUMS whose signature does not verify. */

import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { arch, platform } from "node:os";
import { join } from "node:path";
import { writeTarGz } from "../src/archive.ts";
import * as signing from "../src/signing.ts";
import { HAVE_SSH_KEYGEN, makeExecutable, REPO, TempDir } from "./helpers.ts";

const INSTALLERS = ["scripts/install/install.sh", "scripts/install/install-desktop.sh", "scripts/install/install.ps1"];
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
