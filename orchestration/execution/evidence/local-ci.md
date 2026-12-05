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
