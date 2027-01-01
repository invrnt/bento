/** Thin-signer remote release tests against a fake `gh` and a local bare remote: zero network calls. */

import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import * as build from "../src/build.ts";
import * as changelog from "../src/changelog.ts";
import { parseArgs } from "../src/cli.ts";
import { ReleaseError } from "../src/errors.ts";
import * as inventory from "../src/inventory.ts";
import * as publish from "../src/publish.ts";
import * as remote from "../src/remote.ts";
import * as signing from "../src/signing.ts";
import {
  git,
  HAVE_SSH_KEYGEN,
  installFakeGh,
  makeExecutable,
  REPO_VERSION,
  TempDir,
  throwsType,
  writeFile,
} from "./helpers.ts";

const V = REPO_VERSION;

const FAKE_GH = `
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const statePath = process.env.FAKE_GH_STATE;
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
const args = process.argv.slice(2);
(state.calls ??= []).push(args);
const isFile = (p) => { try { return fs.statSync(p).isFile(); } catch { return false; } };
const sha = (p) => crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");
const asset = (f) => {
  const name = path.basename(f).replaceAll(" ", ".");
  const digest = process.env.FAKE_GH_CORRUPT_UPLOAD === name ? "0".repeat(64) : sha(f);
  return { name, size: fs.statSync(f).size, digest: "sha256:" + digest };
};
const fail = (message) => { console.error(message); code = 1; };
const at = (flag) => args[args.indexOf(flag) + 1];
const findRelease = (tag) => (state.releases ?? []).find((r) => r.tag_name === tag);
let code = 0;
const [a, b] = args;
if (a === "api") {
  const endpoint = b;
  if (endpoint.startsWith("repos/invrnt/bento/actions/workflows/") && endpoint.includes("/runs")) {
    const wf = endpoint.split("/actions/workflows/")[1].split("/runs")[0];
    console.log(JSON.stringify({ workflow_runs: (state.workflow_runs ?? {})[wf] ?? [] }));
  } else if (endpoint.startsWith("repos/invrnt/bento/actions/runs/")) {
    const id = endpoint.split("/").pop();
    const run = (state.runs_by_id ?? {})[id];
    if (run === undefined) fail("run " + id + " not found");
    else console.log(JSON.stringify(run));
  } else if (endpoint.startsWith("repos/invrnt/bento/releases")) {
    console.log(JSON.stringify(state.releases ?? []));
  } else fail("unhandled api endpoint: " + endpoint);
} else if (a === "run" && b === "download") {
  const src = (state.artifacts ?? {})[at("-n")];
  if (!src || !fs.existsSync(src)) fail("artifact " + at("-n") + " not found");
  else fs.cpSync(src, at("-D"), { recursive: true });
} else if (a === "release" && b === "upload") {
  const rel = findRelease(args[2]);
  if (!rel) fail("release " + args[2] + " not found");
  else {
    const assets = new Map((rel.assets ?? []).map((x) => [x.name, x]));
    for (const f of args.slice(3).filter(isFile)) { const x = asset(f); assets.set(x.name, x); }
    rel.assets = [...assets.values()];
  }
} else if (a === "release" && b === "create") {
  const notes = args.includes("--notes-file") ? at("--notes-file") : null;
  const assets = args.slice(3).filter((f) => isFile(f) && f !== notes).map(asset);
  (state.releases ??= []).push({ tag_name: args[2], draft: args.includes("--draft"), latest: false, assets });
} else if (a === "release" && b === "edit") {
  const rel = findRelease(args[2]);
  if (!rel) fail("release " + args[2] + " not found");
  else {
    if (args.includes("--draft=false")) rel.draft = false;
    if (args.includes("--latest")) rel.latest = true;
    if (args.includes("--latest=false")) rel.latest = false;
  }
} else fail("unhandled gh command: " + JSON.stringify(args));
fs.writeFileSync(statePath, JSON.stringify(state));
process.exit(code);
`;

const FAKE_SIGN_MANIFEST = `import fs from "node:fs";
if (!process.env.BENTO_UPDATE_SIGNING_KEY) {
  console.error("BENTO_UPDATE_SIGNING_KEY is not set");
  process.exit(1);
}
for (const file of process.argv.slice(2)) {
  const data = fs.readFileSync(file);
  fs.writeFileSync(\`\${file}.sig\`, \`fake-ed25519-sig:\${data.length}\\n\`);
}
`;

const FAKE_ANDROID_RELEASE_SH = `#!/usr/bin/env bash
set -euo pipefail
SIGN_ONLY=0
VERSION=""
OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --sign-only) SIGN_ONLY=1; shift ;;
    --version) VERSION="\${2:-}"; shift 2 ;;
    --out) OUT="\${2:-}"; shift 2 ;;
    *) echo "unexpected arg: $1" >&2; exit 2 ;;
  esac
done
[ "$SIGN_ONLY" = 1 ] || { echo "expected --sign-only" >&2; exit 2; }
[ -n "\${BENTO_ANDROID_KEYSTORE:-}" ] || { echo "missing BENTO_ANDROID_KEYSTORE" >&2; exit 2; }
[ -n "\${BENTO_UPDATE_SIGNING_KEY:-}" ] || { echo "missing BENTO_UPDATE_SIGNING_KEY" >&2; exit 2; }
[ -f "$OUT/bento-android-$VERSION-arm64-v8a.apk" ] || { echo "missing arm64 apk" >&2; exit 2; }
[ -f "$OUT/bento-android-$VERSION-universal.apk" ] || { echo "missing universal apk" >&2; exit 2; }
[ -f "$OUT/mapping/bento-android-$VERSION-arm64-v8a-mapping.txt" ] || { echo "missing arm64 mapping" >&2; exit 2; }
[ -f "$OUT/mapping/bento-android-$VERSION-universal-mapping.txt" ] || { echo "missing universal mapping" >&2; exit 2; }

printf 'signed-arm64-%s\\n' "$VERSION" > "$OUT/bento-android-$VERSION-arm64-v8a.apk"
printf 'signed-universal-%s\\n' "$VERSION" > "$OUT/bento-android-$VERSION-universal.apk"
printf '{"version":"%s","arch":"arm64"}\\n' "$VERSION" > "$OUT/bento-update-android-arm64.json"
printf 'sig-arm64\\n' > "$OUT/bento-update-android-arm64.json.sig"
printf '{"version":"%s","arch":"universal"}\\n' "$VERSION" > "$OUT/bento-update-android-universal.json"
printf 'sig-universal\\n' > "$OUT/bento-update-android-universal.json.sig"
{
  printf '%s  %s\\n' "$(sha256sum "$OUT/bento-android-$VERSION-arm64-v8a.apk" | cut -d' ' -f1)" "bento-android-$VERSION-arm64-v8a.apk"
  printf '%s  %s\\n' "$(sha256sum "$OUT/bento-android-$VERSION-universal.apk" | cut -d' ' -f1)" "bento-android-$VERSION-universal.apk"
} > "$OUT/SHA256SUMS-android-$VERSION.txt"
`;

const sha256Of = (data: string | Uint8Array): string => createHash("sha256").update(data).digest("hex");

// biome-ignore lint/suspicious/noExplicitAny: the fake gh's JSON state
type State = Record<string, any>;

class Fixture {
  root = "";
  key = "";
  commit = "";
  remoteRepo = "";
  out = "";
  statePath = "";

  constructor(readonly t: TempDir) {}

  setUp(): void {
    const t = this.t;
    this.root = t.gitFixture();
    const notes = join(this.root, "CHANGELOG.md");
    writeFileSync(notes, changelog.cut(readFileSync(notes, "utf8"), V, "2026-12-01"));
    this.key = t.sshKey();
    writeFile(join(this.root, build.ALLOWED_SIGNERS), `${signing.allowedSignersLine(signing.publicKeyOf(this.key))}\n`);
    writeFile(join(this.root, "apps/desktop/scripts/sign-update-manifest.mjs"), FAKE_SIGN_MANIFEST);
    makeExecutable(join(this.root, "apps/android/scripts/release.sh"), FAKE_ANDROID_RELEASE_SH);
    git(this.root, "add", "-A");
    git(this.root, "commit", "-q", "-m", "fixture setup");
    git(this.root, "config", "gpg.format", "ssh");
    git(this.root, "config", "user.signingkey", this.key);
    this.commit = git(this.root, "rev-parse", "HEAD");
    this.remoteRepo = t.path("remote.git");
    git(t.tmp, "init", "-q", "--bare", this.remoteRepo);
    git(this.root, "remote", "add", "origin", this.remoteRepo);
    this.statePath = installFakeGh(t, FAKE_GH).state;
    this.resetState();
    const updateKey = t.path("keys", "update.pem");
    writeFile(updateKey, "-----BEGIN PRIVATE KEY-----\nfake\n-----END PRIVATE KEY-----\n");
    const keystore = t.path("keys", "release.jks");
    writeFile(keystore, "fake-keystore");
    delete process.env.FAKE_GH_CORRUPT_UPLOAD;
    delete process.env.BENTO_UPDATE_SIGNING_KEY;
    Object.assign(process.env, {
      BENTO_UPDATE_SIGNING_KEY_FILE: updateKey,
      BENTO_RELEASE_SIGNING_KEY: this.key,
      BENTO_LOCAL_CI_LOG: t.path("missing-local-ci.md"),
      BENTO_ANDROID_KEYSTORE: keystore,
      BENTO_ANDROID_KEYSTORE_PASSWORD: "test-store-pass",
      BENTO_ANDROID_KEY_ALIAS: "bento",
      BENTO_ANDROID_KEY_PASSWORD: "test-key-pass",
    });
    this.out = t.path("out");
  }

  resetState(): void {
    this.writeState({ calls: [], workflow_runs: {}, runs_by_id: {}, releases: [], artifacts: {} });
  }
  readState(): State {
    return JSON.parse(readFileSync(this.statePath, "utf8"));
  }
  writeState(state: State): void {
    writeFileSync(this.statePath, JSON.stringify(state));
  }
  calls(): string[][] {
    return this.readState().calls ?? [];
  }
  mutated(verbs: string[]): boolean {
    return this.calls().some((call) => call[0] === "release" && verbs.includes(call[1] as string));
  }

  setPassingCi(sha = this.commit): void {
    const state = this.readState();
    for (const wf of remote.CI_WORKFLOWS) {
      state.workflow_runs[wf] = [{ id: 100, head_sha: sha, status: "completed", conclusion: "success" }];
    }
    this.writeState(state);
  }

  setReleaseRun(runId = 777, sha = this.commit, status = "completed", conclusion = "success"): void {
    const run = { id: runId, path: `.github/workflows/${remote.RELEASE_WORKFLOW}`, head_sha: sha, status, conclusion };
    const state = this.readState();
    state.workflow_runs[remote.RELEASE_WORKFLOW] = [run];
    state.runs_by_id[String(runId)] = run;
    this.writeState(state);
  }
}

describe.skipIf(!HAVE_SSH_KEYGEN)("Actions CI evidence", () => {
  const f = new Fixture(new TempDir());

  test("passes on the exact sha and a same-tree sha", () => {
    f.setUp();
    f.setPassingCi();
    expect(remote.actionsCiEvidenceProblems(f.root, f.commit)).toEqual([]);
    expect(remote.ciEvidenceProblems(f.root, f.commit)).toEqual([]);
    git(f.root, "commit", "-q", "--allow-empty", "-m", "same tree");
    const head = git(f.root, "rev-parse", "HEAD");
    expect(head).not.toBe(f.commit);
    expect(remote.actionsCiEvidenceProblems(f.root, head)).toEqual([]);
    writeFileSync(join(f.root, "extra.txt"), "changed\n");
    git(f.root, "add", "extra.txt");
    git(f.root, "commit", "-q", "-m", "new tree");
    expect(remote.actionsCiEvidenceProblems(f.root, git(f.root, "rev-parse", "HEAD")).length).toBe(3);
  });

  test("accepts a release pull request's runs through the tree the API reports", () => {
    f.setUp();
    const tree = git(f.root, "rev-parse", `${f.commit}^{tree}`);
    // The pull request's head commit is not in this clone (squash merge): only head_commit.tree_id ties it.
    const prHead = "ab".repeat(20);
    const state = f.readState();
    for (const wf of remote.CI_WORKFLOWS) {
      state.workflow_runs[wf] = [
        {
          id: 200,
          event: "pull_request",
          head_sha: prHead,
          head_commit: { id: prHead, tree_id: tree },
          head_repository: { full_name: "invrnt/bento" },
          status: "completed",
          conclusion: "success",
        },
      ];
    }
    f.writeState(state);
    expect(remote.actionsCiEvidenceProblems(f.root, f.commit)).toEqual([]);
    // Another tree does not count.
    for (const wf of remote.CI_WORKFLOWS) state.workflow_runs[wf][0].head_commit.tree_id = "cd".repeat(20);
    f.writeState(state);
    expect(remote.actionsCiEvidenceProblems(f.root, f.commit).length).toBe(3);
  });

  test("ignores runs from a fork, even of the same commit", () => {
    f.setUp();
    f.setPassingCi();
    const state = f.readState();
    for (const wf of remote.CI_WORKFLOWS) state.workflow_runs[wf][0].head_repository = { full_name: "someone/bento" };
    f.writeState(state);
    expect(remote.actionsCiEvidenceProblems(f.root, f.commit).length).toBe(3);
  });

  test("fails when android journeys failed or are missing", () => {
    f.setUp();
    f.setPassingCi();
    const state = f.readState();
    state.workflow_runs["android-journeys.yml"] = [
      { id: 102, head_sha: f.commit, status: "completed", conclusion: "failure" },
    ];
    f.writeState(state);
    let problems = remote.actionsCiEvidenceProblems(f.root, f.commit);
    expect(problems.length).toBe(1);
    expect(problems[0]).toContain("android-journeys.yml");
    expect(problems[0]).toContain("completed/failure");
    state.workflow_runs["android-journeys.yml"] = [];
    f.writeState(state);
    problems = remote.actionsCiEvidenceProblems(f.root, f.commit);
    expect(problems.length).toBe(1);
    expect(problems[0]).toContain("android-journeys.yml");
  });

  test("the combined check falls back to the local CI log", () => {
    f.setUp();
    const tree = git(f.root, "rev-parse", "HEAD^{tree}");
    const evidence = f.t.path("local-ci.md");
    writeFileSync(
      evidence,
      `# Local CI\n\n### Local CI PASS — \`${f.commit.slice(0, 10)}\` (HEAD)\n\n- Commit \`${f.commit}\` · tree \`${tree}\` · ok\n`,
    );
    expect(remote.ciEvidenceProblems(f.root, f.commit, { evidence })).toEqual([]);
    expect(f.calls()).toEqual([]);
  });
});

describe.skipIf(!HAVE_SSH_KEYGEN)("resolveReleaseRun", () => {
  const f = new Fixture(new TempDir());

  test("discovers the latest successful run for HEAD", () => {
    f.setUp();
    const state = f.readState();
    state.workflow_runs[remote.RELEASE_WORKFLOW] = [
      { id: 900, head_sha: "a".repeat(40), status: "completed", conclusion: "success" },
      { id: 899, head_sha: f.commit, status: "completed", conclusion: "failure" },
      { id: 898, head_sha: f.commit, status: "completed", conclusion: "success" },
    ];
    f.writeState(state);
    expect(remote.resolveReleaseRun(f.commit, V).id).toBe(898);
  });

  test("an explicit run id enforces status and commit", () => {
    f.setUp();
    f.setReleaseRun(555);
    expect(remote.resolveReleaseRun(f.commit, V, 555).id).toBe(555);
    f.setReleaseRun(556, "b".repeat(40));
    throwsType(() => remote.resolveReleaseRun(f.commit, V, 556), ReleaseError);
    f.setReleaseRun(557, f.commit, "in_progress", "");
    throwsType(() => remote.resolveReleaseRun(f.commit, V, 557), ReleaseError);
    throwsType(() => remote.resolveReleaseRun(f.commit, V, "not-a-number"), ReleaseError);
  });
});

const PRODUCT_ALLOWED_MISSING = new Set([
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

interface ProductOptions {
  draft?: boolean;
  extraDraftAssets?: object[];
  mutateDraftDigest?: string;
  dropDigestFor?: string;
  tamperMetadataManifest?: boolean;
  reportCommit?: string;
  reportMode?: string;
  reportFailed?: boolean;
  omitRelease?: boolean;
}

describe.skipIf(!HAVE_SSH_KEYGEN)("publish-remote product", () => {
  const f = new Fixture(new TempDir());

  function stageProduct(options: ProductOptions = {}): Map<string, string> {
    f.setPassingCi();
    f.setReleaseRun(777);
    const files: Record<string, string> = {
      [`bento-${V}-cargo.cdx.json`]: '{"bomFormat":"CycloneDX","n":1}\n',
      [`bento-${V}-npm-web.cdx.json`]: '{"bomFormat":"CycloneDX","n":2}\n',
      [`bento-${V}-npm-desktop.cdx.json`]: '{"bomFormat":"CycloneDX","n":3}\n',
      "install.sh": "#!/bin/sh\necho hi\n",
      "install.ps1": "Write-Host hi\n",
      [`bento_${V}_amd64.deb`]: "deb-bytes",
      [`Bento-linux-x64-${V}.zip`]: "zip-bytes",
      [`Bento-linux-x64-${V}.tar.xz`]: "tarxz-bytes",
      [`Bento-${V}-x86_64.AppImage`]: "appimage-bytes",
      "install-desktop.sh": "#!/bin/sh\necho desktop\n",
      "bento-update-linux-x64.json": `{"version":"${V}","platform":"linux","arch":"x64"}\n`,
      "SHA256SUMS-linux-x64": "linux sums\n",
    };
    const hashes = new Map(Object.entries(files).map(([name, data]) => [name, sha256Of(data)]));
    const meta = f.t.path("cloud-artifacts", remote.METADATA_ARTIFACT);
    rmSync(meta, { recursive: true, force: true });
    mkdirSync(join(meta, "reports"), { recursive: true });
    mkdirSync(join(meta, "notes"), { recursive: true });
    writeFileSync(
      join(meta, "SHA256SUMS-staged"),
      [...hashes.keys()]
        .sort()
        .map((name) => `${hashes.get(name)}  ${name}\n`)
        .join(""),
    );
    writeFileSync(
      join(meta, "bento-update-linux-x64.json"),
      options.tamperMetadataManifest
        ? `{"version":"${V}","tampered":true}\n`
        : (files["bento-update-linux-x64.json"] as string),
    );
    writeFileSync(join(meta, "SHA256SUMS-linux-x64"), files["SHA256SUMS-linux-x64"] as string);
    writeFileSync(join(meta, "notes", `v${V}.md`), "Release notes\n");
    const mode = options.reportMode ?? "release";
    const commit = options.reportCommit ?? f.commit;
    writeFileSync(join(meta, "manifest.json"), JSON.stringify({ version: V, commit, mode }));
    writeFileSync(
      join(meta, "reports", "linux-x64.json"),
      JSON.stringify({
        version: V,
        mode,
        commit,
        dirty: false,
        host: "linux-x64",
        created: "2026-12-07T00:00:00+00:00",
        components: {
          "sbom@linux-x64": { status: options.reportFailed ? "failed" : "built" },
          "desktop@linux-x64": { status: "built" },
        },
      }),
    );
    const assets: object[] = Object.keys(files)
      .sort()
      .map((name) => {
        const digest = options.mutateDraftDigest === name ? "f".repeat(64) : hashes.get(name);
        const entry: Record<string, unknown> = { name, size: Buffer.byteLength(files[name] as string) };
        if (options.dropDigestFor !== name) entry.digest = `sha256:${digest}`;
        return entry;
      });
    assets.push(...(options.extraDraftAssets ?? []));
    const state = f.readState();
    state.artifacts[remote.METADATA_ARTIFACT] = meta;
    state.releases = options.omitRelease
      ? []
      : [{ tag_name: `v${V}`, draft: options.draft ?? true, latest: false, assets }];
    f.writeState(state);
    return hashes;
  }

  const publishIt = (): void =>
    remote.publishRemoteProduct(f.root, f.out, V, {
      signingKey: f.key,
      allowMissing: PRODUCT_ALLOWED_MISSING,
      assumeYes: true,
    });

  test("the happy path signs and uploads only tiny files", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    const staged = stageProduct();
    publishIt();
    const calls = f.calls();
    const downloads = calls.filter((c) => c[0] === "run" && c[1] === "download");
    expect(downloads.length).toBe(1);
    expect(downloads[0]).toContain(remote.METADATA_ARTIFACT);
    const uploads = calls.filter((c) => c[0] === "release" && c[1] === "upload");
    expect(uploads.length).toBe(1);
    const uploaded = (uploads[0] as string[])
      .slice(3)
      .filter((a) => !a.startsWith("-") && a !== remote.REPOSITORY)
      .map((a) => basename(a))
      .sort();
    expect(uploaded).toEqual(["SHA256SUMS", "SHA256SUMS.sig", "bento-update-linux-x64.json.sig"]);
    const edits = calls.filter((c) => c[0] === "release" && c[1] === "edit");
    expect(edits.length).toBe(1);
    expect(edits[0]?.slice(-2)).toEqual(["--draft=false", "--latest"]);
    const productDir = join(f.out, `v${V}`);
    signing.verify(productDir, join(f.root, build.ALLOWED_SIGNERS));
    const parsed = signing.parseSums(readFileSync(join(productDir, signing.SUMS), "utf8"));
    for (const [name, digest] of staged) expect(parsed.get(name)).toBe(digest);
    expect(parsed.get("bento-update-linux-x64.json.sig")).toBe(
      signing.sha256(join(productDir, "bento-update-linux-x64.json.sig")),
    );
    expect(parsed.has(signing.SUMS)).toBe(false);
    expect(parsed.has(signing.SIGNATURE)).toBe(false);
    const release = f.readState().releases[0];
    expect(release.draft).toBe(false);
    expect(release.latest).toBe(true);
  });

  test("refuses a digest mismatch between the draft and the staged sums", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct({ mutateDraftDigest: `bento_${V}_amd64.deb` });
    expect(throwsType(publishIt, ReleaseError)).toContain("digest mismatch");
    expect(f.mutated(["upload", "edit"])).toBe(false);
  });

  test("refuses a manifest mismatch between metadata and draft", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct({ tamperMetadataManifest: true });
    expect(throwsType(publishIt, ReleaseError)).toContain("bento-update-linux-x64.json");
    expect(f.mutated(["upload", "edit"])).toBe(false);
  });

  test("refuses a missing draft or an already published release", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct({ omitRelease: true });
    expect(throwsType(publishIt, ReleaseError)).toContain("no draft GitHub release");
    stageProduct({ draft: false });
    expect(throwsType(publishIt, ReleaseError)).toContain("already published");
  });

  test("refuses a missing digest or an unknown asset on the draft", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct({ dropDigestFor: "install.sh" });
    expect(throwsType(publishIt, ReleaseError)).toContain("missing a sha256 digest");
    stageProduct({ extraDraftAssets: [{ name: "stray.bin", size: 4, digest: `sha256:${"a".repeat(64)}` }] });
    expect(throwsType(publishIt, ReleaseError)).toContain("stray.bin");
  });

  test("refuses a runner report with a wrong commit, a failed component or a dry run", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct({ reportCommit: "c".repeat(40) });
    expect(throwsType(publishIt, ReleaseError)).toContain("commit");
    stageProduct({ reportFailed: true });
    expect(throwsType(publishIt, ReleaseError)).toContain("failed");
    stageProduct({ reportMode: "dry-run" });
    expect(throwsType(publishIt, ReleaseError)).toContain("dry-run");
  });

  test("refuses to publish if the post-upload digest mismatches", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    stageProduct();
    process.env.FAKE_GH_CORRUPT_UPLOAD = "SHA256SUMS.sig";
    expect(throwsType(publishIt, ReleaseError)).toContain("post-upload draft verification failed");
    expect(f.mutated(["edit"])).toBe(false);
    expect(f.readState().releases[0].draft).toBe(true);
  });
});

describe.skipIf(!HAVE_SSH_KEYGEN)("publish-remote android", () => {
  const f = new Fixture(new TempDir());

  function stageAndroid(
    options: { sbomsNested?: boolean; tamperUnsignedApk?: boolean; existingRelease?: boolean } = {},
  ) {
    f.setPassingCi();
    f.setReleaseRun(888);
    const art = f.t.path("cloud-artifacts", remote.ANDROID_ARTIFACT);
    rmSync(art, { recursive: true, force: true });
    mkdirSync(join(art, "mapping"), { recursive: true });
    const files: Record<string, string> = {
      [`bento-android-${V}-arm64-v8a.apk`]: "unsigned-arm64-apk",
      [`bento-android-${V}-universal.apk`]: "unsigned-universal-apk",
      [`mapping/bento-android-${V}-arm64-v8a-mapping.txt`]: "arm64 mapping\n",
      [`mapping/bento-android-${V}-universal-mapping.txt`]: "universal mapping\n",
    };
    const lines: string[] = [];
    for (const relative of Object.keys(files).sort()) {
      writeFileSync(join(art, relative), files[relative] as string);
      lines.push(`${sha256Of(files[relative] as string)}  ${relative}\n`);
    }
    writeFileSync(join(art, "SHA256SUMS-unsigned"), lines.join(""));
    if (options.tamperUnsignedApk) writeFileSync(join(art, `bento-android-${V}-arm64-v8a.apk`), "corrupted-in-transit");
    const sbomDir = options.sbomsNested ? join(art, `android-v${V}`) : art;
    mkdirSync(sbomDir, { recursive: true });
    writeFileSync(join(sbomDir, `bento-${V}-android-gradle.cdx.json`), '{"bomFormat":"CycloneDX"}\n');
    writeFileSync(join(sbomDir, `bento-${V}-android-cargo.cdx.json`), '{"bomFormat":"CycloneDX"}\n');
    const state = f.readState();
    state.artifacts[remote.ANDROID_ARTIFACT] = art;
    state.releases = options.existingRelease
      ? [{ tag_name: `android-v${V}`, draft: false, latest: false, assets: [] }]
      : [];
    f.writeState(state);
  }

  const publishIt = (): void => remote.publishRemoteAndroid(f.root, f.out, V, { signingKey: f.key, assumeYes: true });

  for (const sbomsNested of [false, true]) {
    test(`the happy path signs, verifies and publishes (SBOMs nested: ${sbomsNested})`, () => {
      f.setUp();
      publish.createTags(f.root, V, [inventory.ANDROID]);
      stageAndroid({ sbomsNested });
      publishIt();
      expect(git(f.remoteRepo, "rev-parse", `android-v${V}^{commit}`)).toBe(f.commit);
      const androidDir = join(f.out, `android-v${V}`);
      expect(signing.checkSums(androidDir)).toEqual([]);
      signing.verify(androidDir, join(f.root, build.ALLOWED_SIGNERS));
      expect(existsSync(join(androidDir, `bento-${V}-android-cargo.cdx.json`))).toBe(true);
      expect(existsSync(join(f.out, "private", "mapping", `bento-android-${V}-arm64-v8a-mapping.txt`))).toBe(true);
      expect(existsSync(join(f.out, "notes", `android-v${V}.md`))).toBe(true);
      const edits = f.calls().filter((c) => c[0] === "release" && c[1] === "edit");
      expect(edits.length).toBe(1);
      expect(edits[0]?.slice(-2)).toEqual(["--draft=false", "--latest=false"]);
      const release = f.readState().releases[0];
      expect(release.tag_name).toBe(`android-v${V}`);
      expect(release.draft).toBe(false);
      expect(release.latest).toBe(false);
    });
  }

  test("refuses a SHA256SUMS-unsigned mismatch", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.ANDROID]);
    stageAndroid({ tamperUnsignedApk: true });
    expect(throwsType(publishIt, ReleaseError)).toContain("SHA256SUMS-unsigned verification failed");
    expect(f.mutated(["create", "edit"])).toBe(false);
    expect(git(f.remoteRepo, "tag", "-l", `android-v${V}`)).toBe("");
  });

  test("refuses when the Android release already exists", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.ANDROID]);
    stageAndroid({ existingRelease: true });
    expect(throwsType(publishIt, ReleaseError)).toContain("already exists on GitHub");
    expect(f.calls().some((c) => c[0] === "run" && c[1] === "download")).toBe(false);
  });

  test("refuses to publish on a remote digest mismatch", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.ANDROID]);
    stageAndroid();
    process.env.FAKE_GH_CORRUPT_UPLOAD = `bento-android-${V}-universal.apk`;
    expect(throwsType(publishIt, ReleaseError)).toContain("uploaded draft digests do not match");
    expect(f.mutated(["edit"])).toBe(false);
    expect(f.readState().releases[0].draft).toBe(true);
  });

  test("rejects path traversal in unsigned sums", () => {
    throwsType(
      () => remote.parseRelativeSums(`${"a".repeat(64)}  ../escape.apk\n`, "SHA256SUMS-unsigned"),
      ReleaseError,
    );
    throwsType(() => remote.parseRelativeSums(`${"a".repeat(64)}  /etc/passwd\n`, "SHA256SUMS-unsigned"), ReleaseError);
  });
});

describe.skipIf(!HAVE_SSH_KEYGEN)("publish-remote all channels", () => {
  const f = new Fixture(new TempDir());
  test("preflights both channels before mutating GitHub", () => {
    f.setUp();
    publish.createTags(f.root, V, [inventory.PRODUCT]);
    f.setPassingCi();
    f.setReleaseRun(999);
    const message = throwsType(
      () =>
        remote.publishRemote(f.root, f.out, V, [inventory.PRODUCT, inventory.ANDROID], {
          signingKey: f.key,
          assumeYes: true,
        }),
      ReleaseError,
    );
    expect(message).toContain(`android-v${V}`);
    expect(f.mutated(["upload", "create", "edit"])).toBe(false);
  });
});

test("publish-remote parser options", () => {
  const args = parseArgs([
    "publish-remote",
    "--run-id",
    "12345",
    "--channel",
    "product",
    "--version",
    "0.2.0",
    "--out",
    "/tmp/out",
    "--signing-key",
    "/tmp/key",
    "--allow-missing",
    "sbom",
    "--skip-ci-evidence",
    "--yes",
  ]);
  expect(args.command).toBe("publish-remote");
  expect(args).toMatchObject({
    runId: "12345",
    channel: "product",
    version: "0.2.0",
    out: "/tmp/out",
    signingKey: "/tmp/key",
    allowMissing: "sbom",
    skipCiEvidence: true,
    yes: true,
  });
});
