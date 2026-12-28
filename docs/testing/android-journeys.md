# Android Journeys and Release Gates

## Test layers

| Layer                           | Tooling                                                                                                                    | Runs                                                |
| ------------------------------- | -------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| Backend android adapters/engine | `cargo test` with fake bridges (`bento-adapters/src/android`, `bento-ffi/tests`, `bento-http/tests/api_android.rs`)       | every backend CI run, no device                     |
| Kotlin unit                     | JUnit + Turbine + coroutines-test, fakes from `core/testing`                                                               | JVM, every PR                                       |
| Compose UI                      | Compose UI test (Robolectric) per feature: states, semantics, actions                                                      | JVM, every PR                                       |
| Screenshots                     | Roborazzi: light/dark, 200 % font, compact/expanded                                                                        | JVM, every PR; diffs reviewed in the pull request            |
| Instrumented                    | AndroidX Test on the API 35 emulator, real embedded engine with `STORAGE_BACKEND=fake`                                     | `android-journeys.yml` on pushes to `main`; `scripts/local-ci.sh --journeys` |
| Multi-device e2e                | emulator app + host backend processes sharing the remote fake cloud (`api/android-endpoints.md` §9) + the TypeScript relay double (`scripts/lib/relay-double.ts`) | `android-journeys.yml` on pushes to `main`; before release |
| Performance                     | Macrobenchmark + Baseline Profile generator (`dev/android-performance.md`)                                                 | locally on the emulator; physical matrix before release |
| Accessibility                   | Compose a11y checks (ATF) in UI tests + manual TalkBack/Switch Access pass                                                 | PR checks + release                                 |

## Critical journeys (each automated where marked ⚙, all manually verified on the matrix)

Automated in `app/src/androidTest` (`j01`…`j16`, run by the `feature/*/e2e/run_journeys.sh` harnesses, `dev/android.md`) and `feature/photos/benchmark` `PhotosJourneysTest`.

1. ⚙ First run, new vault: Bienvenida → Telegram (fake QR auto-approve / phone code) → nube creada → backup on with full media access → kit saved by typing the whole code back → Fotos shows camera roll within 2 s, uploads start on Wi-Fi only.
2. ⚙ Join from desktop by code: desktop host (host process) shows code → phone enters it → SAS shown on both → host approves → login token forwarded → phone signed in without number → library bootstraps progressively; a file uploaded on desktop appears on the phone ≤ 10 s while foreground.
3. ⚙ Join by App Link: `https://<site>/join#v=1&c=…` intent opens the join screen with the code filled.
4. ⚙ Recovery without other device: sign in → recovery code (paste and scan) → bootstrap.
5. ⚙ Partial media access: only selected photos back up; card explains; granting all later backs up the rest without duplicates.
6. ⚙ Share to Bento: 3 images + 1 PDF from another app → sheet → saved in chosen folder; sheet dismissed ≤ 200 ms (`android-journeys.yml` allows 1 s on its software-GPU emulator, `SHARE_BUDGET_MS`); process killed mid-copy → resumes.
7. ⚙ Viewer: open from grid (shared element), swipe through 50 items, zoom, info sheet, favorite, delete with undo, video streams a remote file with seeking.
8. ⚙ Files: create folder, upload folder tree via SAF, move, rename, pin offline, airplane mode → pinned file opens, unpinned shows the offline message.
9. ⚙ Search: OCR text from a desktop-indexed image found on the phone; filters; no-results state.
10. ⚙ Background: app swiped away, 30 new photos taken → backed up within the next background run on Wi-Fi; metered network → waits with "esperando Wi-Fi".
11. ⚙ Initial backup of 5,000 items with UIDT notification, reboot mid-way, resumes, completion summary.
12. ⚙ Free up space: preview lists only verified items; system delete request; timeline unchanged.
13. ⚙ Phone as host: Ajustes › Dispositivos › Añadir → second emulator/desktop joins.
14. ⚙ Device removal from desktop: phone shows `device_removed`, library read-only, `Volver a unirme` works with a new identity.
15. ⚙ Session revoked in Telegram: reconnect screen keeps the library visible; signing in again resumes.
16. ⚙ App lock: biometric gate, recents hidden, background sync continues while locked.
17. TalkBack: complete journeys 1, 2, 7, 8 using TalkBack only; Switch Access for 7.
18. 200 % font and landscape on journeys 1, 7, 8; tablet/foldable list-detail in Archivos and Ajustes.

## Photo backup journeys (`design/photo-backup.md`)

Automated: P1-P3, P8, P9, P12 (`app` `PhotoBackupJourneysTest`).

| # | Journey | Asserts |
|---|---|---|
| P1 | Fresh setup on a phone with Camera, Screenshots, WhatsApp Images | Only Cámara preselected; summary count/size correct; WhatsApp shows the hint; nothing outside Cámara uploads. |
| P2 | Empty camera roll, backup on, take the first photo | Cámara auto-enabled; photo in timeline < 2 s with pending glyph; uploaded on Wi-Fi. |
| P3 | Enable WhatsApp with "Solo lo nuevo" | Existing items skipped; a new received image backs up. |
| P4 | Evening photo at 21:30 in Bogotá (UTC-5) | Grouped under its local day on phone, web and a second device; folder `Fotos/<año>/<mes>` of the local day. |
| P5 | HEIC from iPhone via folder backup on desktop | Kind photo, EXIF read, correct date, thumbnail, viewer. |
| P6 | WhatsApp JPEG without EXIF | Date from filename, info sheet says "Fecha estimada", Editar fecha moves it in the timeline without moving a manually filed copy. |
| P7 | Same photo from two phones | One asset, two sources; the info sheet lists both devices; Search "Dispositivo" finds it for either. |
| P8 | Trash a photo, phone backup sees it again | Not duplicated; stays in trash unless the person restores. |
| P9 | Pick 40 photos in Fotos and leave the app | Upload completes in background with progress; process death resumes. |
| P10 | 18k initial backup, reboot mid-way | Resumes as a transfer with notification and ETA. |
| P11 | Select a whole month (unloaded) → add to album | Count matches server; album timeline pages. |
| P12 | Edited photo on phone becomes one item; previous in Papelera | Same favourite/albums/date; info sheet says "Versión editada". |
| P13 | Web: 30k library | Scroll to 2018 via scrubber, Shift-select range, drag-and-drop 20 files. |

## Shared-space journeys

The phone's part of [S1–S13](critical-journeys.md#shared-space-journeys); the engine side runs in the tests listed there.
All are automated (`app` `SpacesJourneysTest`, [feature/spaces/e2e](../../apps/android/feature/spaces/e2e/README.md)), with
the phone as Carlos, host desktops for Ana and Carlos on the shared fake cloud, and shared spaces on through the debug
option `spaces`. S4 runs in the lane `spaces-removed` and S12b in `spaces-paused`, because each waits over ten minutes;
the others run in `spaces`.

| # | Journey | Asserts |
|---|---|---|
| S12 | Carlos's phone has old photos in Cámara and Family photos. Ajustes › Copia: the folder Family photos goes to "Familia". Take one photo in each folder | The new one of Family photos reaches Ana's device as added by Carlos and is not in his "Mi espacio"; the one of Cámara goes only to "Mi espacio"; the photos from before the change stay where they were and are not sent to "Familia". |
| S12b | The same folder after Ana removes Carlos, then one more photo | The backup of that folder pauses and says why; the photo goes nowhere until Carlos chooses another destination. |
| S1 | Join from the phone with the invitation link | Waiting screen with the emojis, the space by itself once Ana approves, "Añadido por" in the info sheet. |
| S2 | Join the vault from the phone when the desktop is already in "Familia" | The space appears and fills in without any action. |
| S4 | Ana removes Carlos while his phone is in the background | One notice; the space and its files are gone from every screen, and "Mi espacio" is intact. |
| S11 | The emojis of a guest and of the organizer | The same in the same order on both screens, readable with TalkBack and at 200 % font. |

## Device matrix (release)

Pixel 8 or newer (latest Android), Pixel 7a (reference), Samsung Galaxy A35 (One UI, reference), Xiaomi/Redmi mid-range (HyperOS, background restrictions), a 4 GB RAM Android 10 device (floor), a tablet or foldable, a Chromebook (optional, keyboard/mouse).

## Release gates

- All automated layers green, including the emulator journeys (`android-journeys.yml` or `scripts/local-ci.sh --journeys`) on the release commit.
- `product/android.md` §13 budgets met on the reference devices and the floor device (report attached).
- Zero crashes/ANRs across the matrix runs; Accessibility Scanner and lint without unaddressed accessibility or security warnings.
- Security review of the Android-specific surface (loopback token, Keystore wrapping, FileProvider, intents/deep links, `FLAG_SECURE`, backup exclusion, exported components) with every high/medium finding fixed.
- Copy review: every string in es and en, plurals checked, no "OK"/"Aceptar", Telegram compliance lines present.
