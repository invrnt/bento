# Backup, background, free-up-space and app-lock journeys on the emulator

Instrumented journeys of `docs/testing/android-journeys.md` for backup, background, free-up-space and app lock
(`app/src/androidTest/.../BackupJourneysTest.kt`), driven through the real UI against the embedded engine and a
fresh remote fake Telegram cloud per journey (`bento-sidecar fake-telegram-serve` on a free host port, or `BENTO_E2E_FAKE_PORT`, seen by the phone as :8790 through `adb reverse`).
Every journey starts from a cleared app, creates a new cloud through onboarding and inserts its own camera-roll photos
(unique JPEGs in `DCIM/Camera`, the default "Camera" bucket). Before each journey the harness deletes the folders
the journeys seed (`DCIM/Camera`, `Pictures/Screenshots`, `Pictures/WhatsApp Images`, `Pictures/P9 *`), so photos a
failed journey could not clean up never reach the next one (P2 needs an empty camera roll). It also turns off the
captive-portal check so the emulator's Wi-Fi is validated without internet (see `e2e_validated_network` in
`scripts/e2e_host.sh`). The metered steps of j01 and j10 mark the emulator's Wi-Fi metered with
`cmd netpolicy set metered-network <ssid> true` rather than turning Wi-Fi off: the CI emulator has no mobile data, so
with Wi-Fi off the phone is offline (the engine reports "offline", not "esperando Wi-Fi", and WorkManager's network
constraint never starts the background run). The harness clears that override before each journey.
`INSTRUMENT_ARGS` adds `am instrument` arguments, e.g. `-e bento.p2.budgetMs 6000`.

| Journey | Test | What runs for real |
|---|---|---|
| 1 camera-roll part: backup on with full media access; uploads on Wi-Fi only | `j01_firstRunBackupOn` | onboarding `Respaldar fotos`, MediaStore source, Wi-Fi upload, Wi-Fi marked metered → "esperando Wi-Fi" in Ajustes › Respaldo |
| 10 app closed, 30 new photos → next background run on Wi-Fi; metered waits | `j10_backgroundBackup` | WorkManager content-URI trigger → `work:backup` engine run, then the metered deferral |
| 11 initial backup with the UIDT notification, stopped mid-way, resumes, completion summary | `j11_initialBackup` | user-initiated data transfer job + notification, `Respaldar ahora` |
| 12 free up space: verified items only, system delete request, timeline unchanged | `j12_freeUpSpace` | preview, `MediaStore.createDeleteRequest` dialog (UiAutomator), confirm |
| 16 app lock: device-credential gate, locked on return, sync continues while locked | `j16_appLock` | platform BiometricPrompt with the PIN set by `locksettings` |
| English copy | `j91_englishSettings` (`APP_LOCALE=en-US`) | Ajustes, Respaldo, avatar |

```sh
cd apps/android
./gradlew :app:assembleDebug :app:assembleDebugAndroidTest
flock "$HOME/.cache/bento-android-emulator.lock" feature/settings/e2e/run_journeys.sh                 # all, es-ES
APP_LOCALE=en-US flock "$HOME/.cache/bento-android-emulator.lock" feature/settings/e2e/run_journeys.sh j91_englishSettings
```

Deviations (not reproducible inside instrumentation, covered as closely as feasible):

- Journey 11 uses 120 photos instead of 5,000 (emulator time), and "reboot mid-way" is the system stopping the job
  (`TransferScheduler.stop`) and the transfer resuming; a real reboot kills the instrumentation.
- Journey 10's "swiped away" closes the activity (the engine's `ui` holder is released); the test process stays.
- Journey 16 cannot read `setRecentsScreenshotEnabled` back (no getter); recents hiding is covered by
  `SettingsLogicTest.recentsHidingFollowsTheLock` and the call site.
- The permission denial paths (denied, partial, revoked later) run in `BackupViewModelTest`/`SettingsUiTest`: the
  emulator's permission dialogs are system UI and grants persist across `pm clear` only through the test rule.
- Journeys 10 and 16 put one photo in the roll before turning backup on: with an empty roll there is no "Camera"
  bucket yet, so nothing is enabled and photos taken later are not backed up (a known follow-up:
  remember "backup on" and enable the suggested buckets when they first appear).
- Journey 11 inserts its 120 photos on the backup step (after sign-in): 120 MediaStore inserts during sign-in made the
  emulator miss the phone-number field.

`CLASS=TrustJourneysTest` runs another journey class with the same single fake cloud (used to re-check the trust journeys
`j01_firstRunNewVault` and `j15_sessionRevoked` after the backup step replaced the placeholder).
