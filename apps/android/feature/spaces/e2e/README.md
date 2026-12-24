# Shared-space journeys on the emulator

Instrumented journeys S1, S2, S4, S11, S12 and S12b of `docs/testing/android-journeys.md`
(`app/src/androidTest/.../SpacesJourneysTest.kt`): the phone is Carlos's, driven through the real UI against the embedded
engine, and two headless desktops run on the host (`spaces_host.ts`), one of Ana's and one of Carlos's that only S2 signs
in. Both are seeded people of one fake Telegram cloud. Every journey gets a cleared app, a fresh cloud and fresh desktops.

| Journey | Test | What it checks |
|---|---|---|
| S1 join with the invitation link | `s1_joinByInvitation` | the waiting screen with the emojis, "Familia" by itself once Ana approves, "Añadido por Ana Demo" in the info sheet |
| S2 a new phone of somebody already in "Familia" | `s2_newPhoneBringsSpace` | after pairing with Carlos's desktop, the space and its photo appear without any action |
| S4 Ana removes Carlos, his phone in the background | `s4_removedInBackground` | one notice; the space and its files are gone from the switcher, Fotos, Archivos and the search; "Mi espacio" is intact |
| S11 the safety emojis | `s11_sameEmojisOnBothSides` | the same ones in the same order on the phone and on Ana's device, with their names as the description, whole at 200 % font |
| S12 a folder pointed at "Familia" | `s12_folderGoesToFamily` | the new photo of "Family photos" reaches Ana as added by Carlos and nothing else does; the camera and the old photos stay in "Mi espacio" |
| S12b the same folder after Ana removes Carlos | `s12b_removedMemberPausesFolder` | the folder pauses and says why, a new photo goes nowhere, and it is saved once Carlos chooses "Mi espacio" |

```sh
cd apps/android
./gradlew :app:assembleDebug :app:assembleDebugAndroidTest
flock "$HOME/.cache/bento-android-emulator.lock" feature/spaces/e2e/run_journeys.sh                          # all
flock "$HOME/.cache/bento-android-emulator.lock" feature/spaces/e2e/run_journeys.sh s1_joinByInvitation
```

- **Shared spaces are off by default.** The host sets `BENTO_SPACES_ENABLED=true`; the phone gets the debug option
  `"spaces":"true"` in `files/dev-options.json`, which release builds never read and a production engine refuses
  (`docs/architecture/android-runtime.md`).
- **S4 and S12b take over ten minutes each.** A phone believes it was removed only after both channels refused it three
  times over ten minutes, and nothing shortens that from outside. Each has a CI lane of its own (`spaces-removed` and
  `spaces-paused`); the others share `spaces`.
- S4 stays in the background and starts the app's own sync every 45 s, which a phone does about once an hour.
- Carlos joins on screen in S1 and S11. In S4, S12 and S12b the phone asks through its own API, and in S2 his desktop does.
