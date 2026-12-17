// Syncing site.config.json from published GitHub releases (scripts/lib/sync.mjs). No network.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { validateAndroidConfig } from "../scripts/lib/android.mjs";
import { validateConfig } from "../scripts/lib/release.mjs";
import {
  androidBlock,
  newestAndroidRelease,
  newestProductRelease,
  parseSums,
  productBlock,
  withReleases,
} from "../scripts/lib/sync.mjs";

const ARM = "a".repeat(64);
const UNI = "b".repeat(64);

function product(version, overrides = {}) {
  const names = [
    `Bento-${version}-Setup.exe`,
    `Bento-${version}-arm64.dmg`,
    `Bento-${version}-x64.dmg`,
    `bento-desktop_${version}_amd64.deb`,
    `Bento-linux-x64-${version}.zip`,
    "SHA256SUMS",
  ];
  return {
    tag_name: `v${version}`,
    draft: false,
    prerelease: false,
    assets: names.map((name) => ({ name })),
    ...overrides,
  };
}

function android(version, overrides = {}) {
  return {
    tag_name: `android-v${version}`,
    draft: false,
    prerelease: false,
    assets: [
      { name: `bento-android-${version}-arm64-v8a.apk`, digest: `sha256:${ARM}` },
      { name: `bento-android-${version}-universal.apk`, digest: `sha256:${UNI}` },
      { name: `SHA256SUMS-android-${version}.txt`, digest: `sha256:${"c".repeat(64)}` },
    ],
    ...overrides,
  };
}

const sums = (version) =>
  `${ARM}  bento-android-${version}-arm64-v8a.apk\n${UNI.toUpperCase()} *bento-android-${version}-universal.apk\n`;

const baseConfig = {
  repository: "invrnt/bento",
  release: null,
  android: { package: "dev.bento.app", sha256CertFingerprints: [`${"AB:".repeat(31)}AB`], release: null },
};

describe("choosing the release", () => {
  it("takes the highest published version, not the newest by date or by string order", () => {
    const releases = [product("0.1.9"), product("0.1.10"), product("0.2.0", { draft: true }), android("9.9.9")];
    assert.equal(newestProductRelease(releases).version, "0.1.10");
  });

  it("ignores drafts, pre-releases and unrelated tags", () => {
    const releases = [
      android("0.1.1"),
      android("0.1.2", { draft: true }),
      android("0.1.3", { prerelease: true }),
      { tag_name: "models-embeddinggemma-2-6ea3e3a3", draft: false, prerelease: false, assets: [] },
    ];
    assert.equal(newestAndroidRelease(releases).version, "0.1.1");
    assert.equal(newestProductRelease(releases), null);
  });
});

describe("product block", () => {
  it("names every desktop download and passes the build's validation", () => {
    const block = productBlock(newestProductRelease([product("0.1.1")]));
    assert.equal(block.tag, "v0.1.1");
    assert.equal(block.assets["linux-x64-deb"], "bento-desktop_0.1.1_amd64.deb");
    assert.deepEqual(validateConfig({ repository: "invrnt/bento", release: block }).release, block);
  });

  it("names the AppImage only when the release has one", () => {
    assert.equal(productBlock(newestProductRelease([product("0.1.1")])).assets["linux-x64-appimage"], undefined);
    const release = product("0.4.10");
    release.assets.push({ name: "Bento-0.4.10-x86_64.AppImage" });
    const block = productBlock({ release, version: "0.4.10" });
    assert.equal(block.assets["linux-x64-appimage"], "Bento-0.4.10-x86_64.AppImage");
    assert.deepEqual(validateConfig({ repository: "invrnt/bento", release: block }).release, block);
  });

  it("accepts Forge's other .deb name", () => {
    const release = product("0.1.1");
    release.assets = release.assets.map((a) => (a.name.endsWith(".deb") ? { name: "bento_0.1.1_amd64.deb" } : a));
    assert.equal(productBlock({ release, version: "0.1.1" }).assets["linux-x64-deb"], "bento_0.1.1_amd64.deb");
  });

  it("refuses a release that lacks a download", () => {
    const release = product("0.1.1");
    release.assets = release.assets.filter((a) => !a.name.endsWith(".dmg"));
    assert.throws(() => productBlock({ release, version: "0.1.1" }), /Bento-0\.1\.1-arm64\.dmg is missing/u);
  });
});

describe("Android block", () => {
  it("uses GitHub's digests when they match the checksum list", () => {
    const block = androidBlock(newestAndroidRelease([android("0.1.1")]), sums("0.1.1"));
    assert.deepEqual(block, {
      tag: "android-v0.1.1",
      assets: {
        "android-arm64": "bento-android-0.1.1-arm64-v8a.apk",
        "android-universal": "bento-android-0.1.1-universal.apk",
      },
      sha256: { "android-arm64": ARM, "android-universal": UNI },
      checksums: "SHA256SUMS-android-0.1.1.txt",
    });
    const config = validateAndroidConfig({ ...baseConfig.android, release: block });
    assert.equal(config.release.tag, "android-v0.1.1");
  });

  it("refuses an APK whose digest disagrees with the checksum list", () => {
    const tampered = sums("0.1.1").replace(ARM, "d".repeat(64));
    assert.throws(() => androidBlock({ release: android("0.1.1"), version: "0.1.1" }, tampered), /does not match/u);
  });

  it("refuses an APK without a GitHub digest", () => {
    const release = android("0.1.1");
    delete release.assets[0].digest;
    assert.throws(() => androidBlock({ release, version: "0.1.1" }, sums("0.1.1")), /no SHA-256 digest/u);
  });

  it("refuses a release without its checksum list", () => {
    const release = android("0.1.1");
    release.assets.pop();
    assert.throws(() => androidBlock({ release, version: "0.1.1" }, ""), /SHA256SUMS-android-0\.1\.1\.txt is missing/u);
  });
});

describe("writing the config", () => {
  it("parses sha256sum text and binary lines", () => {
    assert.deepEqual(
      [...parseSums(`${ARM}  a.apk\n${UNI} *b.apk\nnot a line\n`)],
      [
        ["a.apk", ARM],
        ["b.apk", UNI],
      ],
    );
  });

  it("keeps the current block when a channel has no published release, and never mutates the input", () => {
    const product011 = productBlock({ release: product("0.1.1"), version: "0.1.1" });
    const next = withReleases(baseConfig, product011, null);
    assert.equal(next.release.tag, "v0.1.1");
    assert.equal(next.android.release, null);
    assert.equal(next.android.package, "dev.bento.app");
    assert.equal(baseConfig.release, null);
  });
});
