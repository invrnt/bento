// Build = copy src/ to dist/, minify HTML/CSS conservatively, resolve download links, apply the public
// origin to SEO/share URLs, emit sitemap.xml (and the IndexNow key file) when origin is configured,
// generate /.well-known/assetlinks.json from site.config.json, and publish the desktop installers
// (`irm https://<site>/install.ps1 | iex`, `curl -fsSL https://<site>/install.sh | sh`).
// `--production` (used by `npm run deploy`) refuses placeholder Android certificate fingerprints.
import { copyFile, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { applyAndroidRelease, assertProductionReady, assetLinksJson } from "./lib/android.mjs";
import { parseChangelog, renderReleases } from "./lib/changelog.mjs";
import { minifyCss, minifyHtml } from "./lib/minify.mjs";
import { applyRelease, validateConfig } from "./lib/release.mjs";
import { buildSitemap, validateIndexNowKey } from "./lib/seo.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Served path → the repository script it publishes byte for byte (_headers serves them as text/plain). */
export const INSTALLERS = {
  "install.ps1": "scripts/install/install-desktop.ps1",
  "install.sh": "scripts/install/install-desktop.sh",
};

export async function build({
  source = path.join(root, "src"),
  output = path.join(root, "dist"),
  config,
  production = false,
  repository = path.resolve(root, "../.."),
} = {}) {
  const rawConfig = config ?? JSON.parse(await readFile(path.join(root, "site.config.json"), "utf8"));
  const resolvedConfig = validateConfig(rawConfig);
  const origin = validateOrigin(rawConfig.origin ?? null);
  const indexNowKey = validateIndexNowKey(rawConfig.indexNowKey);
  const { android } = resolvedConfig;
  if (android === null)
    throw new Error("site.config.json: the android block is required (package and signing certificate fingerprints)");
  if (production) assertProductionReady(android);
  await rm(output, { recursive: true, force: true });
  const releases = parseChangelog(await readFile(path.join(repository, "CHANGELOG.md"), "utf8"));
  const files = await walk(source);
  let written = 0;
  for (const file of files) {
    const relative = path.relative(source, file);
    const target = path.join(output, relative);
    await mkdir(path.dirname(target), { recursive: true });
    if (file.endsWith(".html")) {
      const html = withReleases(await readFile(file, "utf8"), releases);
      const resolved = applyOrigin(
        applyAndroidRelease(applyRelease(html, resolvedConfig), resolvedConfig.repository, android),
        origin,
      );
      await writeFile(target, minifyHtml(resolved), "utf8");
    } else if (file.endsWith(".css")) {
      await writeFile(target, minifyCss(await readFile(file, "utf8")), "utf8");
    } else if (relative === "robots.txt") {
      const robots = (await readFile(file, "utf8")).trimEnd();
      const body = origin ? `${robots}\nSitemap: ${origin}/sitemap.xml\n` : `${robots}\n`;
      await writeFile(target, body, "utf8");
    } else {
      await copyFile(file, target);
    }
    written += 1;
  }
  if (origin) {
    await writeFile(path.join(output, "sitemap.xml"), buildSitemap(origin), "utf8");
    written += 1;
    if (indexNowKey) {
      // IndexNow verifies ownership by fetching /<key>.txt and comparing its body with the key.
      await writeFile(path.join(output, `${indexNowKey}.txt`), indexNowKey, "utf8");
      written += 1;
    }
  }
  for (const [served, script] of Object.entries(INSTALLERS)) {
    await copyFile(path.join(repository, script), path.join(output, served));
    written += 1;
  }
  // Served byte-for-byte at this exact path (no redirect); _headers sets application/json.
  await mkdir(path.join(output, ".well-known"), { recursive: true });
  await writeFile(path.join(output, ".well-known", "assetlinks.json"), assetLinksJson(android), "utf8");
  written += 1;
  return {
    output,
    files: written,
    release: resolvedConfig.release?.tag ?? null,
    androidRelease: android.release?.tag ?? null,
    androidFingerprints: android.sha256CertFingerprints.length,
  };
}

/** Fills `<!-- releases -->` (the release notes pages) from CHANGELOG.md, in the page's language. */
function withReleases(html, releases) {
  if (!html.includes("<!-- releases -->")) return html;
  const lang = html.match(/<html lang="([a-z]+)"/u)?.[1] ?? "es";
  return html.replace("<!-- releases -->", renderReleases(releases, lang));
}

// Link previews (Open Graph), canonicals and hreflang need absolute URLs. Until the public
// domain is set in site.config.json ("origin"), they keep root-relative paths.
function validateOrigin(origin) {
  if (origin === null) return null;
  if (typeof origin !== "string" || !/^https:\/\/[a-z0-9.-]+(?::\d+)?$/u.test(origin)) {
    throw new Error('site.config.json: origin must look like "https://example.com" (no trailing slash) or be null');
  }
  return origin;
}

function applyOrigin(html, origin) {
  if (origin === null) return html;
  return html
    .replace(/(<meta (?:property|name)="(?:og:image|og:url|twitter:image)" content=")\//gu, `$1${origin}/`)
    .replace(/(<link rel="canonical" href=")\//gu, `$1${origin}/`)
    .replace(/(<link rel="alternate" hreflang="[^"]+" href=")\//gu, `$1${origin}/`);
}

async function walk(directory) {
  const result = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    if (entry.name.startsWith(".")) continue;
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) result.push(...(await walk(full)));
    else if (entry.isFile()) result.push(full);
  }
  return result.sort();
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const production = process.argv.includes("--production");
  let summary;
  try {
    summary = await build({ production });
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
  const release = summary.release ? `release ${summary.release}` : "downloads → latest release page";
  console.log(`Built ${summary.files} files into ${path.relative(process.cwd(), summary.output) || "."} (${release}).`);
}
