const fs = require("node:fs/promises");
const path = require("node:path");
const { FusesPlugin } = require("@electron-forge/plugin-fuses");
const { FuseV1Options, FuseVersion } = require("@electron/fuses");

// The DMG maker detaches its temporary image by mount point and can fail when the eject is busy (#146).
if (process.platform === "darwin") require("./scripts/appdmg-detach.cjs").patchAppdmgHdiutil();

const sidecarBundle = path.join(__dirname, "resources", "sidecars", `${process.platform}-${process.arch}`);
const iconRoot = path.join(__dirname, "resources", "icons", "bento");
// Written by scripts/write-build-config.mjs (npm run build:config) before packaging.
const buildConfig = path.join(__dirname, "resources", "build-config.json");
const trayIcons = path.join(__dirname, "resources", "tray");
// llama-server (smart search) is downloaded on demand by default to keep the base installer slim;
// set BENTO_BUNDLE_LLAMA_SERVER=1 to bundle it offline next to bento-sidecar.
const bundleLlamaServer = process.env.BENTO_BUNDLE_LLAMA_SERVER === "1" && process.env.BENTO_SKIP_LLAMA_SERVER !== "1";
const llamaServer = bundleLlamaServer ? [path.join(sidecarBundle, "llama-server")] : [];
// Bento ships Spanish and English only; drop Electron's other 50+ Chromium locale .pak files (~44 MB).
const keptElectronLocales = new Set(["en-US.pak", "en-GB.pak", "es.pak", "es-419.pak"]);

// Linux registers only the bento:// scheme. Declaring image/document MIME types could make Bento the
// default opener on some desktops; files still reach Bento via "Open with" (`%U`) and drag and drop.
const linuxMimeTypes = ["x-scheme-handler/bento"];
const isMacSigning = process.env.BENTO_MAC_SIGNING === "1";
const isWindowsSigning = process.env.BENTO_WINDOWS_SIGNING === "1";

function required(name) {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is required when release signing is enabled`);
  return value;
}

const macSigning = isMacSigning
  ? {
      osxSign: { identity: required("APPLE_SIGNING_IDENTITY") },
      osxNotarize: {
        appleId: required("APPLE_ID"),
        appleIdPassword: required("APPLE_APP_SPECIFIC_PASSWORD"),
        teamId: required("APPLE_TEAM_ID"),
      },
    }
  : {};
const windowsSigning = isWindowsSigning
  ? {
      windowsSign: {
        certificateFile: required("WINDOWS_CERTIFICATE_FILE"),
        certificatePassword: required("WINDOWS_CERTIFICATE_PASSWORD"),
      },
    }
  : {};

module.exports = {
  outDir: path.resolve(__dirname, "../../dist/desktop"),
  packagerConfig: {
    asar: true,
    executableName: "bento",
    appBundleId: "app.bento.desktop",
    appCategoryType: "public.app-category.productivity",
    protocols: [{ name: "Bento", schemes: ["bento"] }],
    extendInfo: {
      // "Open with Bento" for any file without becoming the default handler.
      CFBundleDocumentTypes: [
        {
          CFBundleTypeName: "Bento",
          CFBundleTypeRole: "Viewer",
          LSHandlerRank: "Alternate",
          LSItemContentTypes: ["public.data"],
        },
      ],
    },
    icon:
      process.platform === "darwin"
        ? `${iconRoot}.icns`
        : process.platform === "win32"
          ? `${iconRoot}.ico`
          : `${iconRoot}.png`,
    ...macSigning,
    ...windowsSigning,
    extraResource: [path.join(sidecarBundle, "bento-sidecar"), buildConfig, trayIcons].concat(llamaServer),
    ignore: [
      /^\/src($|\/)/,
      /^\/tests($|\/)/,
      /^\/scripts($|\/)/,
      /^\/resources($|\/)/,
      /^\/node_modules\/\.cache($|\/)/,
    ],
  },
  makers: [
    {
      name: "@electron-forge/maker-squirrel",
      platforms: ["win32"],
      config: {
        name: "bento",
        setupIcon: `${iconRoot}.ico`,
        ...(isWindowsSigning
          ? {
              certificateFile: required("WINDOWS_CERTIFICATE_FILE"),
              certificatePassword: required("WINDOWS_CERTIFICATE_PASSWORD"),
            }
          : {}),
      },
    },
    { name: "@electron-forge/maker-dmg", platforms: ["darwin"], config: { format: "ULFO", icon: `${iconRoot}.icns` } },
    { name: "@electron-forge/maker-zip", platforms: ["darwin", "linux"] },
    {
      name: "@electron-forge/maker-deb",
      platforms: ["linux"],
      config: {
        options: {
          maintainer: "Bento",
          homepage: "https://github.com/invrnt/bento",
          categories: ["Utility"],
          bin: "bento",
          icon: `${iconRoot}.png`,
          mimeType: linuxMimeTypes,
        },
      },
    },
  ],
  hooks: {
    postPackage: async (_forgeConfig, options) => {
      if (options.platform === "darwin") return;
      for (const outputPath of options.outputPaths ?? []) {
        const localesDir = path.join(outputPath, "locales");
        let entries;
        try {
          entries = await fs.readdir(localesDir);
        } catch {
          continue;
        }
        await Promise.all(
          entries
            .filter((name) => name.endsWith(".pak") && !keptElectronLocales.has(name))
            .map((name) => fs.rm(path.join(localesDir, name), { force: true })),
        );
      }
    },
  },
  plugins: [
    new FusesPlugin({
      version: FuseVersion.V1,
      [FuseV1Options.RunAsNode]: false,
      [FuseV1Options.EnableCookieEncryption]: true,
      [FuseV1Options.EnableNodeOptionsEnvironmentVariable]: false,
      [FuseV1Options.EnableNodeCliInspectArguments]: false,
      [FuseV1Options.EnableEmbeddedAsarIntegrityValidation]: true,
      [FuseV1Options.OnlyLoadAppFromAsar]: true,
      // Pages come from bento://app; the protocol handler reads files with net.fetch in main, which this does not touch.
      [FuseV1Options.GrantFileProtocolExtraPrivileges]: false,
    }),
  ],
};
