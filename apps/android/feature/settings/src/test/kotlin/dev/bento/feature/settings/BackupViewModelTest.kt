package dev.bento.feature.settings

import dev.bento.api.BentoJson
import dev.bento.designsystem.component.SpaceBackupAnswer
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Permission states, policy toggles reflected in backend settings, and the free-up-space flow. */
@RunWith(RobolectricTestRunner::class)
class BackupViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val api = SettingsFixtures.api()
    private val media = FakePhoneMedia()
    private val local = LocalSettings(FakePrefsStore())

    private fun vm() = BackupViewModel(
        SettingsFixtures.backup(api),
        SettingsFixtures.phoneSettings(api),
        media,
        local,
        { SettingsFixtures.NOW },
        main.dispatcher
    )

    private fun TestScope.effects(vm: BackupViewModel): MutableList<BackupEffect> {
        val out = mutableListOf<BackupEffect>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { vm.effects.collect { out += it } }
        return out
    }

    private fun noSources() = api.on("GET /api/backup/sources") { """{"items":[]}""" }

    @Test
    fun grantedOpensTheChooserWithOnlyTheCameraAndBacksItUp() = runTest(main.dispatcher) {
        noSources()
        media.access = MediaAccess.Full
        api.on("POST /api/backup/sources") { call ->
            api.on("GET /api/backup/sources") {
                """{"items":[${SettingsFixtures.source("s_cam", "b_cam", pending = 3)}]}"""
            }
            assertTrue("b_cam" in call.body!!)
            SettingsFixtures.source("s_cam", "b_cam")
        }
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        assertFalse(vm.state.value.configuredOn)
        vm.turnOn()
        advanceUntilIdle()
        val draft = vm.state.value.chooser!!
        val rows = vm.state.value.buckets
        // D3: only the camera is preselected; Capturas de pantalla and WhatsApp are listed but off.
        assertEquals(listOf("b_cam"), rows.filter { draft.on(it) }.map { it.key })
        assertEquals(ChooserSummary(120, 240_000_000, 1), BackupChooser.summary(rows, draft))
        vm.applyChooser()
        advanceUntilIdle()
        val bodies = api.calls.filter { it.method == "POST" && it.path == "/api/backup/sources" }.map { it.body!! }
        assertEquals(1, bodies.size)
        assertTrue("\"kind\":\"media_store\"" in bodies.single())
        assertEquals(0, api.count("PATCH /api/backup/policy")) // camera_auto already on
        assertEquals(1, media.transfers)
        assertTrue(BackupEffect.Finished in effects)
        assertNull(vm.state.value.chooser)
        assertTrue(vm.state.value.configuredOn)
        assertEquals(true to 1, media.mirrors.last())
    }

    @Test
    fun aCameraFolderAddedByTheEngineMeanwhileStillFinishesTheChooser() = runTest(main.dispatcher) {
        noSources()
        media.access = MediaAccess.Full
        // `camera_auto`: the engine added the camera folder while the chooser was open, so the `Add` is a duplicate.
        api.on("POST /api/backup/sources") {
            api.on("GET /api/backup/sources") { """{"items":[${SettingsFixtures.source("s_cam", "b_cam")}]}""" }
            throw dev.bento.api.ApiErrors.from(
                400,
                """{"error":{"code":"backup_source_invalid","message":"x","details":{"reason":"duplicate"}}}"""
            )
        }
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        vm.turnOn()
        advanceUntilIdle()
        vm.applyChooser()
        advanceUntilIdle()
        assertEquals(1, api.count("POST /api/backup/sources"))
        assertEquals(0, api.count("PATCH /api/backup/sources/s_cam"))
        assertFalse(vm.state.value.failed)
        assertNull(vm.state.value.chooser)
        assertTrue(BackupEffect.Finished in effects)
        assertEquals(1, media.transfers)
    }

    @Test
    fun aFailedApplyThatStillDiffersStaysFailed() = runTest(main.dispatcher) {
        noSources()
        media.access = MediaAccess.Full
        api.fail("POST /api/backup/sources", 400, "backup_source_invalid")
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        vm.turnOn()
        advanceUntilIdle()
        vm.applyChooser()
        advanceUntilIdle()
        assertEquals(1, api.count("POST /api/backup/sources")) // same plan on the fresh folders: no blind retry
        assertTrue(vm.state.value.failed)
        assertTrue(vm.state.value.chooser != null)
        assertFalse(BackupEffect.Finished in effects)
    }

    @Test
    fun emptyCameraRollStoresTheCameraIntent() = runTest(main.dispatcher) {
        noSources()
        media.access = MediaAccess.Full
        api.on("GET /api/backup/suggestions") {
            """{"items":[${SettingsFixtures.suggestion(null, "Cámara", "camera", 0)},
            ${SettingsFixtures.suggestion("b_wa", "WhatsApp Images", "messaging", 300)}]}"""
        }
        api.on("GET /api/backup/policy") { SettingsFixtures.policy(cameraAuto = false) }
        api.on("PATCH /api/backup/policy") { SettingsFixtures.policy(cameraAuto = true) }
        api.on("GET /api/backup/status") { SettingsFixtures.status() }
        val vm = vm()
        advanceUntilIdle()
        vm.turnOn()
        advanceUntilIdle()
        val placeholder = vm.state.value.buckets.single { it.placeholder }
        assertTrue(vm.state.value.chooser!!.on(placeholder))
        api.on("GET /api/backup/policy") { SettingsFixtures.policy(cameraAuto = true) }
        vm.applyChooser()
        advanceUntilIdle()
        assertEquals(0, api.count("POST /api/backup/sources"))
        assertTrue(
            api.calls.single {
                it.method == "PATCH" && it.path == "/api/backup/policy"
            }.body!!.contains("\"camera_auto\":true")
        )
        assertEquals(0, media.transfers) // nothing to upload yet: the first photo starts it
        assertTrue(vm.state.value.configuredOn)
        assertEquals(true to 1, media.mirrors.last()) // the worker keeps watching for the first camera folder
    }

    @Test
    fun largeFolderAsksWhereToStartAndTurningOffConfirms() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("GET /api/backup/suggestions") {
            """{"items":[${SettingsFixtures.suggestion("b_cam", "Cámara", "camera", 120)},
            ${SettingsFixtures.suggestion("b_wa", "WhatsApp Images", "messaging", 6104)}]}"""
        }
        api.on("POST /api/backup/sources") { SettingsFixtures.source("s_wa", "b_wa", kind = "messaging") }
        api.on("PATCH /api/backup/sources/s_cam") { SettingsFixtures.source("s_cam", "b_cam", enabled = false) }
        api.on("PATCH /api/backup/policy") { SettingsFixtures.policy(cameraAuto = false) }
        val vm = vm()
        advanceUntilIdle()
        vm.openChooser()
        advanceUntilIdle()
        val wa = vm.state.value.row("b_wa")!!
        val cam = vm.state.value.row("b_cam")!!
        vm.chooserToggle(wa, true)
        assertEquals("b_wa", vm.state.value.askSince)
        assertFalse(vm.state.value.chooser!!.on(wa))
        vm.answerSince(BackupSince.NewFromToday)
        assertTrue(vm.state.value.chooser!!.on(wa))
        // "Solo lo nuevo desde hoy" adds nothing to the summary yet.
        assertEquals(120, BackupChooser.summary(vm.state.value.buckets, vm.state.value.chooser!!).count)
        vm.chooserToggle(cam, false)
        assertEquals("b_cam", vm.state.value.confirmOff)
        assertTrue(vm.state.value.chooser!!.on(cam))
        vm.confirmFolderOff()
        assertFalse(vm.state.value.chooser!!.on(cam))
        vm.applyChooser()
        advanceUntilIdle()
        val add = api.calls.single { it.method == "POST" && it.path == "/api/backup/sources" }.body!!
        assertTrue(add.contains("\"since_ms\":${BackupChooser.todayStart(SettingsFixtures.NOW)}"))
        assertTrue(api.calls.single { it.path == "/api/backup/sources/s_cam" }.body!!.contains("\"enabled\":false"))
        assertTrue(
            api.calls.single {
                it.method == "PATCH" && it.path == "/api/backup/policy"
            }.body!!.contains("\"camera_auto\":false")
        )
    }

    @Test
    fun reviewingNewFoldersOpensTheChooserAndAcknowledges() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("GET /api/backup/suggestions") {
            """{"items":[${SettingsFixtures.suggestion("b_cam", "Cámara", "camera", 120)},
            ${SettingsFixtures.suggestion("b_snap", "Snapseed", "apps", 12, isNew = true)}]}"""
        }
        api.on("POST /api/backup/suggestions/ack") { """{"acknowledged":2}""" }
        val vm = vm()
        advanceUntilIdle()
        assertEquals(listOf("Snapseed"), vm.state.value.newFolders.map { it.name })
        vm.reviewNewFolders()
        advanceUntilIdle()
        assertEquals(1, api.count("POST /api/backup/suggestions/ack"))
        val draft = vm.state.value.chooser!!
        assertEquals(setOf("b_snap"), draft.highlight)
        assertFalse(draft.on(vm.state.value.row("b_snap")!!)) // never auto-enabled
    }

    @Test
    fun everyLoadWritesTheWorkerMirror() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        vm()
        advanceUntilIdle()
        assertEquals(true to 1, media.mirrors.last())
    }

    @Test
    fun deniedShowsRationaleOnceThenKeepsBackupOff() = runTest(main.dispatcher) {
        noSources()
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        vm.turnOn()
        assertTrue(vm.state.value.showRationale)
        vm.rationaleAccepted()
        advanceUntilIdle()
        assertEquals(BackupEffect.RequestMedia(MediaPermissions.media()), effects.single())
        vm.onMediaResult(canAskAgain = true)
        advanceUntilIdle()
        assertTrue(vm.state.value.deniedThisSession)
        assertFalse(vm.state.value.permanentlyDenied)
        assertEquals(0, api.count("POST /api/backup/sources"))
        // Denied for good ("Don't allow" twice): the action opens the app's settings, never a third prompt.
        vm.onMediaResult(canAskAgain = false)
        vm.turnOn()
        advanceUntilIdle()
        assertEquals(BackupEffect.OpenAppSettings, effects.last())
        assertEquals(BackupHeader.Off, vm.state.value.header)
    }

    @Test
    fun aTapBeforeTheFirstRefreshUsesTheAccessAlreadyGiven() = runTest(main.dispatcher) {
        noSources()
        media.access = MediaAccess.Partial
        val vm = vm()
        assertEquals(MediaAccess.Denied, vm.state.value.access) // the refresh has not run yet
        vm.turnOn()
        assertFalse(vm.state.value.showRationale)
        assertEquals(MediaAccess.Partial, vm.state.value.access)
        assertEquals(12, vm.state.value.visibleCount)
        advanceUntilIdle()
        assertTrue(vm.state.value.chooser != null)
        assertFalse(vm.state.value.showRationale)
        assertEquals(0, media.accessEvents) // the first read is not a change
    }

    @Test
    fun foldersTappedBeforeTheResumeRefreshSeeTheRevokedAccess() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        val vm = vm()
        advanceUntilIdle()
        media.access = MediaAccess.Denied
        vm.refresh()
        vm.openFolders()
        assertTrue(vm.state.value.showRationale)
        advanceUntilIdle()
        assertNull(vm.state.value.chooser)
        assertTrue(vm.state.value.revoked)
        assertEquals(1, media.accessEvents) // told once, by the tap or by the refresh
    }

    @Test
    fun partialAccessIsRespectedAndExplained() = runTest(main.dispatcher) {
        media.access = MediaAccess.Partial
        media.visible = 12
        val vm = vm()
        advanceUntilIdle()
        assertEquals(MediaAccess.Partial, vm.state.value.access)
        assertEquals(12, vm.state.value.visibleCount)
        assertTrue(vm.state.value.configuredOn)
        assertFalse(vm.state.value.revoked)
    }

    @Test
    fun revokedLaterIsDetectedOnResumeAndToldToTheEngine() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        val vm = vm()
        advanceUntilIdle()
        assertFalse(vm.state.value.revoked)
        media.access = MediaAccess.Denied
        vm.refresh()
        advanceUntilIdle()
        assertTrue(vm.state.value.revoked)
        assertEquals(BackupHeader.NoAccess, vm.state.value.header)
        assertEquals(1, media.accessEvents)
    }

    @Test
    fun choosingTheSpaceTheFolderAlreadyHadIsSentToo() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("PATCH /api/backup/sources/s_cam") { SettingsFixtures.source("s_cam", "b_cam") }
        val vm = vm()
        advanceUntilIdle()
        val row = vm.state.value.buckets.first { it.sourceId == "s_cam" }
        assertEquals("personal", row.destination?.spaceId)
        val answer = vm.setDestination(row, "personal", everything = false)
        advanceUntilIdle()
        assertEquals("personal", (answer as SpaceBackupAnswer.Saved).folder.spaceId)
        // Alone in its request: the choice is what answers for the photos of an ended space.
        val sent = api.calls.filter { it.method == "PATCH" && it.path == "/api/backup/sources/s_cam" }
        assertEquals(listOf("""{"space_id":"personal"}"""), sent.map { it.body })
    }

    @Test
    fun whatTheFolderAlreadyHadGoesWithTheDestinationWhenAskedFor() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("PATCH /api/backup/sources/s_cam") { SettingsFixtures.source("s_cam", "b_cam", sinceMs = 0) }
        val vm = vm()
        advanceUntilIdle()
        vm.setDestination(vm.state.value.buckets.first { it.sourceId == "s_cam" }, "personal", everything = true)
        advanceUntilIdle()
        val sent = api.calls.single { it.method == "PATCH" && it.path == "/api/backup/sources/s_cam" }.body
        assertEquals(
            BentoJson.parseToJsonElement("""{"space_id":"personal","since_ms":0}"""),
            BentoJson.parseToJsonElement(sent.orEmpty())
        )
    }

    @Test
    fun aRefusedDestinationSaysWhyAndIsNotASettingsError() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.fail("PATCH /api/backup/sources/s_cam", 409, "space_not_ready")
        val vm = vm()
        advanceUntilIdle()
        val row = vm.state.value.buckets.first { it.sourceId == "s_cam" }
        val answer = vm.setDestination(row, "space_family", everything = false)
        advanceUntilIdle()
        assertEquals(SpaceBackupAnswer.Refused("space_not_ready"), answer)
        assertFalse(vm.state.value.saving)
        assertFalse(vm.state.value.failed)
    }

    @Test
    fun theWaitingPhotosAreCountedAgainBeforeAsking() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        val vm = vm()
        advanceUntilIdle()
        val row = vm.state.value.buckets.first { it.sourceId == "s_cam" }
        api.on("GET /api/backup/sources") {
            val source = SettingsFixtures.source("s_cam", "b_cam", endedFiles = 12, error = "space_ended")
            """{"items":[$source]}"""
        }
        val folder = vm.reloadDestination(row)!!
        assertEquals(12L, folder.endedFiles)
        assertEquals("space_ended", folder.error)
        api.fail("GET /api/backup/sources", 503, "storage_unavailable")
        assertNull(vm.reloadDestination(row))
    }

    @Test
    fun locationDeniedIsToldOnce() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        media.location = false
        val vm = vm()
        advanceUntilIdle()
        assertTrue(vm.state.value.showLocationNotice)
        vm.dismissLocationNotice()
        advanceUntilIdle()
        assertTrue(local.prefs.first().locationNoticeShown)
        assertFalse(vm().also { advanceUntilIdle() }.state.value.showLocationNotice)
    }

    @Test
    fun policyTogglesPatchTheBackendSettings() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        val vm = vm()
        advanceUntilIdle()
        assertEquals(BackupHeader.Waiting(3, WaitReason.Wifi), vm.state.value.header)
        vm.setWifiOnly(false)
        vm.setVideosWifiOnly(false)
        vm.setOnlyCharging(true)
        advanceUntilIdle()
        val patches = api.calls.filter { it.method == "PATCH" && it.path == "/api/settings/values" }.map { it.body!! }
        assertEquals(3, patches.size)
        assertTrue(patches[0].contains("\"revision\":3") && patches[0].contains("\"backup_wifi_only\":false"))
        assertTrue(patches[1].contains("\"backup_videos_on_metered\":true"))
        assertTrue(patches[2].contains("\"backup_only_charging\":true"))
    }

    @Test
    fun aConcurrentSettingsEditIsRetriedOnTheFreshRevision() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        var first = true
        api.on("PATCH /api/settings/values") {
            if (first) {
                first = false
                api.on("GET /api/settings/values") { SettingsFixtures.values(revision = 4) }
                throw dev.bento.api.ApiErrors.from(
                    409,
                    """{"error":{"code":"settings_revision_conflict","message":"x"}}"""
                )
            }
            SettingsFixtures.values(revision = 5, wifiOnly = false)
        }
        val vm = vm()
        advanceUntilIdle()
        vm.setWifiOnly(false)
        advanceUntilIdle()
        val patches = api.calls.filter { it.method == "PATCH" }.map { it.body!! }
        assertEquals(listOf(true, true), patches.map { "\"backup_wifi_only\":false" in it })
        assertTrue("\"revision\":4" in patches[1])
        assertFalse(vm.state.value.failed)
    }

    @Test
    fun runNowLiftsTheWifiRuleAsAUserInitiatedTransfer() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("POST /api/backup/run-now") { """{"accepted":true,"pending":3}""" }
        val vm = vm()
        advanceUntilIdle()
        vm.runNow()
        advanceUntilIdle()
        assertEquals(1, api.count("POST /api/backup/run-now"))
        assertEquals(1, media.transfers)
    }

    @Test
    fun freeUpPreviewThenReportsOnlyWhatTheSystemDeleted() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("GET /api/backup/free-up-space/preview") {
            """{"items":[{"asset_id":"a1","media_id":"101","size_bytes":1000},
            {"asset_id":"a2","media_id":"102","size_bytes":2000},
            {"asset_id":"a9","media_id":"999","size_bytes":5}],"total_bytes":3005,"count":3}"""
        }
        api.on("POST /api/backup/free-up-space/confirm") { """{"freed":1}""" }
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        vm.openFreeUp()
        advanceUntilIdle()
        assertEquals(3L, (vm.state.value.freeUp as FreeUpState.Preview).preview.count)
        vm.confirmFreeUp()
        advanceUntilIdle()
        val request = effects.filterIsInstance<BackupEffect.DeleteRequest>().single()
        assertEquals(2, request.uris.size) // 999 is no longer on the phone: never part of the request
        media.present -= "101" // the person approved; the system deleted only 101 (102 failed)
        vm.onDeleteResult(approved = true)
        advanceUntilIdle()
        assertTrue(
            api.calls.single {
                it.path == "/api/backup/free-up-space/confirm"
            }.body!!.contains("\"media_ids\":[\"101\"]")
        )
        assertEquals(FreeUpState.Done(1, 1000), vm.state.value.freeUp)
    }

    @Test
    fun freeUpCancelledDeletesAndReportsNothing() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("GET /api/backup/free-up-space/preview") {
            """{"items":[{"asset_id":"a1","media_id":"101","size_bytes":1000}],"total_bytes":1000,"count":1}"""
        }
        val vm = vm()
        advanceUntilIdle()
        vm.openFreeUp()
        advanceUntilIdle()
        vm.confirmFreeUp()
        advanceUntilIdle()
        vm.onDeleteResult(approved = false)
        advanceUntilIdle()
        assertEquals(FreeUpState.Cancelled, vm.state.value.freeUp)
        assertEquals(0, api.count("POST /api/backup/free-up-space/confirm"))
    }

    @Test
    fun notNowKeepsBackupOffAndRemembersTheCard() = runTest(main.dispatcher) {
        noSources()
        api.on("PATCH /api/backup/policy") { SettingsFixtures.policy(cameraAuto = false) }
        val vm = vm()
        val effects = effects(vm)
        advanceUntilIdle()
        vm.notNow()
        advanceUntilIdle()
        assertEquals(SettingsFixtures.NOW, local.prefs.first().backupPromptDismissedAt)
        assertEquals(BackupEffect.Finished, effects.single())
        // Without a choice the default camera intent is dropped: nothing starts backing up by itself.
        assertTrue(
            api.calls.single {
                it.method == "PATCH" && it.path == "/api/backup/policy"
            }.body!!.contains("\"camera_auto\":false")
        )
        assertTrue(
            LocalSettings.backupPromptVisible(
                local.prefs.first(),
                backupOn = false,
                now =
                    SettingsFixtures.NOW + 6 * 86_400_000L
            )
        )
        assertFalse(
            LocalSettings.backupPromptVisible(
                local.prefs.first(),
                backupOn = false,
                now =
                    SettingsFixtures.NOW + 8 * 86_400_000L
            )
        )
    }

    @Test
    fun pauseAndResumePatchThePolicy() = runTest(main.dispatcher) {
        media.access = MediaAccess.Full
        api.on("PATCH /api/backup/policy") { SettingsFixtures.policy(paused = true) }
        val vm = vm()
        advanceUntilIdle()
        api.on("GET /api/backup/policy") { SettingsFixtures.policy(paused = true) }
        vm.setPaused(true)
        advanceUntilIdle()
        assertTrue(
            api.calls.single {
                it.method == "PATCH" && it.path == "/api/backup/policy"
            }.body!!.contains("\"paused\":true")
        )
        assertEquals(BackupHeader.Paused(lowBattery = false), vm.state.value.header)
    }
}
