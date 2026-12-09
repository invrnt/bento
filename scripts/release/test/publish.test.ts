import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import * as build from "../src/build.ts";
import * as changelog from "../src/changelog.ts";
import { parseArgs } from "../src/cli.ts";
import { ReleaseError } from "../src/errors.ts";
import * as publish from "../src/publish.ts";
import * as signing from "../src/signing.ts";
import { git, HAVE_SSH_KEYGEN, installFakeGh, REPO_VERSION, TempDir, throwsType, writeFile } from "./helpers.ts";

const V = REPO_VERSION;
const TAG = `v${V}`;

const ALLOWED = new Set([
  "desktop-linux-x64",
  "desktop-windows-x64",
  "desktop-macos-x64",
  "desktop-macos-arm64",
  "cli-linux-x64",
  "cli-linux-arm64",
  "cli-macos-x64",
  "cli-macos-arm64",
  "cli-windows-x64",
  "addons-linux-x64",
  "addons-linux-arm64",
  "addons-macos-x64",
  "addons-macos-arm64",
  "addons-windows-x64",
]);

describe.skipIf(!HAVE_SSH_KEYGEN)("publish", () => {
  const t = new TempDir();
  let root = "";
  let key = "";
  let remote = "";
  let out = "";
  let calls: () => string[][] = () => [];

  function setUp(): void {
    root = t.gitFixture();
    const notes = join(root, "CHANGELOG.md");
    writeFileSync(notes, changelog.cut(readFileSync(notes, "utf8"), V, "2026-12-01"));
    key = t.sshKey();
    writeFile(join(root, build.ALLOWED_SIGNERS), `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "release key");
    git(root, "config", "gpg.format", "ssh");
    git(root, "config", "user.signingkey", key);
    remote = t.path("remote.git");
    git(t.tmp, "init", "-q", "--bare", remote);
    git(root, "remote", "add", "origin", remote);
    calls = installFakeGh(t).calls;
    out = t.path("out");
  }

  function releaseBuild(mode = "release"): void {
    const directory = join(out, TAG);
    mkdirSync(directory, { recursive: true });
    for (const name of [
      `bento-${V}-cargo.cdx.json`,
      `bento-${V}-npm-web.cdx.json`,
      `bento-${V}-npm-desktop.cdx.json`,
      "install.sh",
      "install.ps1",
    ]) {
      writeFileSync(join(directory, name), `content of ${name}`);
    }
    const report = build.newReport({
      version: V,
      mode,
      commit: git(root, "rev-parse", "HEAD"),
      dirty: false,
      host: "linux-x64",
      created: "2026-11-24T00:00:00+00:00",
    });
    report.components["sbom@linux-x64"] = { status: "built" };
    build.finalize(root, out, V, report, key, mode === "release");
  }

  test("signed tag then publish", () => {
    setUp();
    expect(publish.createTags(root, V, ["product"])).toEqual([TAG]);
    expect(git(root, "cat-file", "tag", TAG)).toContain("-----BEGIN SSH SIGNATURE-----");
    releaseBuild();
    publish.publish(root, out, V, ["product"], { allowMissing: ALLOWED, assumeYes: true });
    expect(git(remote, "rev-parse", `${TAG}^{commit}`)).toBe(git(root, "rev-parse", "HEAD"));
    expect(calls().map((call) => call.slice(0, 3))).toEqual([
      ["release", "view", TAG],
      ["release", "create", TAG],
      ["release", "view", TAG],
      ["release", "edit", TAG],
    ]);
    const create = calls()[1] as string[];
    for (const flag of ["--verify-tag", "--draft", "--notes-file"]) expect(create).toContain(flag);
    expect(create).toContain(join(out, TAG, "SHA256SUMS.sig"));
    expect(calls()[3]?.slice(-2)).toEqual(["--draft=false", "--latest"]);
  });

  test("refuses dry runs, missing targets and unsigned tags", () => {
    setUp();
    releaseBuild("dry-run");
    let problems = publish.publishProblems(root, out, V, ["product"], new Set()).join("\n");
    expect(problems).toContain("dry-run build");
    expect(problems).toContain("desktop-windows-x64 is missing");
    expect(problems).toContain(`tag ${TAG} does not exist`);
    git(root, "tag", "-a", TAG, "-m", "unsigned");
    problems = publish.publishProblems(root, out, V, ["product"], new Set()).join("\n");
    expect(problems).toContain("is not signed");
    expect(calls()).toEqual([]);
  });

  test("a tampered asset blocks publishing", () => {
    setUp();
    publish.createTags(root, V, ["product"]);
    releaseBuild();
    writeFileSync(join(out, TAG, "install.sh"), "tampered");
    const message = throwsType(
      () => publish.publish(root, out, V, ["product"], { allowMissing: ALLOWED, assumeYes: true }),
      ReleaseError,
    );
    expect(message).toContain("install.sh does not match");
    expect(calls()).toEqual([]);
  });

  test("a draft with a missing upload is not published", () => {
    setUp();
    publish.createTags(root, V, ["product"]);
    releaseBuild();
    process.env.FAKE_GH_DROP_ONE = "1";
    throwsType(
      () => publish.publish(root, out, V, ["product"], { allowMissing: ALLOWED, assumeYes: true }),
      ReleaseError,
    );
    expect(calls().map((call) => call[1])).not.toContain("edit");
  });

  test("import checks the transfer and the commit", () => {
    setUp();
    releaseBuild();
    const other = t.path("from-mac");
    const cliName = `bento-cli-${V}-macos-arm64.tar.gz`;
    writeFile(join(other, TAG, cliName), "mac cli");
    signing.writeSums(join(other, TAG));
    const mac = build.newReport({
      version: V,
      mode: "release",
      commit: git(root, "rev-parse", "HEAD"),
      dirty: false,
      host: "macos-arm64",
      created: "2026-11-24T00:00:00+00:00",
    });
    mac.components["cli@macos-arm64"] = { status: "built" };
    writeFileSync(join(other, "report.json"), JSON.stringify({ ...mac, channels: {} }));
    const channels = publish.importArtifacts(root, out, V, [other], key);
    expect(channels[TAG]?.assets).toContain(cliName);
    expect(channels[TAG]?.missing).not.toHaveProperty("cli-macos-arm64");
    expect(signing.checkSums(join(out, TAG))).toEqual([]);
    expect(channels[TAG]?.signed).toBe(true);

    writeFileSync(join(other, TAG, cliName), "corrupted in transit");
    throwsType(() => publish.importArtifacts(root, out, V, [other], key), ReleaseError);
    mac.commit = "f".repeat(40);
    signing.writeSums(join(other, TAG));
    writeFileSync(join(other, "report.json"), JSON.stringify({ ...mac, channels: {} }));
    throwsType(() => publish.importArtifacts(root, out, V, [other], key), ReleaseError);
  });
});

describe("aliases", () => {
  const t = new TempDir();
  test("publish parses, asset names and default signing key", () => {
    void t;
    expect(parseArgs(["publish", "--channel", "android"]).command).toBe("publish");
    expect(publish.githubAssetName("Bento-0.1.0 Setup.exe")).toBe("Bento-0.1.0.Setup.exe");
    delete process.env.BENTO_RELEASE_SIGNING_KEY;
    expect(publish.defaultSigningKey(null)).toBeNull();
    expect(basename(publish.defaultSigningKey("~/k") as string)).toBe("k");
  });
});
