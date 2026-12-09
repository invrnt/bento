import { readdir, readFile } from "node:fs/promises";
import path from "node:path";
import { describe, expect, it } from "vitest";

const desktopRoot = path.resolve(import.meta.dirname, "..");

describe("native packaging scaffold", () => {
  it("packages an asar app with a platform-native sidecar resource and no development sources", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    expect(forgeSource).toContain("asar: true");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(forgeSource).toContain('resources", "sidecars", `${process.platform}-${process.arch}`');
    for (const excluded of ["src", "tests", "scripts", "resources"]) {
      expect(forgeSource).toMatch(new RegExp(`\\^\\\\/${excluded}\\(\\$\\|`, "u"));
    }
    expect(forgeSource).not.toMatch(/\.env(?:\.example)?["']/u);
  });

  it("locks production Electron fuses against Node/inspect escape hatches", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    expect(forgeSource).toMatch(/RunAsNode\]: false/u);
    expect(forgeSource).toMatch(/EnableNodeOptionsEnvironmentVariable\]: false/u);
    expect(forgeSource).toMatch(/EnableNodeCliInspectArguments\]: false/u);
    expect(forgeSource).toMatch(/EnableEmbeddedAsarIntegrityValidation\]: true/u);
    expect(forgeSource).toMatch(/OnlyLoadAppFromAsar\]: true/u);
    expect(forgeSource).toMatch(/EnableCookieEncryption\]: true/u);
    expect(forgeSource).toMatch(/GrantFileProtocolExtraPrivileges\]: false/u);
  });

  it("declares native makers without pretending to cross-compile sidecars", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    expect(forgeSource).toContain("@electron-forge/maker-squirrel");
    expect(forgeSource).toContain("@electron-forge/maker-dmg");
    expect(forgeSource).toContain("@electron-forge/maker-deb");
    expect(forgeSource).toContain("@electron-forge/maker-zip");
    expect(forgeSource).toContain('platforms: ["win32"]');
    expect(forgeSource).toContain('platforms: ["darwin"]');
    expect(forgeSource).toContain('platforms: ["linux"]');
    expect(forgeSource).toContain('bin: "bento"');
    expect(forgeSource).toContain("process.platform");
    expect(forgeSource).toContain("process.arch");
  });

  it("uses Bento artwork and accurate package metadata instead of Electron defaults", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      homepage: string;
      repository: { url: string };
    };
    expect(forgeSource).toContain('"resources", "icons", "bento"');
    expect(forgeSource).toContain("setupIcon");
    expect(forgeSource).toContain("github.com/invrnt/bento");
    expect(packageJson.homepage).toBe("https://github.com/invrnt/bento");
    expect(packageJson.repository.url).toContain("invrnt/bento.git");
  });

  it("only enables platform signing when the release workflow explicitly opts in", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    expect(forgeSource).toContain('BENTO_MAC_SIGNING === "1"');
    expect(forgeSource).toContain('BENTO_WINDOWS_SIGNING === "1"');
    expect(forgeSource).toContain("APPLE_APP_SPECIFIC_PASSWORD");
    expect(forgeSource).toContain("WINDOWS_CERTIFICATE_PASSWORD");
  });

  it("provides a bounded packaged smoke using an isolated user profile", async () => {
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      scripts: Record<string, string>;
    };
    expect(packageJson.scripts["smoke:packaged"]).toBe("node scripts/smoke-packaged.mjs");
    const smoke = await readFile(path.join(desktopRoot, "scripts", "smoke-packaged.mjs"), "utf8");
    expect(smoke).toContain("BENTO_DESKTOP_SMOKE");
    expect(smoke).toContain("XDG_CONFIG_HOME");
    expect(smoke).toContain("75_000");
    expect(smoke).toContain('child.kill("SIGKILL")');
    expect(smoke).toMatch(/electron\\\/default_app\|localhost:5173\|ERR_FILE_NOT_FOUND/u);
    expect(smoke).toContain("await rm(profile, { recursive: true, force: true })");
    expect(smoke).toContain("retention");
    expect(smoke).toContain("--user-data-dir=");
  });

  it("pins native CI actions, keeps PR builds secret-free and never gives Actions a signing key", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const workflows = path.join(repositoryRoot, ".github", "workflows");
    const native = await readFile(path.join(workflows, "desktop-native.yml"), "utf8");
    const release = await readFile(path.join(workflows, "release-build.yml"), "utf8");
    for (const workflow of [native, release]) {
      expect(workflow).toContain("windows-2025");
      expect(workflow).toContain("macos-15-intel");
      expect(workflow).toContain("macos-15");
      expect(workflow).toContain('node-version: "24"');
      expect(workflow).toContain('python-version: "3.12"');
      for (const match of workflow.matchAll(/uses:\s+[^@\s]+@([^\s]+)/gu)) {
        expect(match[1]).toMatch(/^[a-f0-9]{40}$/u);
      }
    }
    expect(native).toContain("ubuntu-22.04");
    expect(native).not.toMatch(/\$\{\{[^}]*\bsecrets\./u);
    expect(native).toContain("unsigned");
    // Release builds on GitHub runners are unsigned and staged only to a draft release; every signature and publish
    // happens on a maintainer's machine (docs/dev/releasing.md). The only secrets are the Telegram app values every
    // binary embeds.
    expect(release).toContain("bento-release build $MODE --for-import");
    expect(release).toContain("bento-release stage-ci");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, not a template
    expect(release).toContain("environment: ${{ inputs.release && 'release-build' || 'release-build-dry-run' }}");
    expect(release).toContain("attest-build-provenance");
    expect([...new Set([...release.matchAll(/secrets\.([A-Z_]+)/gu)].map((match) => match[1]))].sort()).toEqual([
      "BENTO_TELEGRAM_API_HASH",
      "BENTO_TELEGRAM_API_ID",
    ]);
    expect(release).toMatch(/^permissions:\n {2}contents: read$/mu);
    expect([...release.matchAll(/contents: write/gu)]).toHaveLength(1);
    expect(release).toContain("--draft");
    expect(release).not.toMatch(/git push|--draft=false|gh release edit/u);
    await expect(readFile(path.join(workflows, "desktop-release.yml"), "utf8")).rejects.toThrow();
  });

  it("registers bento:// deep links and Send-to file handling in every package format", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      desktopName: string;
    };
    expect(forgeSource).toContain('protocols: [{ name: "Bento", schemes: ["bento"] }]');
    expect(forgeSource).toContain("CFBundleDocumentTypes");
    expect(forgeSource).toContain('LSHandlerRank: "Alternate"');
    expect(forgeSource).toContain('LSItemContentTypes: ["public.data"]');
    expect(forgeSource).toContain('"x-scheme-handler/bento"');
    expect(forgeSource).toContain("mimeType: linuxMimeTypes");
    expect(forgeSource).toContain('const linuxMimeTypes = ["x-scheme-handler/bento"];');
    for (const mime of ["image/jpeg", "video/mp4", "application/pdf"]) expect(forgeSource).not.toContain(`"${mime}"`);
    // The deb desktop entry is named after the package; Electron must use the same name on Linux.
    expect(packageJson.desktopName).toBe("bento-desktop.desktop");
  });

  it("packages build configuration and tray icons as extra resources, generated before packaging", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      scripts: Record<string, string>;
    };
    expect(forgeSource).toContain('"resources", "build-config.json"');
    expect(forgeSource).toContain('"resources", "tray"');
    expect(forgeSource).toMatch(
      /extraResource: \[path\.join\(sidecarBundle, "bento-sidecar"\), buildConfig, trayIcons\]/u,
    );
    expect(packageJson.scripts["build:config"]).toBe("node scripts/write-build-config.mjs --keep-existing");
    for (const script of ["package", "make"])
      expect(packageJson.scripts[script]).toMatch(/npm run build:config && electron-forge/u);
    const gitignore = await readFile(path.join(desktopRoot, ".gitignore"), "utf8");
    expect(gitignore).toContain("resources/build-config.json");
    const verify = await readFile(path.join(desktopRoot, "scripts", "verify-artifacts.mjs"), "utf8");
    expect(verify).toContain("build-config");
    expect(verify).toContain("tray icon is missing");
  });

  it("writes build configuration from public values and Telegram app secrets without echoing them", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const workflows = path.join(repositoryRoot, ".github", "workflows");
    const native = await readFile(path.join(workflows, "desktop-native.yml"), "utf8");
    const release = await readFile(path.join(workflows, "release-build.yml"), "utf8");
    const writer = await readFile(path.join(desktopRoot, "scripts", "write-build-config.mjs"), "utf8");
    expect(native).toContain("vars.BENTO_RELAY_URL");
    expect(native).toContain("BENTO_PUBLIC_SITE_URL: https://bentocloud.app");
    expect(native).not.toContain("BENTO_TELEGRAM_API");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(release).toContain("BENTO_TELEGRAM_API_ID: ${{ secrets.BENTO_TELEGRAM_API_ID }}");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(release).toContain("BENTO_TELEGRAM_API_HASH: ${{ secrets.BENTO_TELEGRAM_API_HASH }}");
    for (const workflow of [native, release]) {
      expect(workflow).not.toMatch(/echo[^\n]*\$\{?\{?\s*(?:secrets|env)\.?BENTO_TELEGRAM/u);
      expect(workflow).not.toMatch(/echo[^\n]*\$BENTO_TELEGRAM/u);
    }
    // The writer reports key names only and reuses the runtime validator.
    expect(writer).toContain("../src/main/build-config.ts");
    expect(writer).not.toMatch(/console\.(?:log|error)\([^)]*config\[/u);
    expect(writer).not.toMatch(/console\.(?:log|error)\([^)]*JSON\.stringify/u);
  });
  it("embeds the update public key and never signs update manifests in GitHub Actions", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const workflows = path.join(repositoryRoot, ".github", "workflows");
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      scripts: Record<string, string>;
    };
    for (const name of ["desktop-native.yml", "release-build.yml"]) {
      const workflow = await readFile(path.join(workflows, name), "utf8");
      // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
      expect(workflow).toContain("BENTO_UPDATE_PUBLIC_KEY: ${{ vars.BENTO_UPDATE_PUBLIC_KEY }}");
    }
    // Manifests are signed by `bento-release import`/`sign` on a maintainer's machine (docs/dev/releasing.md).
    for (const name of await readdir(workflows)) {
      const workflow = await readFile(path.join(workflows, name), "utf8");
      expect(workflow).not.toMatch(/SIGNING_KEY|KEYSTORE|CERTIFICATE|sign-update-manifest/u);
    }
    expect(packageJson.scripts["release:sign-manifest"]).toBe("node scripts/sign-update-manifest.mjs");
  });

  it("bundles the Rust engine at the PyInstaller sidecar path when BENTO_ENGINE=rust", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const buildSidecar = await readFile(path.join(desktopRoot, "scripts", "build-sidecar.mjs"), "utf8");
    expect(buildSidecar).toContain("process.env.BENTO_ENGINE");
    expect(buildSidecar).toContain('"build-engine.sh"');
    expect(buildSidecar).toContain('"--sidecar-only"');
    expect(buildSidecar).toContain('resolve(output, "bento-sidecar")');
    const writer = await readFile(path.join(desktopRoot, "scripts", "write-build-config.mjs"), "utf8");
    expect(writer).toContain("ENGINE_ENV");
    expect(writer).toContain("ENGINE_FIELD");
    const buildEngine = await readFile(path.join(repositoryRoot, "scripts", "build-engine.sh"), "utf8");
    expect(buildEngine).toContain("build --release -p bento-cli --locked");
    expect(buildEngine).toContain("BENTO_LIBHEIF_PREFIX");
    const verify = await readFile(path.join(desktopRoot, "scripts", "verify-artifacts.mjs"), "utf8");
    expect(verify).toContain("verifySidecarEngine");
  });

  it("lets the release and native workflows bundle the Rust engine, python by default and unsigned", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const workflows = path.join(repositoryRoot, ".github", "workflows");
    for (const name of ["desktop-native.yml", "release-build.yml"]) {
      const workflow = await readFile(path.join(workflows, name), "utf8");
      expect(workflow).toMatch(/engine:\n(?:\s+.+\n)*?\s+options: \[python, rust\]\n\s+default: python/u);
      expect(workflow).toContain("uses: ./.github/actions/rust-engine-setup");
      expect(workflow).toMatch(/BENTO_ENGINE: \$\{\{ inputs\.engine == 'rust' && .*'rust' \|\| '' \}\}/u);
    }
    const setupFile = path.join(repositoryRoot, ".github", "actions", "rust-engine-setup", "action.yml");
    const setup = await readFile(setupFile, "utf8");
    expect(setup).toContain("scripts/build-libheif.sh");
    expect(setup).toContain("libheif[core]:x64-windows");
    expect(setup).not.toMatch(/SIGNING_KEY|KEYSTORE|CERTIFICATE|codesign|signtool/u);
    const libheif = await readFile(path.join(repositoryRoot, "scripts", "build-libheif.sh"), "utf8");
    expect(libheif).toMatch(/LIBHEIF_SHA256="[0-9a-f]{64}"/u);
    expect(libheif).toMatch(/LIBDE265_SHA256="[0-9a-f]{64}"/u);
  });
});
