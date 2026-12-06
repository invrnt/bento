import { readFile } from "node:fs/promises";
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

  it("pins native CI actions and keeps PR builds secret-free", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const native = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-native.yml"), "utf8");
    const release = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-release.yml"), "utf8");
    for (const workflow of [native, release]) {
      expect(workflow).toContain("ubuntu-22.04");
      expect(workflow).toContain("windows-2025");
      expect(workflow).toContain("macos-15-intel");
      expect(workflow).toContain("macos-15");
      expect(workflow).toContain('node-version: "24"');
      expect(workflow).toContain('python-version: "3.12"');
      for (const match of workflow.matchAll(/uses:\s+[^@\s]+@([^\s]+)/gu)) {
        expect(match[1]).toMatch(/^[a-f0-9]{40}$/u);
      }
    }
    expect(native).not.toContain("secrets.");
    expect(native).toContain("unsigned");
    expect(release).toContain("Production release blocked");
    expect(release).toContain("validate-release-tag.mjs");
    expect(release).toContain("stage-artifacts.mjs");
    expect(release).toContain("codesign --verify --deep --strict");
    expect(release).toContain("Get-AuthenticodeSignature");
    expect(release).toContain("attest-build-provenance");
    expect(release).toContain("generate-update-manifest.mjs");
    expect(release).toContain("collect-release-assets.mjs");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(release).toContain('gh release upload "$GITHUB_REF_NAME" "${artifacts[@]}" --clobber');
    expect(release).toContain("Published release asset inventory does not match");
    expect(release).toContain("Release digest mismatch");
    expect(release).toContain('git rev-list -n 1 "$GITHUB_REF"');
    expect(release).toContain("desktop-production-release");
    // Actions has no billing: the workflows are dormant and must not trigger on their own (docs/dev/releasing.md).
    for (const workflow of [native, release]) {
      expect(workflow).toMatch(/^on:\n {2}workflow_dispatch:\n\n/mu);
      expect(workflow).toContain("DORMANT, manual-only");
    }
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

  it("writes build configuration from repository secrets/vars without echoing values", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const native = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-native.yml"), "utf8");
    const release = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-release.yml"), "utf8");
    const writer = await readFile(path.join(desktopRoot, "scripts", "write-build-config.mjs"), "utf8");
    expect(native).toContain("vars.BENTO_RELAY_URL");
    expect(native).toContain("vars.BENTO_PUBLIC_SITE_URL");
    expect(native).not.toContain("BENTO_TELEGRAM_API");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(release).toContain("BENTO_TELEGRAM_API_ID: ${{ secrets.BENTO_TELEGRAM_API_ID }}");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(release).toContain("BENTO_TELEGRAM_API_HASH: ${{ secrets.BENTO_TELEGRAM_API_HASH }}");
    expect(release).toContain("write-build-config.mjs --require-telegram");
    expect(release).toContain("HAS_TELEGRAM_API_ID");
    expect(release.indexOf("Write desktop build configuration")).toBeLessThan(
      release.indexOf("Build signed and notarized macOS makers"),
    );
    for (const workflow of [native, release]) {
      expect(workflow).not.toMatch(/echo[^\n]*\$\{?\{?\s*(?:secrets|env)\.?BENTO_TELEGRAM/u);
      expect(workflow).not.toMatch(/echo[^\n]*\$BENTO_TELEGRAM/u);
    }
    // The writer reports key names only and reuses the runtime validator.
    expect(writer).toContain("../src/main/build-config.ts");
    expect(writer).not.toMatch(/console\.(?:log|error)\([^)]*config\[/u);
    expect(writer).not.toMatch(/console\.(?:log|error)\([^)]*JSON\.stringify/u);
  });
  it("signs updater manifests only in the dependency-free publish job and embeds the public key", async () => {
    const repositoryRoot = path.resolve(desktopRoot, "../..");
    const release = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-release.yml"), "utf8");
    const native = await readFile(path.join(repositoryRoot, ".github", "workflows", "desktop-native.yml"), "utf8");
    const packageJson = JSON.parse(await readFile(path.join(desktopRoot, "package.json"), "utf8")) as {
      scripts: Record<string, string>;
    };
    for (const workflow of [release, native]) {
      // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
      expect(workflow).toContain("BENTO_UPDATE_PUBLIC_KEY: ${{ vars.BENTO_UPDATE_PUBLIC_KEY }}");
    }
    expect(native).not.toContain("BENTO_UPDATE_SIGNING_KEY");
    const publish = release.slice(release.indexOf("\n  publish:"));
    const signingKeyUses = [
      ...release.matchAll(/BENTO_UPDATE_SIGNING_KEY: \$\{\{ secrets\.BENTO_UPDATE_SIGNING_KEY \}\}/gu),
    ];
    expect(signingKeyUses).toHaveLength(1);
    // biome-ignore lint/suspicious/noTemplateCurlyInString: literal template placeholder under test
    expect(publish).toContain("BENTO_UPDATE_SIGNING_KEY: ${{ secrets.BENTO_UPDATE_SIGNING_KEY }}");
    expect(publish).not.toMatch(/npm (?:ci|install)/u);
    expect(publish).toContain("sign-update-manifest.mjs");
    expect(publish.indexOf("Sign updater manifests")).toBeLessThan(publish.indexOf("Attest release provenance"));
    expect(release).toContain("BENTO_UPDATE_PUBLIC_KEY is set but the BENTO_UPDATE_SIGNING_KEY secret is missing");
    expect(packageJson.scripts["release:sign-manifest"]).toBe("node scripts/sign-update-manifest.mjs");
  });
});
