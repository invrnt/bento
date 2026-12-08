package dev.bento.app

import android.Manifest
import android.app.Activity
import android.app.Instrumentation
import android.app.NotificationManager
import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.text.format.Formatter
import android.util.Log
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.GrantPermissionRule
import androidx.test.uiautomator.UiDevice
import dev.bento.api.generated.AlbumCreateRequest
import dev.bento.api.generated.AlbumItemRequest
import dev.bento.api.generated.FavoriteRequest
import dev.bento.api.generated.PhotoBulkRequest
import dev.bento.api.generated.TrashIdsRequest
import dev.bento.app.navigation.Route
import dev.bento.background.BentoNotifications
import dev.bento.data.Invalidations
import dev.bento.feature.settings.BackupRepository
import dev.bento.feature.settings.BackupStatus
import java.time.LocalDateTime
import java.time.ZoneId
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Photo backup journeys P1, P2, P3, P8, P9 and P12 (testing/android-journeys.md, docs/design/photo-backup.md
 * "New journeys") on the emulator with the real embedded engine and a fresh fake cloud per journey: run them with
 * `CLASS=PhotoBackupJourneysTest feature/settings/e2e/run_journeys.sh p01_… p02_…` (a cleared app per method).
 *
 * Not here: P4, P6, P11 (Fotos, in `feature/photos/benchmark` PhotoGalleryJourneysTest); P5 (desktop folder backup of
 * an iPhone HEIC: desktop journey); P7 (needs two phones signed in to the same cloud); P10 (a reboot cannot run inside
 * instrumentation; j11 covers the stopped-job resume); P13 (web, Playwright). The process-death half of P9 cannot run
 * in-process either (killing the app kills the test); the upload journal is covered by UploadCoordinatorTest.
 */
@RunWith(AndroidJUnit4::class)
class PhotoBackupJourneysTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    @get:Rule
    val permissions: GrantPermissionRule = if (Build.VERSION.SDK_INT >= 33) {
        GrantPermissionRule.grant(
            Manifest.permission.POST_NOTIFICATIONS,
            Manifest.permission.READ_MEDIA_IMAGES,
            Manifest.permission.READ_MEDIA_VIDEO,
            Manifest.permission.ACCESS_MEDIA_LOCATION
        )
    } else {
        GrantPermissionRule.grant(Manifest.permission.READ_EXTERNAL_STORAGE, Manifest.permission.ACCESS_MEDIA_LOCATION)
    }

    private val journey = Journey(compose)
    private val context = journey.context
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val backup = BackupRepository(journey.phone, Invalidations())
    private val media = MediaSeeder(context)
    private val run = java.lang.Long.toString(System.currentTimeMillis() % 1_000_000, 36)

    @After
    fun close() {
        shellCommand("svc wifi enable")
        journey.scenario?.close()
        media.cleanup()
    }

    // Journeys ------------------------------------------------------------------------------------------------

    /**
     * P1. Fresh setup on a phone with Camera, Screenshots and WhatsApp Images: only the camera folder is preselected,
     * the summary states the camera's count and size, WhatsApp carries its hint, and nothing outside the camera
     * uploads.
     */
    @Test
    fun p01_onlyCameraPreselected() {
        val camera = (1..3).map { "IMG_P1_${run}_$it.jpg" }.onEach { media.photo(MediaSeeder.CAMERA, it) }
        val screenshots = (1..2).map {
            "Screenshot_P1_${run}_$it.jpg"
        }.onEach { media.photo(MediaSeeder.SCREENSHOTS, it) }
        val whatsapp = (1..2).map { "IMG-P1-$run-WA000$it.jpg" }.onEach { media.photo(MediaSeeder.WHATSAPP, it) }
        val (cameraCount, cameraBytes) = media.bucketTotals(MediaSeeder.CAMERA)

        toChooser()
        journey.capture("p01-chooser")
        chooserRow("Camera").assertIsOn()
        reveal("Screenshots")
        chooserRow("Screenshots").assertIsOff()
        reveal("WhatsApp Images")
        chooserRow("WhatsApp Images").assertIsOff()
        assertTrue(
            "WhatsApp shows the messaging hint",
            rowDescription("WhatsApp Images").contains("Suele tener memes y fotos reenviadas")
        )
        // Summary and primary button state the camera's own count and size.
        val size = formatSize(cameraBytes)
        journey.waitText("${summaryPrefix(cameraCount)} · $size", 30_000, substring = true)
        applyChooser(primaryLabel(cameraCount))
        finishOnboarding()

        awaitValue("camera photos backed up", 240_000) {
            val byName = journey.timelineAssets().associateBy { it.filename }
            camera.all { byName[it]?.remoteState == "remote" } && status().pending == 0
        }
        val names = journey.timelineAssets().map { it.filename }.toSet()
        (screenshots + whatsapp).forEach { assertFalse("$it (not Cámara) is not backed up", it in names) }
        val enabled = runBlocking { backup.sources() }.filter { it.kind == BackupRepository.MEDIA_STORE && it.enabled }
        assertTrue(
            "only camera folders are on: $enabled",
            enabled.isNotEmpty() && enabled.all { it.bucketKind == "camera" }
        )
    }

    /**
     * P2. Empty camera roll, backup on, then the first photo: Cámara is shown and on (camera intent), the photo is in
     * Fotos within 2 s with the pending glyph, the camera folder is enabled automatically and the photo uploads on
     * Wi-Fi.
     */
    @Test
    fun p02_firstPhotoOnEmptyRoll() {
        assumeTrue("P2 needs an emulator whose DCIM/Camera is empty", media.bucketTotals(MediaSeeder.CAMERA).first == 0)
        toChooser()
        journey.waitText("Aún no hay fotos · se respaldarán cuando hagas la primera", 30_000, substring = true)
        chooserRow("Cámara").assertIsOn()
        journey.capture("p02-chooser-empty-roll")
        applyChooser("Respaldar fotos")
        finishOnboarding()
        assertTrue("camera intent stored (camera_auto)", runBlocking { backup.policy() }.cameraAuto)

        journey.navigate(Route.Photos)
        Thread.sleep(2_000) // Fotos settled; the clock below measures only the photo
        val name = "IMG_P2_$run.jpg"
        val started = System.currentTimeMillis()
        media.photo(MediaSeeder.CAMERA, name)
        val asset = awaitValue("the photo in the library", 30_000, stepMs = 100) {
            journey.timelineAssets(200).firstOrNull {
                it.filename ==
                    name
            }
        }
        compose.waitUntil(30_000) { tileNodes(asset.id).isNotEmpty() }
        val visibleAfter = System.currentTimeMillis() - started
        val firstLook = tileDescription(asset.id)
        Log.i(TAG, "p02: tile visible after $visibleAfter ms: $firstLook")
        journey.capture("p02-first-photo")
        val budget = InstrumentationRegistry.getArguments().getString("bento.p2.budgetMs")?.toLong() ?: 2_000L
        assertTrue("photo in Fotos within $budget ms (was $visibleAfter ms)", visibleAfter <= budget)
        // The localhost fake cloud can finish the upload (~150 ms) before the tile is read: then no glyph is right.
        val stateNow = journey.timelineAssets(200).firstOrNull { it.id == asset.id }?.remoteState
        assertTrue(
            "pending glyph on the new tile: $firstLook (now $stateNow)",
            stateNow == "remote" || firstLook.contains("pendiente de respaldo") || firstLook.contains("subiendo")
        )
        awaitValue("camera folder auto-enabled", 120_000) {
            runBlocking { backup.sources() }.any {
                it.kind == BackupRepository.MEDIA_STORE && it.bucketKind == "camera" &&
                    it.enabled
            }
        }
        awaitValue("uploaded on Wi-Fi", 180_000) {
            journey.timelineAssets(200).firstOrNull { it.id == asset.id }?.remoteState ==
                "remote"
        }
    }

    /**
     * P3. WhatsApp turned on with "Solo lo nuevo desde hoy": what was there is skipped, a new received image backs up.
     */
    @Test
    fun p03_whatsappOnlyNew() {
        media.photo(MediaSeeder.CAMERA, "IMG_P3_${run}_cam.jpg")
        val threeDaysAgo = LocalDateTime.now().minusDays(3).withHour(10)
        val old = (1..3).map { "IMG-P3-$run-WA000$it.jpg" }.onEach {
            media.photo(MediaSeeder.WHATSAPP, it, MediaSeeder.taken(threeDaysAgo, offsetOf(threeDaysAgo)))
        }
        toChooser()
        reveal("WhatsApp Images")
        compose.onNode(
            hasContentDescription("Más opciones de WhatsApp Images") and hasClickAction()
        ).performScrollTo().performClick()
        journey.tap("Solo lo nuevo desde hoy", 10_000)
        chooserRowNode("WhatsApp Images").performScrollTo().performClick()
        chooserRow("WhatsApp Images").assertIsOn()
        assertTrue(
            "row says it starts from today",
            rowDescription("WhatsApp Images").contains("Solo lo nuevo desde hoy")
        )
        journey.capture("p03-whatsapp-only-new")
        // A folder that starts from today adds nothing to the summary: only the camera folder counts.
        val cameraCount = media.bucketTotals(MediaSeeder.CAMERA).first
        journey.waitText(summaryPrefix(cameraCount), 30_000, substring = true)
        applyChooser(primaryLabel(cameraCount))
        finishOnboarding()

        val source = awaitValue("WhatsApp source with its start point", 60_000) {
            runBlocking { backup.sources() }.firstOrNull { it.label == "WhatsApp Images" && it.enabled }
        }
        assertNotNull("since_ms stored", source.sinceMs)
        awaitValue("backup idle", 240_000) {
            status().pending == 0 &&
                journey.timelineAssets().any { it.filename == "IMG_P3_${run}_cam.jpg" }
        }
        val names = journey.timelineAssets().map { it.filename }.toSet()
        old.forEach { assertFalse("$it existed before today: skipped", it in names) }

        val fresh = "IMG-P3-$run-WA0009.jpg"
        media.photo(MediaSeeder.WHATSAPP, fresh, MediaSeeder.taken(LocalDateTime.now(), offsetOf(LocalDateTime.now())))
        awaitValue("the new WhatsApp image backed up", 300_000) {
            journey.timelineAssets().firstOrNull { it.filename == fresh }?.remoteState == "remote"
        }
        assertTrue("still none of the old ones", journey.timelineAssets().none { it.filename in old })
    }

    /**
     * P8. A backed-up photo is trashed; the phone backup meets it again (rescan, and a byte-identical copy in the
     * camera folder): no duplicate, it stays in the Papelera; restoring brings back the one asset.
     */
    @Test
    fun p08_trashedStaysTrashed() {
        val name = "IMG_P8_$run.jpg"
        val bytes = media.jpeg(name)
        media.insert(MediaSeeder.CAMERA, name, bytes)
        toChooser()
        applyChooser(primaryLabel(media.bucketTotals(MediaSeeder.CAMERA).first))
        finishOnboarding()
        val asset = awaitValue("backed up", 240_000) {
            journey.timelineAssets().firstOrNull {
                it.filename == name &&
                    it.remoteState == "remote"
            }
        }
        val before = journey.timelineAssets().size

        runBlocking { journey.phone.bulkPhotoAction(PhotoBulkRequest(action = "trash", assetIds = listOf(asset.id))) }
        awaitValue("in the Papelera", 30_000) { asset.id in journey.trashIds() }
        // The phone still has the photo: a full run, then a byte-identical copy (a re-save) in the camera folder.
        runBlocking { backup.runNow() }
        media.insert(MediaSeeder.CAMERA, "IMG_P8_${run}_copy.jpg", bytes)
        awaitValue("backup saw both files", 240_000) {
            val camera = runBlocking { backup.sources() }.firstOrNull { it.bucketKind == "camera" }
            camera != null && camera.filesTotal >= 2 && status().pending == 0
        }
        Thread.sleep(5_000) // anything a late scan would add
        val live = journey.timelineAssets()
        assertTrue("not resurrected", live.none { it.id == asset.id })
        assertTrue("not duplicated", live.none { it.sha256 == asset.sha256 })
        assertEquals("timeline unchanged but for the trashed photo", before - 1, live.size)
        assertTrue("stays in the Papelera", asset.id in journey.trashIds())

        runBlocking { journey.phone.restoreTrash(TrashIdsRequest(ids = listOf(asset.id))) }
        val back =
            awaitValue("restored", 30_000) {
                journey.timelineAssets().filter { it.sha256 == asset.sha256 }.takeIf { it.isNotEmpty() }
            }
        assertEquals("one asset after restoring", listOf(asset.id), back.map { it.id })
    }

    /**
     * P9. Pick 40 photos in Fotos and leave the app: they upload in background as a transfer with progress. The system
     * photo picker is answered by an activity monitor with 40 MediaStore items (the picker UI is the system's).
     */
    @Test
    fun p09_pick40AndLeave() {
        val names = (1..PICKED).map { "P9_${run}_%02d.jpg".format(it) }
        val uris = names.map { media.photo("Pictures/P9 $run/", it) }
        val picker = PickerAnswer(uris)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        instrumentation.addMonitor(picker)
        try {
            firstRunWithoutBackup()
            journey.navigate(Route.Photos)
            journey.waitText("Subir fotos", 60_000)
            compose.onAllNodes(hasText("Subir fotos") and hasClickAction()).onFirst().performClick()
            awaitValue("the picker was asked", 15_000) { picker.answered }
            journey.waitText("Subiendo tus fotos", 30_000, substring = true)
        } finally {
            instrumentation.removeMonitor(picker)
        }
        device.pressHome()
        val notifications = context.getSystemService(NotificationManager::class.java)
        awaitValue("the transfer notification (progress)", 120_000) {
            notifications.activeNotifications.any { it.id == BentoNotifications.ID_TRANSFER } ||
                journey.timelineAssets().count { it.filename in names && it.remoteState == "remote" } == PICKED
        }
        journey.captureNotifications("p09-transfer")
        val done = awaitValue("40 photos uploaded in background", 600_000, stepMs = 2_000) {
            journey.timelineAssets().filter { it.filename in names && it.remoteState == "remote" }.takeIf {
                it.size ==
                    PICKED
            }
        }
        assertEquals(PICKED, done.map { it.filename }.toSet().size)
        assertTrue("manual uploads use AUTO placement", done.all { it.placement == "auto" })
    }

    /**
     * P12. A backed-up photo edited in the phone's gallery (same MediaStore id, new bytes) stays one item: the new
     * version keeps favourite, albums and date; the previous one is in the Papelera; the info sheet says so.
     */
    @Test
    fun p12_editedOnPhone() {
        val name = "IMG_P12_$run.jpg"
        val takenAt = LocalDateTime.now().minusDays(2).withHour(16).withMinute(5).withSecond(0).withNano(0)
        val exif = MediaSeeder.taken(takenAt, offsetOf(takenAt))
        val uri = media.insert(MediaSeeder.CAMERA, name, media.jpeg(name, exif))
        toChooser()
        applyChooser(primaryLabel(media.bucketTotals(MediaSeeder.CAMERA).first))
        finishOnboarding()
        val original = awaitValue("backed up", 240_000) {
            journey.timelineAssets().firstOrNull {
                it.filename == name &&
                    it.remoteState == "remote"
            }
        }
        val album = runBlocking {
            val created = journey.phone.createAlbum(AlbumCreateRequest(title = "P12 $run"))
            journey.phone.addAlbumItem(created.id, AlbumItemRequest(assetId = original.id))
            journey.phone.setPhotoFavorite(original.id, FavoriteRequest(favorite = true))
            created
        }

        Log.i(TAG, "p12: original ${original.id} backed up; editing $uri")
        media.overwrite(uri, media.jpeg("$name edited", exif, width = 360, height = 270))
        runBlocking { backup.runNow() }
        Log.i(TAG, "p12: edited and asked for a backup run")
        val edited = awaitValue("one item with the new bytes", 300_000) {
            journey.timelineAssets().filter { it.filename == name }.singleOrNull()?.takeIf { it.id != original.id }
        }
        assertNotEquals("new bytes", original.sha256, edited.sha256)
        assertTrue("favourite kept", edited.favorite)
        assertEquals("capture time kept", original.takenLocal, edited.takenLocal)
        val albumNow = runBlocking { journey.phone.albumDetail(album.id) }
        assertTrue("albums kept: ${albumNow.assetIds}", edited.id in albumNow.assetIds)
        assertTrue("previous version in the Papelera", original.id in journey.trashIds())
        val detail = runBlocking { journey.phone.photoDetail(edited.id) }
        assertEquals("detail points at the previous version", original.id, detail.previousVersionId)

        journey.navigate(Route.Viewer(edited.id))
        openViewerInfo()
        journey.waitText("Versión editada · la anterior está en la Papelera", 30_000)
        journey.capture("p12-edited-version")
    }

    // Steps ---------------------------------------------------------------------------------------------------

    /** Onboarding up to "Elige qué respaldar" (media access is granted, so `Respaldar fotos` opens it directly). */
    private fun toChooser() {
        journey.launch()
        journey.waitText("Empezar", 90_000)
        journey.tap("Empezar")
        journey.signInWithPhone()
        journey.waitText("Respalda este teléfono", 180_000)
        journey.tap("Respaldar fotos")
        journey.waitText("Elige qué respaldar", 60_000)
    }

    private fun applyChooser(label: String) {
        journey.waitFor(hasText(label) and hasClickAction(), 30_000, merged = true)
        compose.onNode(hasText(label) and hasClickAction()).performClick()
    }

    /** `backup.choose.summary` / `.primary` in Spanish ("many" is only for millions). */
    private fun summaryPrefix(count: Int) = if (count ==
        1
    ) {
        "Se respaldará 1 elemento"
    } else {
        "Se respaldarán ${count.es()} elementos"
    }

    private fun primaryLabel(count: Int) = if (count ==
        1
    ) {
        "Respaldar 1 elemento"
    } else {
        "Respaldar ${count.es()} elementos"
    }

    private fun Int.es(): String = java.text.NumberFormat.getIntegerInstance(
        java.util.Locale.forLanguageTag("es-ES")
    ).format(this)

    private fun firstRunWithoutBackup() {
        journey.launch()
        journey.waitText("Empezar", 90_000)
        journey.tap("Empezar")
        journey.signInWithPhone()
        journey.waitText("Respalda este teléfono", 180_000)
        journey.tap("Ahora no", 90_000)
        finishOnboarding()
    }

    private fun finishOnboarding() {
        journey.tap("Más tarde", 60_000)
        journey.tap("Ir a mis fotos", 30_000)
        journey.inLibrary()
    }

    /** The folder row (toggleable, labelled "name, N elementos, size…"). */
    private fun chooserRowNode(name: String) = compose.onNode(
        hasContentDescription("$name,", substring = true) and isToggleable()
    )

    private fun chooserRow(name: String) = chooserRowNode(name).performScrollTo()

    private fun rowDescription(name: String): String =
        chooserRowNode(
            name
        ).fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString(" ")

    /** Other folders beyond the first five sit behind "Ver todas (N)". */
    private fun reveal(name: String) {
        val matcher = hasContentDescription("$name,", substring = true) and isToggleable()
        if (compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()) return
        compose.onNode(hasText("Ver todas", substring = true) and hasClickAction()).performScrollTo().performClick()
        journey.waitFor(matcher, 10_000)
    }

    private fun formatSize(bytes: Long): String {
        var text = ""
        journey.scenario!!.onActivity { text = Formatter.formatShortFileSize(it, bytes) }
        return text
    }

    private fun tileNodes(id: String) = compose.onAllNodes(hasTestTag("photos:tile:$id")).fetchSemanticsNodes()

    private fun tileDescription(id: String): String =
        tileNodes(
            id
        ).firstOrNull()?.config?.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString(" ")

    /** Detalles from the viewer's overflow (the chrome shows on a tap when hidden). */
    private fun openViewerInfo() {
        journey.waitFor(hasTestTag("viewer:pager"), 30_000)
        if (compose.onAllNodes(hasContentDescription("Más opciones")).fetchSemanticsNodes().isEmpty()) {
            device.click(device.displayWidth / 2, device.displayHeight / 2)
        }
        journey.waitFor(hasContentDescription("Más opciones"), 10_000)
        compose.onNode(hasContentDescription("Más opciones") and hasClickAction()).performClick()
        journey.tap("Detalles", 10_000)
        journey.waitFor(hasTestTag("viewer:info"), 10_000)
    }

    private fun status(): BackupStatus = runBlocking { backup.status() }

    /** "-05:00" for the device zone at [local] (so MediaStore and Bento read the same instant). */
    private fun offsetOf(local: LocalDateTime): String = local.atZone(ZoneId.systemDefault()).offset.id.let {
        if (it ==
            "Z"
        ) {
            "+00:00"
        } else {
            it
        }
    }

    /**
     * Answers the photo picker (any of the actions PickMultipleVisualMedia may use) with [uris], without starting it.
     */
    private class PickerAnswer(uris: List<Uri>) : Instrumentation.ActivityMonitor() {
        @Volatile var answered = false
        private val result = Instrumentation.ActivityResult(
            Activity.RESULT_OK,
            Intent().apply {
                clipData =
                    ClipData.newRawUri(null, uris.first()).also { clip ->
                        uris.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
                    }
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        )

        override fun onStartActivity(intent: Intent): Instrumentation.ActivityResult? {
            if (intent.action !in PICKER_ACTIONS) return null
            answered = true
            return result
        }
    }

    private companion object {
        const val TAG = "BentoJourney"
        const val PICKED = 40
        val PICKER_ACTIONS = setOf(
            MediaStore.ACTION_PICK_IMAGES,
            "androidx.activity.result.contract.action.PICK_IMAGES",
            Intent.ACTION_OPEN_DOCUMENT,
            Intent.ACTION_GET_CONTENT
        )
    }
}
