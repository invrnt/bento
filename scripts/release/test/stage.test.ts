import { describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import * as build from "../src/build.ts";
import * as changelog from "../src/changelog.ts";
import { parseArgs } from "../src/cli.ts";
import { ReleaseError } from "../src/errors.ts";
import * as signing from "../src/signing.ts";
import * as stage from "../src/stage.ts";
import { git, REPO_VERSION, TempDir, throwsType } from "./helpers.ts";

const V = REPO_VERSION;

/** The 11 CI product artifact folders: [host, components, file names]. */
function runnerFiles(version: string): Record<string, [string, string[], string[]]> {
  return {
    "release-desktop-cli-linux-x64": [
      "linux-x64",
      ["desktop@linux-x64", "cli@linux-x64"],
      [
        `bento-desktop_${version}_amd64.deb`,
        `Bento-linux-x64-${version}.zip`,
        `Bento-linux-x64-${version}.tar.xz`,
        `Bento-${version}-x86_64.AppImage`,
        "install-desktop.sh",
        "bento-update-linux-x64.json",
        "SHA256SUMS-linux-x64",
        `bento-cli-${version}-linux-x64.tar.gz`,
        `bento-cli_${version}_amd64.deb`,
        "install.sh",
        "install.ps1",
      ],
    ],
    "release-desktop-cli-linux-arm64": [
      "linux-arm64",
      ["cli@linux-arm64"],
      [`bento-cli-${version}-linux-arm64.tar.gz`, `bento-cli_${version}_arm64.deb`, "install.sh", "install.ps1"],
    ],
    "release-desktop-cli-windows-x64": [
      "windows-x64",
      ["desktop@windows-x64", "cli@windows-x64"],
      [
        `Bento-${version}-Setup.exe`,
        `bento-${version}-full.nupkg`,
        "RELEASES",
        "bento-update-win32-x64.json",
        "SHA256SUMS-windows-x64",
        `bento-cli-${version}-windows-x64.zip`,
        "install.sh",
        "install.ps1",
      ],
    ],
    "release-desktop-cli-macos-x64": [
      "macos-x64",
      ["desktop@macos-x64", "cli@macos-x64"],
      [
        `Bento-${version}-x64.dmg`,
        `Bento-darwin-x64-${version}.zip`,
        "bento-update-darwin-x64.json",
        "SHA256SUMS-macos-x64",
        `bento-cli-${version}-macos-x64.tar.gz`,
        "install.sh",
        "install.ps1",
      ],
    ],
    "release-desktop-cli-macos-arm64": [
      "macos-arm64",
      ["desktop@macos-arm64", "cli@macos-arm64"],
      [
        `Bento-${version}-arm64.dmg`,
        `Bento-darwin-arm64-${version}.zip`,
        "bento-update-darwin-arm64.json",
        "SHA256SUMS-macos-arm64",
        `bento-cli-${version}-macos-arm64.tar.gz`,
        "install.sh",
        "install.ps1",
      ],
    ],
    "release-addons-linux-x64": [
      "linux-x64",
      ["addons@linux-x64"],
      [
        "bento-ocr-linux-x64.tar.gz",
        "bento-faces-linux-x64.tar.gz",
        "bento-pets-linux-x64.tar.gz",
        "bento-llama-server-linux-x64.tar.gz",
      ],
    ],
    "release-addons-linux-arm64": [
      "linux-arm64",
      ["addons@linux-arm64"],
      [
        "bento-ocr-linux-arm64.tar.gz",
        "bento-faces-linux-arm64.tar.gz",
        "bento-pets-linux-arm64.tar.gz",
        "bento-llama-server-linux-arm64.tar.gz",
      ],
    ],
    "release-addons-windows-x64": [
      "windows-x64",
      ["addons@windows-x64"],
      [
        "bento-ocr-win32-x64.zip",
        "bento-faces-win32-x64.zip",
        "bento-pets-win32-x64.zip",
        "bento-llama-server-win32-x64.zip",
      ],
    ],
    "release-addons-macos-x64": [
      "macos-x64",
      ["addons@macos-x64"],
      [
        "bento-ocr-darwin-x64.tar.gz",
        "bento-faces-darwin-x64.tar.gz",
        "bento-pets-darwin-x64.tar.gz",
        "bento-llama-server-darwin-x64.tar.gz",
      ],
    ],
    "release-addons-macos-arm64": [
      "macos-arm64",
      ["addons@macos-arm64"],
      [
        "bento-ocr-darwin-arm64.tar.gz",
        "bento-faces-darwin-arm64.tar.gz",
        "bento-pets-darwin-arm64.tar.gz",
        "bento-llama-server-darwin-arm64.tar.gz",
      ],
    ],
    "release-sbom": [
      "linux-x64",
      ["sbom@linux-x64"],
      [`bento-${version}-cargo.cdx.json`, `bento-${version}-npm-web.cdx.json`, `bento-${version}-npm-desktop.cdx.json`],
    ],
  };
}

describe("stage-ci", () => {
  const t = new TempDir();
  let root = "";
  let commit = "";
  let incoming = "";
  let staged = "";

  function setUp(): string[] {
    root = t.gitFixture();
    const notes = join(root, "CHANGELOG.md");
    writeFileSync(notes, changelog.cut(readFileSync(notes, "utf8"), V, "2026-12-07"));
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "cut changelog");
    commit = git(root, "rev-parse", "HEAD");
    incoming = t.path("incoming");
    staged = t.path("staged");
    return Object.entries(runnerFiles(V)).map(([folder, [hostName, components, files]]) => {
      const directory = join(incoming, folder);
      const channel = join(directory, `v${V}`);
      mkdirSync(channel, { recursive: true });
      for (const name of files) writeFileSync(join(channel, name), `content of ${name}\n`);
      signing.writeSums(channel);
      const report = build.newReport({
        version: V,
        mode: "release",
        commit,
        dirty: false,
        host: hostName,
        created: "2026-12-07T00:00:00+00:00",
      });
      for (const component of components) report.components[component] = { status: "built" };
      writeFileSync(join(directory, "report.json"), JSON.stringify({ ...report, channels: {} }, null, 2));
      return directory;
    });
  }

  test("merges all runners and produces metadata", () => {
    const sources = setUp();
    const manifest = stage.stageCi(root, staged, V, sources);
    const product = join(staged, `v${V}`);
    const meta = join(staged, "metadata");
    expect(existsSync(join(product, "SHA256SUMS"))).toBe(false);
    expect(existsSync(join(product, "SHA256SUMS.sig"))).toBe(false);
    const stagedSums = signing.parseSums(readFileSync(join(meta, "SHA256SUMS-staged"), "utf8"));
    const present = new Map(readdirSync(product).map((name) => [name, signing.sha256(join(product, name))]));
    expect(Object.fromEntries(stagedSums)).toEqual(Object.fromEntries(present));
    expect(manifest.assets.length).toBe(present.size);
    for (const name of [
      "SHA256SUMS-linux-x64",
      "SHA256SUMS-windows-x64",
      "SHA256SUMS-macos-x64",
      "SHA256SUMS-macos-arm64",
      "bento-update-linux-x64.json",
      "bento-update-win32-x64.json",
      "bento-update-darwin-x64.json",
      "bento-update-darwin-arm64.json",
    ]) {
      expect(signing.sha256(join(meta, name))).toBe(present.get(name) as string);
    }
    const reports = readdirSync(join(meta, "reports")).sort();
    expect(reports.length).toBe(11);
    expect(reports).toContain("release-sbom.json");
    expect(readFileSync(join(meta, "notes", `v${V}.md`), "utf8")).toContain("### Added");
    expect(readFileSync(join(meta, "notes", `android-v${V}.md`), "utf8")).toContain("Bento para Android");
    const saved = JSON.parse(readFileSync(join(meta, "manifest.json"), "utf8"));
    expect(saved.commit).toBe(commit);
    expect(saved.tag).toBe(`v${V}`);
  });

  test("refuses dry runs, a wrong commit and a failed component", () => {
    const sources = setUp();
    const reportPath = join(incoming, "release-sbom", "report.json");
    const data = JSON.parse(readFileSync(reportPath, "utf8"));
    data.mode = "dry-run";
    writeFileSync(reportPath, JSON.stringify(data));
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain("non-release");
    data.mode = "release";
    data.commit = "a".repeat(40);
    writeFileSync(reportPath, JSON.stringify(data));
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain("HEAD is");
    data.commit = commit;
    data.components["sbom@linux-x64"].status = "failed";
    writeFileSync(reportPath, JSON.stringify(data));
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain("failed components");
  });

  test("refuses a corrupted asset and a conflicting shared file", () => {
    const sources = setUp();
    const tampered = join(incoming, "release-sbom", `v${V}`, `bento-${V}-cargo.cdx.json`);
    const original = readFileSync(tampered);
    writeFileSync(tampered, "corrupted");
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain(
      "checksum verification failed",
    );
    writeFileSync(tampered, original);
    const mac = join(incoming, "release-desktop-cli-macos-arm64", `v${V}`);
    writeFileSync(join(mac, "install.sh"), "different installer\n");
    signing.writeSums(mac);
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain(
      "install.sh differs across runners",
    );
  });

  test("refuses a missing product target and an unknown file", () => {
    const sources = setUp();
    const withoutSbom = sources.filter((source) => !source.endsWith("release-sbom"));
    const message = throwsType(() => stage.stageCi(root, staged, V, withoutSbom), ReleaseError);
    expect(message).toContain("missing product targets");
    expect(message).toContain("sbom");
    const sbom = join(incoming, "release-sbom", `v${V}`);
    writeFileSync(join(sbom, "unexpected.bin"), "stray");
    signing.writeSums(sbom);
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain(
      "unexpected.bin is not part of",
    );
  });

  test("refuses Python-era assets", () => {
    const sources = setUp();
    const sbom = join(incoming, "release-sbom", `v${V}`);
    writeFileSync(join(sbom, `bento_api-${V}-py3-none-any.whl`), "wheel");
    signing.writeSums(sbom);
    expect(throwsType(() => stage.stageCi(root, staged, V, sources), ReleaseError)).toContain("is not part of");
  });

  test("the CLI parses stage-ci", () => {
    const args = parseArgs(["stage-ci", "--out", "/tmp/staged", "incoming/a", "incoming/b"]);
    expect(args.command).toBe("stage-ci");
    expect(args.sources).toEqual(["incoming/a", "incoming/b"]);
  });
});
