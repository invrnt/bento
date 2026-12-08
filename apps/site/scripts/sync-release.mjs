// Points site.config.json at the newest published releases (vX.Y.Z and android-vX.Y.Z) on GitHub.
//
//   node scripts/sync-release.mjs           # rewrite site.config.json in place
//   node scripts/sync-release.mjs --check   # exit 1 if site.config.json is behind GitHub
//
// `npm run deploy` and the Site deploy workflow run it before building, so a deploy always links the latest
// release. GITHUB_TOKEN (optional) raises the API rate limit; the releases are public.
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  androidBlock,
  androidChecksumsName,
  newestAndroidRelease,
  newestProductRelease,
  productBlock,
  withReleases,
} from "./lib/sync.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const configPath = path.join(root, "site.config.json");

async function github(url, accept = "application/vnd.github+json") {
  const headers = { Accept: accept, "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "bento-site-sync" };
  if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  const response = await fetch(url, { headers, redirect: "follow" });
  if (!response.ok) throw new Error(`GET ${url}: HTTP ${response.status}`);
  return accept.includes("json") ? response.json() : response.text();
}

async function publishedReleases(repository) {
  const releases = [];
  for (let page = 1; page <= 10; page += 1) {
    const batch = await github(`https://api.github.com/repos/${repository}/releases?per_page=100&page=${page}`);
    releases.push(...batch);
    if (batch.length < 100) break;
  }
  return releases;
}

export async function sync(config) {
  const releases = await publishedReleases(config.repository);
  const product = newestProductRelease(releases);
  const android = newestAndroidRelease(releases);
  let androidRelease = null;
  if (android) {
    const sums = android.release.assets.find((a) => a.name === androidChecksumsName(android.version));
    const text = sums ? await github(sums.url, "application/octet-stream") : "";
    androidRelease = androidBlock(android, text);
  }
  return withReleases(config, product ? productBlock(product) : null, androidRelease);
}

async function main(argv) {
  const check = argv.includes("--check");
  const before = await readFile(configPath, "utf8");
  const next = await sync(JSON.parse(before));
  const after = `${JSON.stringify(next, null, 2)}\n`;
  const summary = `release ${next.release?.tag ?? "latest page"}, Android ${next.android?.release?.tag ?? "latest page"}`;
  if (after === before) {
    console.log(`site.config.json is up to date (${summary}).`);
    return 0;
  }
  if (check) {
    console.error(`site.config.json is behind the published releases (${summary}); run npm run sync-release.`);
    return 1;
  }
  await writeFile(configPath, after, "utf8");
  console.log(`site.config.json now points at ${summary}.`);
  return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then(
    (code) => process.exit(code),
    (error) => {
      console.error(error.message);
      process.exit(1);
    },
  );
}
