// Own F-Droid repository: picking the release, archive safety, and the APK check against the signed index.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, it } from "node:test";
import {
  ASSET_NAME,
  addFdroidRepo,
  apkFromIndex,
  assertSafeEntries,
  newestRepoRelease,
  verifyApk,
} from "../scripts/fdroid-repo.mjs";

const APK_NAME = "bento-android-1.2.3-arm64-v8a.apk";
const APK = Buffer.from("not really an apk");
const SHA = createHash("sha256").update(APK).digest("hex");

const indexFor = (file = { name: `/${APK_NAME}`, sha256: SHA, size: APK.length }) => ({
  repo: { address: "https://bento.example/fdroid/repo" },
  packages: { "dev.bento.app": { versions: { abc: { file } } } },
});

const release = (tag, names, extra = {}) => ({
  tag_name: tag,
  draft: false,
  assets: names.map((name) => ({ name, url: `https://api.example/${tag}/${name}` })),
  ...extra,
});

describe("newestRepoRelease", () => {
  it("picks the highest android version that has the repository asset", () => {
    const releases = [
      release("android-v1.10.0", [APK_NAME]),
      release("android-v1.9.0", [ASSET_NAME]),
      release("android-v1.2.0", [ASSET_NAME]),
      release("v2.0.0", [ASSET_NAME]),
      release("android-v2.0.0", [ASSET_NAME], { draft: true }),
    ];
    assert.equal(newestRepoRelease(releases).tag_name, "android-v1.9.0");
  });

  it("returns null before the first repository is published", () => {
    assert.equal(newestRepoRelease([release("android-v0.4.9", [APK_NAME])]), null);
  });
});

describe("assertSafeEntries", () => {
  it("accepts the files fdroidserver writes", () => {
    assertSafeEntries(["repo/", "repo/index-v2.json", "repo/dev.bento.app/en-US/icon_q0DtO-vy0=.png"]);
  });

  for (const bad of ["../evil", "repo/../../x", "/etc/passwd", "other/file", "repo/a b"]) {
    it(`rejects ${JSON.stringify(bad)}`, () => assert.throws(() => assertSafeEntries([bad]), /unexpected entry/));
  }
});

describe("apkFromIndex and verifyApk", () => {
  it("reads the single arm64 APK and checks size and SHA-256", () => {
    const apk = apkFromIndex(indexFor());
    assert.deepEqual(apk, { file: APK_NAME, sha256: SHA, size: APK.length });
    verifyApk(APK, apk);
    assert.throws(() => verifyApk(Buffer.from("tampered apk!!!!!"), apk), /SHA-256/);
    assert.throws(() => verifyApk(Buffer.from("short"), apk), /bytes/);
  });

  it("rejects unexpected file names", () => {
    assert.throws(() => apkFromIndex(indexFor({ name: "/../x.apk", sha256: SHA, size: 1 })), /unexpected APK/);
    assert.throws(() => apkFromIndex({ packages: {} }), /exactly one/);
  });
});

describe("addFdroidRepo", () => {
  const realFetch = globalThis.fetch;
  let work;
  afterEach(async () => {
    globalThis.fetch = realFetch;
    if (work) await rm(work, { recursive: true, force: true });
  });

  async function setup(apkBytes) {
    work = await mkdtemp(path.join(tmpdir(), "fdroid-test-"));
    await mkdir(path.join(work, "src", "repo"), { recursive: true });
    await writeFile(path.join(work, "src", "repo", "index-v2.json"), JSON.stringify(indexFor()));
    await writeFile(path.join(work, "src", "repo", "entry.jar"), "jar");
    const archive = path.join(work, ASSET_NAME);
    execFileSync("tar", ["-C", path.join(work, "src"), "-czf", archive, "repo"]);
    const files = {
      [`https://api.example/android-v1.2.3/${ASSET_NAME}`]: await readFile(archive),
      [`https://api.example/android-v1.2.3/${APK_NAME}`]: apkBytes,
    };
    globalThis.fetch = async (url) => {
      if (url.startsWith("https://api.github.com/repos/")) {
        return Response.json([release("android-v1.2.3", [ASSET_NAME, APK_NAME])]);
      }
      return files[url] ? new Response(files[url]) : new Response("missing", { status: 404 });
    };
    return path.join(work, "dist");
  }

  it("unpacks the signed index and adds the verified APK", async () => {
    const dist = await setup(APK);
    const result = await addFdroidRepo({ repository: "invrnt/bento", dist });
    assert.equal(result.tag, "android-v1.2.3");
    assert.deepEqual(await readFile(path.join(dist, "fdroid", "repo", APK_NAME)), APK);
    assert.ok((await stat(path.join(dist, "fdroid", "repo", "entry.jar"))).isFile());
  });

  it("fails the deploy when the APK does not match the index", async () => {
    const dist = await setup(Buffer.from("x".repeat(APK.length)));
    await assert.rejects(addFdroidRepo({ repository: "invrnt/bento", dist }), /SHA-256/);
  });
});
