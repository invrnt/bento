# Good first issues

Small, well-scoped starter tasks found by reading the code and docs (checked on 2026-12-06); the maintainer turns
each one into a GitHub issue labelled `good first issue`. Read [CONTRIBUTING.md](../../CONTRIBUTING.md) first, and run
`scripts/local-ci.sh --auto main` before asking for review ([local CI](local-ci.md)).

## 1. Update the guides that still say there is no Bento mobile app

- **Labels:** `documentation`, `i18n`, `area: android`
- **Why:** Bento for Android 10+ ships in 0.1.0, but a few user guides still say there is no mobile app or that Bento
  stores nothing on your phone. New users reading the FAQ get the wrong picture.
- **Files:**
  - `docs/user/en/faq.md`: "What if I lose my phone?" and "Is there a mobile app?"
  - `docs/user/en/getting-started.md` ("Before you start": "There is no Bento mobile app yet.")
  - `docs/user/en/troubleshooting.md` ("The link doesn't open Bento", last bullet)
  - The Spanish twins: `docs/user/es/preguntas-frecuentes.md`, `docs/user/es/primeros-pasos.md`,
    `docs/user/es/solucion-de-problemas.md`
  - For the facts: `docs/user/en/android.md` and `docs/user/es/android.md`
- **Done when:** the six places describe the Android app (Android 10+, signed APK, not on Google Play yet, joins by
  scanning the QR or opening the join link) and link the Android guide; losing a phone that runs Bento points to
  removing it from another device; English and Spanish say the same thing; no other FAQ entries change.
- **Difficulty:** easy (docs only, about an hour).

## 2. Remove the unused first-run wizard strings from the web dictionary

- **Labels:** `area: web`, `i18n`
- **Why:** The web dictionary still carries 38 `onboarding.*` keys from an old four-step setup wizard ("Prepara tu
  Bento", "Elige el almacenamiento", "Telegram privado"…). No component uses them any more, yet translators keep them
  in sync and they describe a setup flow that no longer exists.
- **Files:** `apps/web/src/i18n/dictionary.ts` (the `onboarding.*` block in `esBase`, from `onboarding.eyebrow` to
  `onboarding.finish`) and `apps/web/src/i18n/en/base.ts` (the same keys). The keys in
  `apps/web/src/i18n/es/onboarding.ts` and `apps/web/src/i18n/en/onboarding.ts` have no `onboarding.` prefix and stay.
- **Done when:** `grep -rn '"onboarding\.' apps/web/src` finds nothing; the web type check and tests pass
  (`npm --prefix apps/web run build`, `npm --prefix apps/web test`).
- **Difficulty:** easy.

## 3. Document shell completion in the CLI guides

- **Labels:** `documentation`, `area: cli`
- **Why:** `bento completion bash|zsh|fish|powershell` exists and is specified in `docs/product/cli.md`, but the user
  guides never mention it, so nobody knows Tab completion is available.
- **Files:** `docs/user/en/cli.md`, `docs/user/es/cli.md`; the install hints are at the top of each script in
  `apps/api/src/bento/interfaces/cli/completion.py`.
- **Done when:** both guides have a short section (for example under "Everyday commands" / "Órdenes del día a día")
  with one install line per shell that matches `completion.py`; the zsh line is tried on a real zsh (the script starts
  with `#compdef bento`); English and Spanish match.
- **Difficulty:** easy.

## 4. Add the Android performance and spike reports to the developer index

- **Labels:** `documentation`, `area: android`
- **Why:** `docs/dev/README.md` is the index of developer guides, but two of the files in `docs/dev/` are missing
  from its table, so they are hard to find.
- **Files:** `docs/dev/README.md`, `docs/dev/android-performance.md`, `docs/dev/android-spike.md`.
- **Done when:** the table has one row for each, with a one-line description in the style of the other rows, and
  the links work.
- **Difficulty:** very easy.

## 5. List the Android download pages in the site's `llms.txt`

- **Labels:** `area: site`
- **Why:** `llms.txt` tells AI assistants and search tools which pages are canonical. Its "Canonical Pages" list has
  the home, security, privacy and terms pages but not the Android pages, which exist in both languages.
- **Files:** `apps/site/src/llms.txt`; the pages are `apps/site/src/android/index.html` (`/android/`) and
  `apps/site/src/en/android/index.html` (`/en/android/`). Tests live in `apps/site/test/site.test.mjs`.
- **Done when:** both Android URLs are listed in the same format as the others; optionally, a test checks that every
  indexable page in the sitemap is also listed in `llms.txt`; `npm --prefix apps/site test` passes.
- **Difficulty:** very easy (the optional test makes it easy).

## 6. Support Home and End keys in the Tabs primitive

- **Labels:** `area: web`
- **Why:** `Tabs` moves between tabs with the left and right arrows but ignores Home and End, which the WAI-ARIA tabs
  pattern expects and which our `Menu` primitive already supports (`docs/design-system/brand.md`). `Tabs` also has no
  tests.
- **Files:** `apps/web/src/components/Tabs.tsx`; tests next to it, in the style of
  `apps/web/src/components/primitives.test.tsx`.
- **Done when:** Home selects and focuses the first tab, End the last; tests cover arrow wrap-around, Home, End,
  `aria-selected` and the roving `tabIndex`; `npm --prefix apps/web test` passes.
- **Difficulty:** easy.

## 7. Add unit tests for the Breadcrumb primitive

- **Labels:** `area: web`
- **Why:** `Breadcrumb` drives navigation in Drive, but it is only exercised indirectly through the Drive tests. Its
  own rules (the current page is not a link, `onNavigate` replaces the browser navigation, separators are hidden from
  screen readers) are not pinned down.
- **Files:** `apps/web/src/components/Breadcrumb.tsx`; tests in a new `apps/web/src/components/Breadcrumb.test.tsx`
  or in `primitives.test.tsx`.
- **Done when:** tests check the `nav` label, `aria-current="page"` on the current item, that a crumb with `onNavigate`
  calls it and prevents the default navigation, that a crumb without it is a plain link, that separators are
  `aria-hidden`, and that `wrapItem` wraps each crumb; `npm --prefix apps/web test` passes.
- **Difficulty:** easy.

## 8. Add unit tests for `sanitize_filename` edge cases

- **Labels:** `area: backend`
- **Why:** `sanitize_filename` cleans every uploaded, backed-up and imported file name (path traversal, control
  characters, Windows reserved names, length). It has a single test with four cases, inside an ingestion test file.
- **Files:** `apps/api/src/bento/domain/filenames.py`; new `apps/api/tests/unit/domain/test_filenames.py`; the
  existing case is in `apps/api/tests/unit/ingestion/test_metadata.py`.
- **Done when:** parametrized pure-domain tests cover Windows paths (`C:\Users\ana\foto.jpg` → `foto.jpg`),
  lower-case and multi-suffix reserved names (`con.txt`, `CON.tar.gz`, `LPT1`, but not `COM10.txt`), leading and
  trailing dots and spaces, `DEL` (`\x7f`), the empty name, and names over 255 characters keeping their suffix
  (`.tar.gz`); `uv run --project apps/api pytest apps/api/tests/unit/domain/test_filenames.py` passes. Test the current
  behaviour; if a result looks wrong, open a separate issue instead of changing it here.
- **Difficulty:** easy.

## 9. Add direct unit tests for the desktop IPC sender check

- **Labels:** `area: desktop`
- **Why:** `assertMainWindowFrame` is the guard that keeps IPC commands available only to the main window's top-level
  frame. It is security-relevant but only tested indirectly through two IPC handlers.
- **Files:** `apps/desktop/src/main/sender.ts`; new `apps/desktop/tests/sender.test.ts` (see
  `apps/desktop/tests/ipc.test.ts` for fakes of the event and window).
- **Done when:** tests cover a trusted sender (returns the window) and each rejection with `UntrustedSenderError`: no
  window, destroyed window, a different `webContents`, a null `senderFrame`, a subframe (`parent` not null), and a
  different `processId` or `routingId`; `npm --prefix apps/desktop test` passes.
- **Difficulty:** easy.

## 10. Keep "Bento" on one line in the Android brand specimen

- **Labels:** `area: android`
- **Why:** In the design-system specimens at 200 % font size, the larger `BrandLogo` wraps its word mark into
  "Be / nt / o" (see `apps/android/core/designsystem/screenshots/brand/font-200.png`). It is listed as a known
  limitation in `docs/design/android.md`.
- **Files:** `apps/android/core/designsystem/src/debug/kotlin/dev/bento/designsystem/specimen/Specimens.kt` (the
  `brand` specimen puts five items in one `Row`),
  `apps/android/core/designsystem/src/main/kotlin/dev/bento/designsystem/component/Brand.kt` (`BrandLogo`),
  `apps/android/core/designsystem/src/test/kotlin/dev/bento/designsystem/PrimitiveScreenshotTest.kt`.
- **Done when:** the word mark never breaks inside "Bento" (for example `maxLines = 1` and `softWrap = false` on the
  text, and the specimen laid out so items wrap instead); the `brand` goldens are re-recorded with
  `./gradlew :core:designsystem:recordRoborazziDebug` and look right in all five variants; the line is removed from
  "Known limitations" in `docs/design/android.md`.
- **Difficulty:** easy code, but needs the Android toolchain (JDK 17, Android SDK, Git LFS; see
  [Android](android.md)).

## 11. Add an English version of the desktop settings and recovery guide

- **Labels:** `documentation`, `i18n`, `area: desktop`
- **Why:** `docs/desktop/settings-recovery.md` explains settings, data backups, updating and what to do when Bento
  does not open, but it exists only in Spanish. The English troubleshooting guide links to it with "(in Spanish)".
- **Files:** `docs/desktop/settings-recovery.md`; the link in `docs/user/en/troubleshooting.md` ("Bento doesn't
  open"); `docs/README.md` lists the desktop docs.
- **Done when:** an English version exists next to the Spanish one (agree on the file name in the issue, for example
  `docs/desktop/settings-recovery.en.md`), with English UI names taken from `apps/web/src/i18n/en/`; the English
  troubleshooting guide links to it without "(in Spanish)"; links between the two versions work. Translate faithfully;
  if something no longer matches the app, say so in the pull request rather than guessing.
- **Difficulty:** easy to medium (about 60 lines).
