# Shared-space journeys on the emulator

Instrumented journeys S12 and S12b of `docs/testing/android-journeys.md` (`app/src/androidTest/.../SpacesJourneysTest.kt`):
the phone is Carlos's, driven through the real UI against the embedded engine, and a headless desktop on the host is
Ana's (`spaces_host.ts`). Both are seeded people of one fake Telegram cloud. Every journey gets a cleared app, a fresh
cloud and a fresh desktop.

| Journey | Test | What it checks |
|---|---|---|
| S12 a folder pointed at "Familia" | `s12_folderGoesToFamily` | the new photo of "Family photos" reaches Ana as added by Carlos and nothing else does; the camera and the old photos stay in "Mi espacio" |
| S12b the same folder after Ana removes Carlos | `s12b_removedMemberPausesFolder` | the folder pauses and says why, a new photo goes nowhere, and it is saved once Carlos chooses "Mi espacio" |

```sh
cd apps/android
./gradlew :app:assembleDebug :app:assembleDebugAndroidTest
flock "$HOME/.cache/bento-android-emulator.lock" feature/spaces/e2e/run_journeys.sh                          # both
flock "$HOME/.cache/bento-android-emulator.lock" feature/spaces/e2e/run_journeys.sh s12_folderGoesToFamily
```

- **Shared spaces are off by default.** The host sets `BENTO_SPACES_ENABLED=true`; the phone gets the debug option
  `"spaces":"true"` in `files/dev-options.json`, which release builds never read and a production engine refuses
  (`docs/architecture/android-runtime.md`).
- **S12b takes over ten minutes.** A phone believes it was removed only after both channels refused it three times over
  ten minutes, and nothing shortens that from outside. The journeys have a CI lane of their own (`spaces`) for it.
- Carlos joins through the phone's own API, not on screen: joining is S1, which is not automated yet.
