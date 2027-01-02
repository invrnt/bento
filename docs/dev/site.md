# Public site

`apps/site` is Bento’s public website: home and downloads, the Android download page, security, privacy and terms pages, the `/join` page that turns a pairing web link into a `bento://` deep link (or offers “Instala Bento” on Android), and the `/.well-known/assetlinks.json` that verifies the Android App Link. It is plain HTML, CSS and three small ES modules, with no framework and no runtime dependencies, deployed to Cloudflare Pages.

## Layout

| Path | What it is |
|---|---|
| `src/index.html`, `src/{android,cloud,google-photos,google-takeout,join,releases,security,privacy,terms}/index.html` | Spanish pages (default). |
| `src/en/**` | English pages; every Spanish page has one. |
| `src/releases/`, `src/en/releases/` | Release notes. The build replaces `<!-- releases -->` with `CHANGELOG.md` drawn as one bento box per version (`scripts/lib/changelog.mjs`), so a release needs no site edit. Entries stay in English; component names and categories follow the page's language. |
| `src/404.html` | Not-found page. Its presence also stops Pages from treating the site as a single-page app. |
| `src/assets/site.css` | Styles. Tokens mirror `apps/web/src/styles/tokens.css` (`test/tokens.test.mjs` fails when they drift); light/dark follows `prefers-color-scheme`. |
| `src/assets/join-code.js`, `src/assets/join.js`, `src/assets/platform.js` | Pairing-code parser, the `/join` page behaviour and the Android/desktop switch (progressive enhancement). |
| `src/assets/motion.js` | Progressive enhancement for every page: header behaviour, scroll-linked effects, reveals and the home-page demos. Sets `html.motion` only without `prefers-reduced-motion`; without it (or without JavaScript) everything renders in its final, still state. |
| `src/assets/android/` | Phone screenshots for `/android/` (WebP from the Roborazzi goldens, see below). |
| `src/assets/video/` | The 22-second home-page demo at `#demo` (720p MP4 with the index first, poster, WebVTT). English captions are burnt in, so the English track is off by default and the Spanish cues sit at the top. Pages limits a file to 25 MB. The README loop is cut from it ([design/readme.md](../design/readme.md)). |
| `src/assets/fonts/` | Geist and Geist Mono (Latin subset) with their OFL licenses. |
| `src/_headers` | Content-Security-Policy and other response headers for Pages. |
| `site.config.json` | Repository, the public `origin` for link previews, the public `indexNowKey`, (optionally) the exact desktop release, and the `android` block: package, signing-certificate fingerprints and (optionally) the exact APK release. |
| `scripts/` | `build.mjs` (copy, conservative minify, release links, sitemap, IndexNow key file, `assetlinks.json`), `indexnow.mjs` (post-deploy IndexNow ping), `serve.mjs` (local preview with the real headers), `check-placeholders.mjs` (publishing guard), `import-android-screenshots.mjs` (goldens → WebP). |
| `test/` | `node:test` suites. |
| `wrangler.jsonc` | Pages project name, output directory, compatibility date and the `WAITLIST_DB` D1 binding. |
| `functions/api/waitlist.js`, `migrations/` | The Bento Cloud waitlist: server code of the site (see [Bento Cloud waitlist](#bento-cloud-waitlist)). |
| `functions/api/telemetry/`, `server/telemetry.js`, `migrations-telemetry/` | The receiver of the engine's usage statistics (see [Usage statistics receiver](#usage-statistics-receiver)). |
| `functions/api/share/`, `server/share.js`, `migrations-share/`, `src/s/`, `src/assets/share-view.js` | Public photo links: the encrypted store and the page that decrypts them (see [Public links](#public-links)). |

### Home page design

The home page tells Bento’s story as a bento box: the hero box opens (the lid lifts) and its compartments drift apart as you scroll; *Cómo funciona* is a sticky stage that fills the box, wraps it in a *furoshiki* (encryption) and ties the knot (the recovery kit); the privacy “lens” shows the same files as you see them and as Telegram stores them; downloads sit in a lacquered tray. Brand rules from `docs/design-system/brand.md` still apply: tokens only, one shu (ume) per screen: the hero and story use no shu, and the closing mark’s ume lands while scrolling down, when the header has tucked itself away.

Header and footer markup is repeated in every page on purpose (no templating). When you change navigation, change every page; the tests catch broken links and missing counterparts.

## Privacy rules the site must keep

- No external fonts, scripts, styles, images, analytics or trackers. The CSP in `_headers` is `default-src 'none'` with `'self'` only where needed and `connect-src 'none'`; the tests fail if a page or script reaches another origin.
- `/join` reads the code from `location.hash` only. The fragment never reaches a server; the page validates it, shows it, builds `bento://join?v=1&c=<code>` and sends it nowhere. No script logs anything (the tests forbid `console`).
- The Android/desktop variant of `/join` is chosen from `navigator.userAgentData.platform` or the user-agent string, only to reorder help. Without JavaScript or with a wrong guess, both paths stay reachable through plain links.
- External links (GitHub, telegram.org) are plain navigation links and are allow-listed in the tests.
- The only form is the Bento Cloud waitlist on `/cloud/` and `/en/cloud/`. Those two pages get `form-action 'self'` in `_headers`; every other page keeps `form-action 'none'`, and the tests fail on any other form.

## Bento Cloud waitlist

`/cloud/` and `/en/cloud/` measure interest in a paid, hosted Bento Cloud that does not exist yet. The plans and prices on both pages are examples: change them in the HTML of both pages, and keep the radio `value`s in step with `PLANS` in `functions/api/waitlist.js` (a test checks it).

The form is plain HTML with no JavaScript. It posts to `/api/waitlist`, a [Pages Function](https://developers.cloudflare.com/pages/functions/) that `wrangler pages deploy` compiles from `functions/`. The function accepts only same-origin `application/x-www-form-urlencoded` posts, checks the email, the plan and the consent box, drops submissions that fill the hidden `website` field, and stores `email`, `plan`, `lang` and `created_at` (no IP address) in the D1 database bound as `WAITLIST_DB`. It answers with a 303 to `#ok` or `#error` on the page of the same language, and CSS `:target` shows the message. Signing up again updates the plan and never reveals whether the address was already listed. The privacy policy describes this in both languages (`#lista-de-espera`, `#waitlist`).

One-time setup, before the first deploy that includes the function:

```sh
cd apps/site
npx --yes wrangler@4.151.3 d1 create bento-waitlist          # paste the id into wrangler.jsonc
npx --yes wrangler@4.151.3 d1 migrations apply bento-waitlist --remote
```

`check-placeholders.mjs` also reads `wrangler.jsonc`, so `npm run deploy` (and the Site deploy workflow) refuses to publish while the database id is still a placeholder. The CI token may need **D1: Edit** in addition to **Cloudflare Pages: Edit** for the binding.

To read the list:

```sh
npx --yes wrangler@4.151.3 d1 execute bento-waitlist --remote \
  --command "SELECT plan, lang, COUNT(*) AS people FROM waitlist GROUP BY plan, lang"
```

To remove someone who asks: `... --command "DELETE FROM waitlist WHERE email = 'ana@example.com'"` (lower case).

## Usage statistics receiver

The engine sends pseudonymous usage statistics to `https://bentocloud.app/api/telemetry/v1` (the user guide
[docs/user/en/telemetry.md](../user/en/telemetry.md) lists every field). Two Pages Functions receive them:

- `POST /api/telemetry/v1/events` (`functions/api/telemetry/v1/events.js`): accepts one JSON batch of at most 8 KB
  only if it has exactly the shape in `server/telemetry.js` (closed lists of events, fields and values; a test checks
  the feature list against the engine), keys the pseudonym with HMAC-SHA-256 and the `TELEMETRY_KEY` secret, and
  stores it in the D1 database bound as `TELEMETRY_DB`, with no IP address or header. It keeps at most 4 batches per
  pseudonym and day and, now and then, deletes rows older than 25 months. Answers 202, 400, 413, 415, or 503.
- `DELETE /api/telemetry/v1/installs/{hash}` (`functions/api/telemetry/v1/installs/[hash].js`): "Delete my sent
  data" in the app; removes every row of that pseudonym. Answers 204.

Without the database binding or the secret, both answer 503 and the engine retries for a week and then drops the
batch. The database `bento-telemetry` exists and is bound as `TELEMETRY_DB` in `wrangler.jsonc`, with its own
migrations folder (`migrations-telemetry`), so the waitlist and the statistics never share a database. New
migrations go there and are applied with:

```sh
cd apps/site
npx --yes wrangler@4.151.3 d1 migrations apply bento-telemetry --remote
```

The secret is set once, by a maintainer, from a machine logged in to Cloudflare:

```sh
openssl rand -hex 32 | npx --yes wrangler@4.151.3 pages secret put TELEMETRY_KEY --project-name bento-site
```

Keep `TELEMETRY_KEY` secret and never rotate it casually: a new key splits every pseudonym in two. To try a
release engine against a local receiver, run `npx --yes wrangler@4.151.3 pages dev dist` after `npm run build` and
start the engine with `BENTO_TELEMETRY_ENDPOINT=http://127.0.0.1:8788/api/telemetry/v1`.

Example query, active installations per platform in the last 7 days:

```sh
npx --yes wrangler@4.151.3 d1 execute bento-telemetry --remote --command \
  "SELECT platform, COUNT(DISTINCT install) AS installs FROM batches WHERE day >= date('now', '-7 day') GROUP BY platform"
```

When you add or change a field, change the engine, `server/telemetry.js`, both user guides and the privacy policy in
the same pull request, and bump `SCHEMA_VERSION` on both sides if old receivers would misread it.

## Public links

"Create public link" in Bento uploads one photo, one video or an album, encrypted on the device, and gives a link such as
`https://bentocloud.app/s/<id>#<key>`. The contract (envelope, routes, limits) is
[public-links-contract.md](../api/public-links-contract.md).

- **Server:** `functions/api/share/v1/links/` (`POST` stores a photo or opens a multi-part link, `…/parts/<n>` uploads
  and serves the parts of a video or album, `GET` serves, `DELETE` removes with the deletion token, `…/report` counts
  reports), with the logic and limits in `server/share.js`. The ciphertext goes to the R2 bucket `bento-share` (binding
  `SHARE_BUCKET`, key `links/<id>`, or `links/<id>/<n>` for each part) and the rows to the D1 database `bento-share` (binding
  `SHARE_DB`, migrations in `migrations-share/`). Neither ever holds a key, a file name or an IP address.
- **Page:** `/s/` and `/en/s/` (`src/s/index.html`, `src/en/s/index.html`, `src/assets/share-view.js`). `_redirects`
  serves every `/s/<id>` with that page, and `_headers` gives it the only `connect-src 'self'` and `img-src blob:` of the
  site, plus `media-src blob:` for videos. The script reads the key from the fragment, fetches only `/api/share/v1/links/…`, decrypts with WebCrypto and
  stores nothing.
- **Cost:** everything stays inside the free tiers. Uploads refuse new links past 9 GiB live (R2 gives 10 GB free), each
  IP address gets 50 links and 250 MiB a day, one link holds at most 200 MiB (a video at most 90 MiB, re-encoded to
  720p by the engine), links live 1 or 7 days, and every upload deletes up to 50 expired links. Downloads from R2 are
  free. A lifecycle rule on the bucket deletes any object older than 8 days, so copies go even if nobody uploads.
- **Keys:** the daily budget and the reports hash IP addresses with HMAC-SHA-256 keyed by `SHARE_KEY`, or, when it is not
  set, the existing `TELEMETRY_KEY` (with a distinct purpose prefix). Without either, a constant is used: still no raw
  address, but weaker.

Created once, with a token that may edit D1 and R2:

```sh
npx --yes wrangler@4.151.3 d1 create bento-share
npx --yes wrangler@4.151.3 r2 bucket create bento-share
npx --yes wrangler@4.151.3 d1 migrations apply bento-share --remote
# Safety net: nothing outlives the longest link (7 days) by more than a day.
npx --yes wrangler@4.151.3 r2 bucket lifecycle add bento-share expire-after-8-days --expire-days 8 --force
```

**Reports.** Three distinct reporters hide a link (`hidden = 1`), and its page says it was taken down. To review:

```sh
npx --yes wrangler@4.151.3 d1 execute bento-share --remote --command \
  "SELECT link_id, reason, COUNT(*) AS n, MIN(created_at) AS first FROM reports GROUP BY link_id, reason"
```

The photo can only be seen with its key, which the server never has; someone who sends the full link (for example to
`security@bentocloud.app`) lets a maintainer open it. To delete a link for good, remove
`links/<id>` from the bucket (`wrangler r2 object delete bento-share/links/<id> --remote`; for a video or album, each
`links/<id>/<n>`) and its rows (`DELETE FROM links WHERE id = '<id>'`, and the same in `link_parts`); to restore a hidden one, `UPDATE links SET hidden = 0 …`.

## Develop and test

```sh
npm --prefix apps/site test        # builds dist/ and runs every check
npm --prefix apps/site run preview # http://127.0.0.1:8788 with the same _headers
```

The tests cover: internal links and anchors, es/en parity and alternates, the absence of external requests and inline code, the CSP and privacy headers, accessibility basics (language, title, one `h1`, skip link, labelled navigation, hidden decorative SVGs), the Telegram API disclosure on every page, the join-code parser and the `/join` page states, the release-link rewrite, the link-preview tags, the placeholder guard, `assetlinks.json` generation and serving (preview server, `application/json`, no redirect), the production fingerprint guard, the Android release links and screenshots, and the Android “Instala Bento” variant of `/join`. They also check every relative link and heading anchor in `README.md` and `docs/**`.

Try `/join` locally with `http://127.0.0.1:8788/join/#v=1&c=K7Q2-MXR9-T4WA`.

## Link previews

Both home pages declare Open Graph and Twitter card tags with a 1200×630 image (`src/assets/social/og-es.jpg`, `og-en.jpg`). Link previews need absolute URLs, so `site.config.json` sets `"origin": "https://bentocloud.app"` (https, no trailing slash). The build then turns the `og:url`, `og:image` and `twitter:image` paths into absolute URLs. With `"origin": null` they stay root-relative, which some apps resolve and others ignore.

## One-line installers

The build copies [`scripts/install/install-desktop.ps1`](../../scripts/install/install-desktop.ps1) to `/install.ps1`
and [`scripts/install/install-desktop.sh`](../../scripts/install/install-desktop.sh) to `/install.sh`, byte for byte
(`INSTALLERS` in `scripts/build.mjs`), and `_headers` serves both as `text/plain` with a five-minute cache, so
`irm https://bentocloud.app/install.ps1 | iex` and `curl -fsSL https://bentocloud.app/install.sh | sh` run the
scripts of `main`. A push to `main` that changes either script redeploys the site. The download cards lead with these
commands; the `.exe`, `.dmg` and `.deb` buttons stay as alternatives. `test/installers.test.mjs` checks the copies,
the headers and the commands on both home pages.

## Download links

Desktop release files carry the version in their names (for example `Bento-0.2.0-Setup.exe`), so GitHub’s `releases/latest/download/<name>` cannot give permanent links. By default every download button opens the [latest release page](https://github.com/invrnt/bento/releases/latest), which always works.

The buttons point at the exact files of the newest published release instead, and **this is automatic**: `scripts/sync-release.mjs` reads the published `vX.Y.Z` and `android-vX.Y.Z` releases from the GitHub API (drafts and pre-releases are ignored; the highest version wins) and rewrites the `release` and `android.release` blocks of `site.config.json`. The [Site deploy workflow](ci.md#site-deploy-site-deployyml) runs it before every deploy, and every published release triggers that workflow, so a release updates the site with no commit and no manual step. `npm run deploy` runs it too. To refresh the committed copy (the fallback for local builds): `npm --prefix apps/site run sync-release` (`-- --check` only reports whether it is behind). The script refuses a release that lacks one of the downloads below.

The resulting block looks like this:

```json
{
  "repository": "invrnt/bento",
  "release": {
    "tag": "v0.2.0",
    "assets": {
      "windows-x64": "Bento-0.2.0-Setup.exe",
      "macos-arm64": "Bento-0.2.0-arm64.dmg",
      "macos-x64": "Bento-0.2.0-x64.dmg",
      "linux-x64-deb": "bento-desktop_0.2.0_amd64.deb",
      "linux-x64-zip": "Bento-linux-x64-0.2.0.zip"
    }
  }
}
```

The build rewrites every anchor marked `data-asset` / `data-checksums` (checksums link to `SHA256SUMS-<target>`), validates the configuration and fails if an asset is missing. Run the tests, commit and deploy. Set `release` back to `null` to return to the latest-release page.

## Android App Links and downloads

### `/.well-known/assetlinks.json`

The build writes it from the `android` block of `site.config.json`:

```json
"android": {
  "package": "dev.bento.app",
  "sha256CertFingerprints": ["14:6D:E9:…:44:E5"],
  "release": null
}
```

- `package` must equal the app's `applicationId` (a test compares it with `apps/android/app/build.gradle.kts`).
- `sha256CertFingerprints` lists every certificate allowed to open `https://<site>/join` links: the release certificate and, if you use one, the Play upload/app-signing certificate. Get them as described in [Android development](android.md#signing-certificate-fingerprint). Upper or lower case with colons is accepted; the file is written upper-case.
- If the list holds a `[[COMPLETAR: …]]` placeholder, preview builds publish an empty fingerprint list (App Links stay unverified) and **`npm run deploy` fails** (`build.mjs --production`). `deploy:preview` still works.
- `_headers` serves it as `application/json`. Pages serves the file at that exact path with no redirect, which Android's verifier requires. After deploying, check `https://<domain>/.well-known/assetlinks.json` and Google's [statement list tester](https://developers.google.com/digital-asset-links/tools/generator).
- The app's intent filter host comes from the Android build property `bentoSiteHost`; it must be the same domain.

### APK download links

The Android page, the Android card on the home page and the “Instala Bento” block of `/join` mark their anchors with `data-android-asset` (`android-arm64`, `android-universal`), the checksum link with `data-android-checksums`, and the hashes with `<code data-android-sha256="…">`. With `android.release` set to `null` they open the latest-release page and say the hash is in the release. `sync-release.mjs` fills `android.release` from the newest published `android-vX.Y.Z` release: the SHA-256 values are GitHub's own digests of the uploaded APKs, and the script refuses them unless they match the release's `SHA256SUMS-android-X.Y.Z.txt`. The block looks like this:

```json
"release": {
  "tag": "android-v0.1.0",
  "assets": {
    "android-arm64": "<exact arm64 APK file name>",
    "android-universal": "<exact universal APK file name>"
  },
  "sha256": {
    "android-arm64": "<64 hex characters>",
    "android-universal": "<64 hex characters>"
  },
  "checksums": "SHA256SUMS-android"
}
```

`tag` may be `vX.Y.Z` or `android-vX.Y.Z`; `checksums` is optional (default `SHA256SUMS-android`). The build validates everything and fails on a missing or malformed value.

### Screenshots

`/android/` shows light Roborazzi goldens in a CSS phone frame. `node apps/site/scripts/import-android-screenshots.mjs` (ImageMagick 7 with WebP) converts the goldens listed in the script to 480 px WebP in `src/assets/android/`; commit the result. The tests check that every image exists, is WebP, is at most 40 KB and that the `width`/`height` attributes match.

## Deploy to Cloudflare Pages

Deploys use Wrangler pinned in the npm scripts (`npx --yes wrangler@4.151.3`), so the package keeps zero dependencies.

### First time

1. Sign in: `npx --yes wrangler@4.151.3 login`.
2. Create the project (Direct Upload) once:

   ```sh
   npx --yes wrangler@4.151.3 pages project create bento-site --production-branch main
   ```

3. Fill every `[[COMPLETAR: …]]` placeholder.
4. Deploy:

   ```sh
   npm --prefix apps/site run deploy
   ```

   The script builds, refuses to continue while placeholders remain, and runs `wrangler pages deploy --branch main`. `wrangler.jsonc` supplies the project name and `./dist`.

After a production deploy the script pings IndexNow (see [Search engines](#search-engines)).

For a review deployment that may still contain placeholders, use `npm --prefix apps/site run deploy:preview` (branch `preview`). Preview URLs on `*.pages.dev` are public unless you protect them with Cloudflare Access.

### Custom domain

In the Cloudflare dashboard: Workers & Pages › `bento-site` › Custom domains › Set up a domain. Then configure the site URL in Bento builds (below).

### Keep Cloudflare from injecting scripts

The CSP blocks third-party scripts, so anything Cloudflare injects would only fail and clutter the console. For this project and its zone, keep these off: Web Analytics automatic setup (Pages project › Metrics), Rocket Loader, Email Address Obfuscation and Zaraz. Do not add analytics: the privacy policy says the site has none.

### From CI (the normal way)

[`site-deploy.yml`](ci.md#site-deploy-site-deployyml) deploys on every published release, on every push to `main` that touches `apps/site`, and on demand (`gh workflow run site-deploy.yml`). Wrangler runs non-interactively with two secrets of the GitHub environment `site-deploy` (deployment branches and tags: `main`, `v*`, `android-v*`):

- `CLOUDFLARE_API_TOKEN`: a Cloudflare API token with only **Account › Cloudflare Pages › Edit** on the account that owns `bento-site`. Create it in the Cloudflare dashboard (My Profile › API Tokens › Create Custom Token) and store it with `gh secret set CLOUDFLARE_API_TOKEN --env site-deploy`. To rotate it, create a new token, set the secret again and delete the old token.
- `CLOUDFLARE_ACCOUNT_ID`: that account's ID (`npx --yes wrangler@4.151.3 whoami`).

No `npm ci` is required. The same command works from any machine with those two variables set:

```sh
CLOUDFLARE_API_TOKEN=… CLOUDFLARE_ACCOUNT_ID=… npm --prefix apps/site run deploy
``` (A Pages project created for Direct Upload cannot be switched to Git integration later. If you prefer Git integration, create the project from the dashboard instead with root directory `apps/site`, build command `npm run build` and output directory `dist`; the placeholder guard then needs to run in your CI before merging.)

## Search engines

With `origin` set, the build emits `sitemap.xml` (every page in `SITEMAP_PAIRS`, `scripts/lib/seo.mjs`, with es/en `hreflang`) and adds it to `robots.txt`. `/join/` pages are excluded and served with `X-Robots-Tag: noindex`.

- **Google**: the `bentocloud.app` domain property in Search Console (verified by a DNS `TXT` record in Cloudflare) has the sitemap submitted. Use *URL inspection › Request indexing* after a significant change to a page.
- **IndexNow** (Bing, Yandex, Seznam, Naver and others; Bing also feeds DuckDuckGo and ChatGPT search): `indexNowKey` in `site.config.json` is a public key by design. The build serves it at `/<key>.txt`, and `npm run deploy` ends with `node scripts/indexnow.mjs`, which posts every sitemap URL to `api.indexnow.org`. The ping is best effort: a failure prints a warning and never fails the deploy. Run it alone with `npm --prefix apps/site run indexnow`. To rotate the key, set a new random value (`openssl rand -hex 16`) and deploy.

Adding a page to `SITEMAP_PAIRS` puts it in both the sitemap and the IndexNow ping.

## Configure Bento builds

The pairing dialog offers a web link only when the build knows the site URL (`BENTO_PUBLIC_SITE_URL`, the public origin with no trailing slash). `release-build.yml` sets it to `https://bentocloud.app`; local release builds read it from the [release environment](releasing.md#release-environment).

Bento builds links as `https://bentocloud.app/join#v=1&c=K7Q2-MXR9-T4WA`. Pages serves `/join/` and redirects `/join` there; browsers keep the fragment across that redirect. Release builds write the value into `resources/build-config.json`; headless and development runs read the `BENTO_PUBLIC_SITE_URL` environment variable.
