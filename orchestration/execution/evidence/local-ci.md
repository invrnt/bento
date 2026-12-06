# Local CI Evidence

Append-only log written by `scripts/local-ci.sh --record orchestration/execution/evidence/local-ci.md` (see `../local-integration.md` §5). Each entry names the tested commit and tree. Commit evidence on its own, touching only this file. Full logs stay in `~/.cache/bento-local-ci/runs/`, outside git.

<!-- First entry: validation run of the script itself (an earlier revision, hence its script hash; site counts were not parsed yet: 50 pass). -->

### Local CI PASS — `0b611cfa64` (feature/android)

- Commit `0b611cfa6481dc7418d04fc15e7bc67efd71703a` · tree `92c34cfda12cfeee1e2dca126f3dc44667440a1b` · Backend: read camera EXIF (DateTimeOriginal, exposure) from the Exif sub-IFD
- Ran 2026-11-24T09:43:41-05:00 on Linux 7.2.15-1-omarchy (16 CPU, 15 GB RAM) · total 2m32s · parallel lanes
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `8219883eab`
- Logs: `/home/jc/.cache/bento-local-ci/runs/0b611cfa64-20261124-094109`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 34s |  |
| backend | pytest | PASS | 1m58s | 1271 passed, 13 deselected, 5 warnings in 114.93s (0:01:54) |
| site | test | PASS | 0s |  |
| relay | npm-ci | PASS | 1m13s |  |
| relay | typecheck | PASS | 5s |  |
| relay | vitest | PASS | 4s | Tests 74 passed (74) |

### Local CI PASS — `4ef5c6d1d7` (HEAD)

- Commit `4ef5c6d1d7e528032b2daec8fd0a9e1ee0bb8e52` · tree `2a223c6e05684fc7bbb476259bba0b9ee44940bb` · Smart search: relevance threshold and hybrid ranking calibrated on the real model
- Ran 2026-11-27T01:52:39-05:00 on Linux 7.2.15-6-omarchy (16 CPU, 15 GB RAM) · total 3m29s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/4ef5c6d1d7-20261127-014910`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 3m27s | 1944 passed, 3 skipped, 13 deselected, 5 warnings in 203.12s (0:03:23) |
| release | unittest | PASS | 1s | Ran 57 tests in 1.274s |
| release | version-check | PASS | 0s |  |

### Local CI FAIL — `99e6a14750` (99e6a147)

- Commit `99e6a147506a89abb4f1c2139d85a77f11f982c4` · tree `f527a187b9976dd94208e87cb0cfde15fb7699ed` · Android: incremental Gradle/Kotlin/KSP caching; release.sh picks JDK 17 and reads the new apksigner signer format
- Ran 2026-12-05T15:27:32-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 2m35s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/99e6a14750-20261205-152456`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 2m33s | exit 143;  |

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :feature:onboarding:generateDebugUnitTestConfig
> Task :feature:onboarding:compileDebugUnitTestJavaWithJavac NO-SOURCE
> Task :feature:onboarding:hiltCollectClassesDebugUnitTest UP-TO-DATE
> Task :feature:onboarding:hiltAggregateDepsDebugUnitTest FROM-CACHE
> Task :feature:onboarding:hiltJavaCompileDebugUnitTest NO-SOURCE
> Task :feature:onboarding:transformDebugUnitTestClassesWithAsm FROM-CACHE
> Task :feature:devices:testDebugUnitTest
> Task :feature:devices:finalizeTestRoborazziDebug
> Task :feature:pairing:checkDebugUnitTestAarMetadata
> Task :feature:pairing:mergeDebugUnitTestManifest
> Task :feature:pairing:processDebugUnitTestManifest
> Task :feature:pairing:processDebugUnitTestResources FROM-CACHE
> Task :feature:pairing:kspDebugUnitTestKotlin FROM-CACHE
> Task :feature:pairing:compileDebugUnitTestKotlin FROM-CACHE
> Task :feature:pairing:compressDebugUnitTestJavaRes
> Task :feature:pairing:extractDebugUnitTestJavaRes
> Task :feature:pairing:mergeDebugUnitTestAssets
> Task :feature:pairing:packageDebugUnitTestForUnitTest
> Task :feature:pairing:generateDebugUnitTestConfig
> Task :feature:pairing:compileDebugUnitTestJavaWithJavac NO-SOURCE
> Task :feature:pairing:hiltCollectClassesDebugUnitTest UP-TO-DATE
> Task :feature:pairing:hiltAggregateDepsDebugUnitTest FROM-CACHE
> Task :feature:pairing:hiltJavaCompileDebugUnitTest NO-SOURCE
> Task :feature:pairing:transformDebugUnitTestClassesWithAsm FROM-CACHE
> Task :feature:files:testDebugUnitTest
```
</details>

### Local CI PASS — `99e6a14750` (99e6a147)

- Commit `99e6a147506a89abb4f1c2139d85a77f11f982c4` · tree `f527a187b9976dd94208e87cb0cfde15fb7699ed` · Android: incremental Gradle/Kotlin/KSP caching; release.sh picks JDK 17 and reads the new apksigner signer format
- Ran 2026-12-05T15:34:16-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 3m00s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/99e6a14750-20261205-153115`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 2m58s | BUILD SUCCESSFUL in 2m 58s |

### Local CI PASS — `4f41a670f7` (4f41a670f7e54d1ef7403332daac1448f0b7db54)

- Commit `4f41a670f7e54d1ef7403332daac1448f0b7db54` · tree `5a4e239aff79b4b7487db1c98519d7f1610e3f04` · bento-release: recreate logs/ when a stale build was discarded after the runner started
- Ran 2026-12-05T15:58:06-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 3s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/4f41a670f7-20261205-155803`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| release | unittest | PASS | 3s | Ran 58 tests in 1.912s |
| release | version-check | PASS | 0s |  |

### Local CI FAIL — `824f29c50d` (824f29c5)

- Commit `824f29c50d6a687cf0b447b99b7d8d7cc7d98a4b` · tree `cd7e56b8d3c25cf6c1b2901cb5c2cea28a031ce4` · First launch: never wait on Telegram without a session; the gate retries, times out and explains instead of hanging or skipping setup
- Ran 2026-12-05T16:34:41-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 37s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/824f29c50d-20261205-163403`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend-smoke | uv-sync | PASS | 1s |  |
| backend-smoke | pytest | PASS | 9s | 9 passed, 1 warning in 7.41s |
| web | npm-ci | PASS | 3s |  |
| web | vitest | FAIL | 16s | exit 1; Tests 10 failed / 386 passed (396) |
| web | build | SKIP | 0s | earlier step failed |
| desktop | npm-ci | PASS | 5s |  |
| desktop | vitest | FAIL | 3s | exit 1; Tests 1 failed / 345 passed (346) |
| desktop | tsc-main | SKIP | 0s | earlier step failed |

<details><summary>Failure tails</summary>

`web--vitest.log`
```
        >
          Abriendo Bento…
        </span>
      </div>
    </div>
  </div>
</body>
 ❯ waitForWrapper node_modules/@testing-library/dom/dist/wait-for.js:163:27
 ❯ node_modules/@testing-library/dom/dist/query-helpers.js:86:33
 ❯ src/test/e2e/release-routes.test.tsx:33:25
     31|     const { rerender } = render(<App />);
     32| 
     33|     expect(await screen.findByRole("button", { name: "Subir archivos" …
       |                         ^
     34| 
     35|     window.history.pushState({}, "", "/photos");

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[10/10]⎯


 Test Files  2 failed | 49 passed (51)
      Tests  10 failed | 386 passed (396)
   Start at  16:34:18
   Duration  15.42s (transform 8.34s, setup 6.19s, collect 30.79s, tests 57.92s, environment 37.07s, prepare 7.19s)

```
`desktop--vitest.log`
```
+     }, 15_000);
+     child.once("error", (error) => { clearTimeout(timeout); reject(error); });
+     child.once("exit", (code) => { clearTimeout(timeout); resolveExit(code ?? 1); });
+   });
+   if (exitCode !== 0) throw new Error(`llama-server --version exited with ${exitCode}: ${output.slice(-2000)}`);
+   if (!output.includes(pin.buildNumber)) throw new Error(`llama-server does not report build ${pin.buildNumber}: ${output.slice(-2000)}`);
+ }
+

 ❯ tests/packaging.test.ts:71:19
     69|     expect(smoke).toContain("BENTO_DESKTOP_SMOKE");
     70|     expect(smoke).toContain("XDG_CONFIG_HOME");
     71|     expect(smoke).toContain("45_000");
       |                   ^
     72|     expect(smoke).toContain('child.kill("SIGKILL")');
     73|     expect(smoke).toMatch(/electron\\\/default_app\|localhost:5173\|ER…

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/1]⎯


 Test Files  1 failed | 27 passed (28)
      Tests  1 failed | 345 passed (346)
   Start at  16:34:39
   Duration  2.50s (transform 2.50s, setup 0ms, collect 5.92s, tests 4.56s, environment 8ms, prepare 3.16s)

```
</details>

### Local CI PASS — `11cb9cd884` (11cb9cd8)

- Commit `11cb9cd88482a68ed1f05498fcbe227e484fc576` · tree `9d90434ef4c5a048cd1d60ec98fdc93cf1526557` · Tests: route smokes start from a profile that already reached the library; packaged smoke timeout 75 s
- Ran 2026-12-05T16:36:09-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 35s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/11cb9cd884-20261205-163533`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| web | npm-ci | PASS | 2s |  |
| web | vitest | PASS | 12s | Tests 396 passed (396) |
| web | build | PASS | 10s |  |
| desktop | npm-ci | PASS | 6s |  |
| desktop | vitest | PASS | 3s | Tests 346 passed (346) |
| desktop | tsc-main | PASS | 2s |  |

### Local CI PASS — `3044bb6085` (fix/android-backup-worker)

- Commit `3044bb608560694287d1da36b079130290ab243e` · tree `1ca89013ab48e57c0966908d4c4b0f6d53029000` · Android: ship the model manifest, one Telegram client per event loop, embed Telegram credentials in release APKs
- Ran 2026-12-05T20:27:40-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 4m08s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/3044bb6085-20261205-202331`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 4m04s | 2312 passed, 3 skipped, 13 deselected, 5 warnings in 239.90s (0:03:59) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.745s |
| release | version-check | PASS | 0s |  |

### Local CI FAIL — `a703b9358f` (fix/backup-progress)

- Commit `a703b9358fee275d9395534d720e4f11e328a99f` · tree `d8abfcd5b56a59143d5a7c2393f04d91455e516c` · Backup: real byte progress, faster uploads, and say when the engine keeps stopping
- Ran 2026-12-05T20:55:17-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 4m53s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/a703b9358f-20261205-205023`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 4m03s | 2322 passed, 3 skipped, 13 deselected, 5 warnings in 239.07s (0:03:59) |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 12s | Tests 396 passed (396) |
| web | build | PASS | 11s |  |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 21s | exit 1; BUILD FAILED in 20s |

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :core:background:ktlintTestSourceSetCheck FROM-CACHE
> Task :core:background:runKtlintCheckOverMainSourceSet

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/wt/a703b9358f-20261205-205023/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':core:api:checkOpenApiDrift' (registered by plugin 'bento.openapi').
> core/api/openapi.json is stale versus apps/api. Run ./gradlew :core:api:updateOpenApiSnapshot and commit the result.

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 20s
28 actionable tasks: 10 executed, 18 from cache
```
</details>

### Local CI FAIL — `bf0cab6c4a` (fix/backup-progress)

- Commit `bf0cab6c4a9281b5ed272a80a53eee65ad7ee6f8` · tree `3cddd519684ce296697a67451cc2b1931e36810d` · Android: keep the user-initiated transfer up while visible with an unexplained backlog; refresh OpenAPI snapshot
- Ran 2026-12-05T20:56:16-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 32s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/bf0cab6c4a-20261205-205543`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 30s | exit 1; BUILD FAILED in 29s |

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :feature:files:detekt
> Task :feature:photos:detekt

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/wt/bf0cab6c4a-20261205-205543/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':feature:onboarding:detekt'.
> Analysis failed with 1 issues.

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 29s
183 actionable tasks: 39 executed, 144 from cache
```
</details>

### Local CI FAIL — `903d8ac230` (fix/backup-progress)

- Commit `903d8ac230184a29889c54c5dd2522b91c79fc6f` · tree `cfb2758416ec8b74026fea51a7e61857e593d890` · Android: split PhoneStep country row (detekt LongMethod)
- Ran 2026-12-05T21:01:02-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 4m31s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/903d8ac230-20261205-205630`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 4m29s | exit 1; BUILD FAILED in 4m 28s; 55 tests completed, 1 failed |

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
Execution failed for task ':feature:onboarding:testDebugUnitTest'.
> There were failing tests. See the report at: file:///home/jc/.cache/bento-local-ci/wt/903d8ac230-20261205-205630/apps/android/feature/onboarding/build/reports/tests/testDebugUnitTest/index.html

* Try:
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
==============================================================================

2: Task failed with an exception.
-----------
* What went wrong:
Execution failed for task ':feature:pairing:testDebugUnitTest'.
> There were failing tests. See the report at: file:///home/jc/.cache/bento-local-ci/wt/903d8ac230-20261205-205630/apps/android/feature/pairing/build/reports/tests/testDebugUnitTest/index.html

* Try:
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
==============================================================================

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 4m 28s
919 actionable tasks: 473 executed, 446 from cache
```
</details>

### Local CI PASS — `ce154ba767` (fix/backup-progress)

- Commit `ce154ba76761a062f7b8f409ded4f65ac53a3e2a` · tree `d425a4e410fe1c258880dda8e635670161b86d1d` · Android: re-record onboarding/pairing goldens for the phone-first sign-in
- Ran 2026-12-05T21:07:37-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 3m49s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/ce154ba767-20261205-210347`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 1s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 3m48s | BUILD SUCCESSFUL in 3m 47s |

### Local CI FAIL — `f93de9ca1e` (fix/battery-saver)

- Commit `f93de9ca1e828e61aac700610976045398f4562d` · tree `33b84bf972cf8ab7893c1d5212e9695c36f67ad7` · Backup keeps going in battery saver; battery saver only defers OCR/embeddings off the charger
- Ran 2026-12-05T21:43:42-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 7m19s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/f93de9ca1e-20261205-213622`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 0s |  |
| backend | pytest | PASS | 4m05s | 2322 passed, 3 skipped, 13 deselected, 5 warnings in 240.02s (0:04:00) |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 3m12s | exit 1; BUILD FAILED in 3m 12s; 72 tests completed, 1 failed |

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```

> Task :feature:settings:testDebugUnitTest FAILED
> Task :feature:settings:finalizeTestRoborazziDebug
> Task :feature:viewer:testDebugUnitTest
> Task :feature:viewer:finalizeTestRoborazziDebug

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/wt/f93de9ca1e-20261205-213622/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':feature:settings:testDebugUnitTest'.
> There were failing tests. See the report at: file:///home/jc/.cache/bento-local-ci/wt/f93de9ca1e-20261205-213622/apps/android/feature/settings/build/reports/tests/testDebugUnitTest/index.html

* Try:
> Run with --scan to get full insights from a Build Scan (powered by Develocity).

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 3m 12s
1085 actionable tasks: 478 executed, 607 from cache
```
</details>

### Local CI PASS — `b022ddcd2b` (fix/battery-saver)

- Commit `b022ddcd2b387ce984a109be46efe962c6f0be40` · tree `a3ed9eb055c3d32f78349955f39617ec217c6113` · Re-record backup-off-denied goldens for the new battery note
- Ran 2026-12-05T21:48:33-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 3m06s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/b022ddcd2b-20261205-214527`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 3m04s | BUILD SUCCESSFUL in 3m 2s |

### Local CI PASS — `574a80ddb4` (fix/transfer-notification)

- Commit `574a80ddb4d11fc65d29e5476c5291e87df0e273` · tree `eeb51aea0e37d6f84f6c3a4bebc388a54856502e` · Transfer notification follows real upload progress over the whole backup batch
- Ran 2026-12-05T21:53:30-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 4m06s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/574a80ddb4-20261205-214923`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 4m05s | 2324 passed, 3 skipped, 13 deselected, 5 warnings in 241.02s (0:04:01) |

### Local CI PASS — `340c9dc964` (fix/live-upload-bytes)

- Commit `340c9dc9646471cf62077be0766bf18a2f7269be` · tree `6d7dcfe8169397a2965a0fea9cb2f50f7c0c6da1` · Live in-flight upload bytes for activity/notification; ETA tolerates small dips
- Ran 2026-12-05T22:11:51-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 8m30s
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `dac376919d`
- Logs: `/home/jc/.cache/bento-local-ci/runs/340c9dc964-20261205-220320`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 4m01s | 2325 passed, 3 skipped, 13 deselected, 5 warnings in 237.12s (0:03:57) |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 4m26s | BUILD SUCCESSFUL in 4m 25s |

### Local CI PASS — `5b9a903575` (ci/faster-local-ci)

- Commit `5b9a90357591e323e3367cf8fea1462e1416c3ce` · tree `275716453d2f70147353fa5fe4b38e2e5d8da04f` · Web: wait for the onAdded effect in the host pairing test (flaky under load)
- Ran 2026-12-05T22:26:45-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 1m55s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/5b9a903575-20261205-222450`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 2s |  |
| backend | pytest | PASS | 1m49s | 2325 passed, 3 skipped, 13 warnings in 106.96s (0:01:46) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.702s |
| release | version-check | PASS | 0s |  |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 17s | Tests 396 passed (396) |
| web | build | PASS | 16s |  |
| desktop | npm-ci | PASS | 9s |  |
| desktop | vitest | PASS | 9s | Tests 347 passed (347) |
| desktop | tsc-main | PASS | 4s |  |
| site | test | PASS | 1s | node --test: 97 pass, 0 fail |
| relay | npm-ci | PASS | 4s |  |
| relay | typecheck | PASS | 3s |  |
| relay | vitest | PASS | 4s | Tests 74 passed (74) |
| android-fast | generators | PASS | 5s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 48s | BUILD SUCCESSFUL in 47s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

### Local CI PASS — `0e79642ca8` (HEAD)

- Commit `0e79642ca80bfe2cd3f94b03dda239ff89e049a8` · tree `59956e52821639b8855bbec390ae922f6dc38181` · Cap staged backup copies by free space; one uploaded/total counter; idempotent Telegram part sends
- Ran 2026-12-05T22:58:58-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 3m22s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/0e79642ca8-20261205-225536`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 2m26s | 2335 passed, 3 skipped, 11 warnings in 144.17s (0:02:24) |
| release | unittest | PASS | 3s | Ran 58 tests in 3.065s |
| release | version-check | PASS | 1s |  |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 16s | Tests 396 passed (396) |
| web | build | PASS | 17s |  |
| desktop | npm-ci | PASS | 8s |  |
| desktop | vitest | PASS | 7s | Tests 347 passed (347) |
| desktop | tsc-main | PASS | 4s |  |
| android-fast | generators | PASS | 5s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 3m12s | BUILD SUCCESSFUL in 3m 11s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

### Local CI PASS — `d0802ce0af` (HEAD)

- Commit `d0802ce0af939471ebf3f45904832c5910debc79` · tree `36f2fd292d58bdb01525506060871b44275271ad` · Part lookup reads recent history once (no messages.search); record which request a long flood wait came from
- Ran 2026-12-05T23:21:58-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 4m12s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/d0802ce0af-20261205-231746`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 1m22s | 2335 passed, 3 skipped, 11 warnings in 81.10s (0:01:21) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.742s |
| release | version-check | PASS | 0s |  |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 2m40s | BUILD SUCCESSFUL in 2m 39s |

> WARN python: started with only 2918 MB MemAvailable (other lanes done)
> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)
> WARN android: started with only 3530 MB MemAvailable (other lanes done)

### Local CI FAIL — `c6fad13b01` (feat/peer-indexing-and-backup-ui)

- Commit `c6fad13b014a9c54d2972428a20fb91c5c6bf96b` · tree `a85cc31105bd32664e3f18d87ac26cf96dd53b89` · Peer indexing: OCR/embeddings follow photos synced from other devices without re-downloading checked ones (migration 0012)
- Ran 2026-12-05T23:41:57-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 1m46s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/c6fad13b01-20261205-234010`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | FAIL | 1m41s | exit 1; 1 failed, 2427 passed, 3 skipped, 13 warnings in 98.52s (0:01:38) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.677s |
| release | version-check | PASS | 0s |  |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 15s | Tests 400 passed (400) |
| web | build | PASS | 16s |  |
| desktop | npm-ci | PASS | 6s |  |
| desktop | vitest | PASS | 5s | Tests 347 passed (347) |
| desktop | tsc-main | PASS | 3s |  |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 36s | exit 1; BUILD FAILED in 36s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/android-slot/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':core:data:ktlintMainSourceSetCheck' (registered by plugin 'org.jlleitschuh.gradle.ktlint').
> A failure occurred while executing org.jlleitschuh.gradle.ktlint.worker.ConsoleReportWorkAction
   > KtLint found code style violations. Please see the following reports:
     - /home/jc/.cache/bento-local-ci/android-slot/apps/android/core/data/build/reports/ktlint/ktlintMainSourceSetCheck/ktlintMainSourceSetCheck.txt

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 36s
41 actionable tasks: 8 executed, 33 up-to-date
```
`backend--pytest.log`
```
tests/conftest.py:14
  /home/jc/.cache/bento-local-ci/wt/c6fad13b01-20261205-234010/apps/api/tests/conftest.py:14: StarletteDeprecationWarning: Using `httpx` with `starlette.testclient` is deprecated; install `httpx2` instead.
    from starlette.testclient import TestClient

tests/unit/test_desktop_launcher.py::test_desktop_api_startup_failure_announces_nothing_and_fails_the_process
tests/cli/test_cli_drive_integration.py::test_mkdir_p_is_idempotent_and_reuses_folders
tests/cli/test_cli_drive_integration.py::test_ambiguous_names_need_ids
  /home/jc/.cache/bento-local-ci/wt/c6fad13b01-20261205-234010/apps/api/.venv/lib/python3.13/site-packages/websockets/legacy/__init__.py:6: DeprecationWarning: websockets.legacy is deprecated; see https://websockets.readthedocs.io/en/stable/howto/upgrade.html for upgrade instructions
    warnings.warn(  # deprecated in 14.0 - 2024-11-09

tests/unit/test_desktop_launcher.py::test_desktop_api_startup_failure_announces_nothing_and_fails_the_process
tests/cli/test_cli_drive_integration.py::test_mkdir_p_is_idempotent_and_reuses_folders
tests/cli/test_cli_drive_integration.py::test_ambiguous_names_need_ids
  /home/jc/.cache/bento-local-ci/wt/c6fad13b01-20261205-234010/apps/api/.venv/lib/python3.13/site-packages/uvicorn/protocols/websockets/websockets_impl.py:17: DeprecationWarning: websockets.server.WebSocketServerProtocol is deprecated
    from websockets.server import WebSocketServerProtocol

tests/integration/search/test_composite_search.py::test_date_type_folder_filters_and_facets
tests/integration/search/test_composite_search.py::test_date_type_folder_filters_and_facets
  /home/jc/.cache/bento-local-ci/wt/c6fad13b01-20261205-234010/apps/api/.venv/lib/python3.13/site-packages/sqlalchemy/engine/default.py:952: DeprecationWarning: The default datetime adapter is deprecated as of Python 3.12; see the sqlite3 documentation for suggested replacement recipes
    cursor.execute(statement, parameters)

-- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html
=========================== short test summary info ============================
FAILED tests/unit/android/test_engine_logging.py::test_install_routes_logging_and_stdout_to_a_redacted_file - AssertionError: assert 'token is <redacted>' in '2026-12-05 23:41:11,072 INFO stdout printed <redacted>\n'
1 failed, 2427 passed, 3 skipped, 13 warnings in 98.52s (0:01:38)
```
</details>

### Local CI FAIL — `d2b867919d` (feat/peer-indexing-and-backup-ui)

- Commit `d2b867919d46166a4b9edc27a2f326439d4820f6` · tree `a2aacdac9e926b9c36fa88d51085636d96bd4d8e` · Android: ktlint line length in backup progress
- Ran 2026-12-05T23:44:19-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 1m50s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/d2b867919d-20261205-234228`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 0s |  |
| backend | pytest | FAIL | 1m45s | exit 1; 1 failed, 2427 passed, 3 skipped, 13 warnings in 103.35s (0:01:43) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.675s |
| release | version-check | PASS | 1s |  |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 15s | Tests 400 passed (400) |
| web | build | PASS | 12s |  |
| desktop | npm-ci | PASS | 5s |  |
| desktop | vitest | PASS | 4s | Tests 347 passed (347) |
| desktop | tsc-main | PASS | 2s |  |
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 36s | exit 1; BUILD FAILED in 35s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.
==============================================================================

2: Task failed with an exception.
-----------
* What went wrong:
Execution failed for task ':core:data:detekt'.
> Analysis failed with 1 issues.

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.
==============================================================================

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 35s
171 actionable tasks: 14 executed, 157 up-to-date
```
`backend--pytest.log`
```
tests/conftest.py:14
  /home/jc/.cache/bento-local-ci/wt/d2b867919d-20261205-234228/apps/api/tests/conftest.py:14: StarletteDeprecationWarning: Using `httpx` with `starlette.testclient` is deprecated; install `httpx2` instead.
    from starlette.testclient import TestClient

tests/unit/test_desktop_launcher.py::test_desktop_api_startup_failure_announces_nothing_and_fails_the_process
tests/cli/test_cli_drive_integration.py::test_mkdir_p_is_idempotent_and_reuses_folders
tests/cli/test_cli_drive_integration.py::test_status_and_human_ls_in_spanish
  /home/jc/.cache/bento-local-ci/wt/d2b867919d-20261205-234228/apps/api/.venv/lib/python3.13/site-packages/websockets/legacy/__init__.py:6: DeprecationWarning: websockets.legacy is deprecated; see https://websockets.readthedocs.io/en/stable/howto/upgrade.html for upgrade instructions
    warnings.warn(  # deprecated in 14.0 - 2024-11-09

tests/unit/test_desktop_launcher.py::test_desktop_api_startup_failure_announces_nothing_and_fails_the_process
tests/cli/test_cli_drive_integration.py::test_mkdir_p_is_idempotent_and_reuses_folders
tests/cli/test_cli_drive_integration.py::test_status_and_human_ls_in_spanish
  /home/jc/.cache/bento-local-ci/wt/d2b867919d-20261205-234228/apps/api/.venv/lib/python3.13/site-packages/uvicorn/protocols/websockets/websockets_impl.py:17: DeprecationWarning: websockets.server.WebSocketServerProtocol is deprecated
    from websockets.server import WebSocketServerProtocol

tests/integration/search/test_composite_search.py::test_date_type_folder_filters_and_facets
tests/integration/search/test_composite_search.py::test_date_type_folder_filters_and_facets
  /home/jc/.cache/bento-local-ci/wt/d2b867919d-20261205-234228/apps/api/.venv/lib/python3.13/site-packages/sqlalchemy/engine/default.py:952: DeprecationWarning: The default datetime adapter is deprecated as of Python 3.12; see the sqlite3 documentation for suggested replacement recipes
    cursor.execute(statement, parameters)

-- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html
=========================== short test summary info ============================
FAILED tests/unit/android/test_engine_logging.py::test_install_routes_logging_and_stdout_to_a_redacted_file - AssertionError: assert 'token is <redacted>' in '2026-12-05 23:43:21,566 INFO stdout printed <redacted>\n'
1 failed, 2427 passed, 3 skipped, 13 warnings in 103.35s (0:01:43)
```
</details>

### Local CI FAIL — `928e9b5d7d` (feat/peer-indexing-and-backup-ui)

- Commit `928e9b5d7d8e3daf3294294e73406540154c8a31` · tree `6d24c8331b45acc75e9306f4f3db99f1240a6295` · Fix ktlint in Photos progress; keep the redaction test independent of Alembic's logger config
- Ran 2026-12-05T23:46:48-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 1m53s · parallel lanes · pytest -n 4
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/928e9b5d7d-20261205-234455`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| backend | uv-sync | PASS | 1s |  |
| backend | pytest | PASS | 1m48s | 2428 passed, 3 skipped, 11 warnings in 106.47s (0:01:46) |
| release | unittest | PASS | 2s | Ran 58 tests in 1.653s |
| release | version-check | PASS | 0s |  |
| web | npm-ci | PASS | 3s |  |
| web | vitest | PASS | 19s | Tests 400 passed (400) |
| web | build | PASS | 19s |  |
| desktop | npm-ci | PASS | 8s |  |
| desktop | vitest | PASS | 9s | Tests 347 passed (347) |
| desktop | tsc-main | PASS | 3s |  |
| android-fast | generators | PASS | 4s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 51s | exit 1; BUILD FAILED in 49s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :core:designsystem:detekt
> Task :feature:photos:runKtlintCheckOverMainSourceSet

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/android-slot/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':core:data:detekt'.
> Analysis failed with 1 issues.

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 49s
171 actionable tasks: 6 executed, 165 up-to-date
```
</details>

### Local CI FAIL — `ae57a5b6b5` (feat/peer-indexing-and-backup-ui)

- Commit `ae57a5b6b5fd146ccf89b814936211c7ae5238f4` · tree `f79f56e7701adb00a64483aaf56caedc8db41b63` · Android: split backupLiveProgress (detekt complexity)
- Ran 2026-12-05T23:47:37-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 28s · parallel lanes
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/ae57a5b6b5-20261205-234708`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 1s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 22s | exit 1; BUILD FAILED in 22s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :core:data:ktlintMainSourceSetCheck UP-TO-DATE
> Task :feature:photos:detekt

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/android-slot/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':feature:activity:detekt'.
> Analysis failed with 1 issues.

* Try:
> Run with --stacktrace option to get the stack trace.
> Run with --info or --debug option to get more log output.
> Run with --scan to get full insights from a Build Scan (powered by Develocity).
> Get more help at https://help.gradle.org.

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 22s
183 actionable tasks: 8 executed, 175 up-to-date
```
</details>

### Local CI FAIL — `b8e93f2824` (feat/peer-indexing-and-backup-ui)

- Commit `b8e93f2824c004e1e1c967b8c57620c91c5528dc` · tree `34fe7276eb5a37147db89ba9efe07a29fedf060a` · Android: split avatar status (detekt complexity)
- Ran 2026-12-05T23:50:49-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 2m25s · parallel lanes
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/b8e93f2824-20261205-234824`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | FAIL | 2m19s | exit 1; BUILD FAILED in 2m 18s; 22 tests completed, 2 failed |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)
> WARN android: started with only 4238 MB MemAvailable (other lanes done)

<details><summary>Failure tails</summary>

`android-fast--gradle.log`
```
> Task :feature:activity:finalizeTestRoborazziDebug
> Task :app:testDebugUnitTest
> Task :app:finalizeTestRoborazziDebug
> Task :feature:devices:testDebugUnitTest
> Task :feature:devices:finalizeTestRoborazziDebug

[Incubating] Problems report is available at: file:///home/jc/.cache/bento-local-ci/android-slot/apps/android/build/reports/problems/problems-report.html

FAILURE: Build failed with an exception.

* What went wrong:
Execution failed for task ':feature:activity:testDebugUnitTest'.
> There were failing tests. See the report at: file:///home/jc/.cache/bento-local-ci/android-slot/apps/android/feature/activity/build/reports/tests/testDebugUnitTest/index.html

* Try:
> Run with --scan to get full insights from a Build Scan (powered by Develocity).

Deprecated Gradle features were used in this build, making it incompatible with Gradle 10.

You can use '--warning-mode all' to show the individual deprecation warnings and determine if they come from your own scripts or plugins.

For more on this, please refer to https://docs.gradle.org/9.9.2/userguide/command_line_interface.html#sec:command_line_warnings in the Gradle documentation.

BUILD FAILED in 2m 18s
843 actionable tasks: 195 executed, 5 from cache, 643 up-to-date
```
</details>

### Local CI PASS — `1a4cd2b63d` (feat/peer-indexing-and-backup-ui)

- Commit `1a4cd2b63d15bbac9021a0806511223ce3214919` · tree `2f7e3ebb06777f751803099740a69a918fdbf9b8` · Re-record activity sheet goldens for the accent backup row
- Ran 2026-12-05T23:54:17-05:00 on Linux 7.3.6-11-omarchy (16 CPU, 15 GB RAM) · total 2m47s · parallel lanes
- Toolchain: uv 0.12.5 · node v24.22.3 · java 17.0.20.1 · script `2784bd633f`
- Logs: `/home/jc/.cache/bento-local-ci/runs/1a4cd2b63d-20261205-235129`

| Component | Step | Result | Time | Detail |
|---|---|---|---|---|
| android-fast | generators | PASS | 2s | node --test: 12 pass, 0 fail |
| android-fast | gradle | PASS | 2m41s | BUILD SUCCESSFUL in 2m 40s |

> android: reusable slot /home/jc/.cache/bento-local-ci/android-slot (incremental Gradle; --fresh-android for a cold build)
