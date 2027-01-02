package dev.bento.app

import android.Manifest
import android.content.ClipData
import android.content.ContentValues
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.pdf.PdfDocument
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.GrantPermissionRule
import androidx.test.runner.lifecycle.ActivityLifecycleCallback
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import dev.bento.api.generated.FolderCreateRequest
import java.io.ByteArrayOutputStream
import java.util.regex.Pattern
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Archivos, Buscar and Compartir journeys (testing/android-journeys.md 6, 8, 9) on the emulator with the real
 * embedded engine and the remote fake cloud shared with `feature/files/e2e/files_host.ts` (one headless desktop).
 * Each journey expects a freshly cleared app (`feature/files/e2e/run_journeys.sh` runs one per `am instrument`).
 */
@RunWith(AndroidJUnit4::class)
class FilesJourneysTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    @get:Rule
    val permissions: GrantPermissionRule = if (Build.VERSION.SDK_INT >= 33) {
        GrantPermissionRule.grant(Manifest.permission.POST_NOTIFICATIONS)
    } else {
        GrantPermissionRule.grant(Manifest.permission.READ_EXTERNAL_STORAGE)
    }

    private val journey = Journey(compose)
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val resolver = journey.context.contentResolver
    private var shareScenario: ActivityScenario<ShareActivity>? = null

    /** MediaStore keeps files across `pm clear`: names are unique per run so the system never renames them " (1)". */
    private val run = java.lang.Long.toString(System.currentTimeMillis() % 1_000_000, 36)

    @After
    fun close() {
        airplane(false)
        shareScenario?.close()
        journey.scenario?.close()
    }

    /** 6. Share to Bento: 3 images + 1 PDF → sheet → saved in the chosen folder; the sheet is gone ≤ 200 ms. */
    @Test
    fun j06_shareToBento() {
        joinHostCloud()
        val folder = runBlocking { journey.phone.createFolder(FolderCreateRequest(name = "Compartidos")) }
        // A freshly booted emulator's MediaProvider is still scanning the volumes it just mounted. An item inserted
        // during that scan can lose its owner, and the share intent below then fails with "UID … does not have
        // permission to content://media/…" (seen on CI, Dec 2026 and Jan 2027). Wait for the scan to settle first.
        waitForMediaIdle()
        val uris =
            (1..3).map { readable { insertImage("Playa $it $run.jpg", Color.rgb(40 * it, 120, 200)) } } +
                readable { insertDownload("BentoShare", "Contrato $run.pdf", "application/pdf", pdf("Contrato")) }
        journey.scenario?.close()
        val intent = Intent(Intent.ACTION_SEND_MULTIPLE)
            .setClass(journey.context, ShareActivity::class.java)
            .setType("*/*")
            .putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        intent.clipData =
            ClipData.newRawUri(null, uris.first()).apply { uris.drop(1).forEach { addItem(ClipData.Item(it)) } }
        shareScenario = ActivityScenario.launch(intent)
        journey.waitText("4 archivos", 60_000, substring = true)
        journey.capture("j06-1-sheet")
        journey.tap("Carpeta")
        journey.tap("Compartidos", 30_000)
        confirmFolder("Guardar aquí")
        journey.waitText("Guardar en Bento", 30_000)
        journey.waitText("Compartidos")
        journey.capture("j06-2-destination")
        val save = compose.onNode(hasText("Guardar en Bento") and hasClickAction())
        // The sheet is gone when finish() pauses the activity (no exit animation, product/android.md §4.9).
        val stages = java.util.concurrent.ConcurrentHashMap<Stage, Long>()
        val monitor =
            ActivityLifecycleCallback { activity, stage ->
                if (activity is ShareActivity) stages.putIfAbsent(stage, System.nanoTime())
            }
        ActivityLifecycleMonitorRegistry.getInstance().addLifecycleCallback(monitor)
        // Start the clock at the tap, not while performClick waits for the sheet's pending frames to settle.
        compose.waitForIdle()
        val started = System.nanoTime()
        save.performClick()
        waitFor("share activity paused", 5_000) { stages[Stage.PAUSED] }
        val paused = (stages.getValue(Stage.PAUSED) - started) / 1_000_000
        val destroyed = waitFor("share activity destroyed", 10_000) { stages[Stage.DESTROYED] }.let {
            (it - started) /
                1_000_000
        }
        ActivityLifecycleMonitorRegistry.getInstance().removeLifecycleCallback(monitor)
        // §4.9 says 200 ms on devices; the shared CI emulator (software GPU) passes a looser bento.j06.budgetMs.
        val budget = InstrumentationRegistry.getArguments().getString("bento.j06.budgetMs")?.toLong() ?: SHEET_BUDGET_MS
        android.util.Log.i(
            "BentoJourney",
            "j06 share sheet: paused after $paused ms (budget $budget ms), destroyed after $destroyed ms"
        )
        journey.capture("j06-3-back-to-sender")
        val names = waitFor("4 shared items in Compartidos", 120_000) {
            runBlocking { journey.phone.driveItems(folderId = folder.id).items }.map { it.name }.toSet().takeIf {
                it.size ==
                    4
            }
        }
        assertEquals(setOf("Playa 1 $run.jpg", "Playa 2 $run.jpg", "Playa 3 $run.jpg", "Contrato $run.pdf"), names)
        assertTrue("sheet gone after $paused ms (budget $budget ms)", paused <= budget)
    }

    /** 8. Files: create a folder, upload a folder tree via SAF, move, rename, pin offline; airplane mode. */
    @Test
    fun j08_files() {
        insertDownload("BentoTree$run", "Guia.pdf", "application/pdf", pdf("Guía de viaje"))
        insertDownload("BentoTree$run", "notas.txt", "text/plain", "Llevar pasaporte\nReservar hotel".toByteArray())
        insertDownload("BentoTree$run/Fotos", "mapa.txt", "text/plain", "Mapa".toByteArray())
        joinHostCloud()
        journey.tap("Archivos")
        journey.waitText("Nuevo")
        // New folder.
        tapClickable("Nuevo")
        journey.tap("Nueva carpeta", 10_000)
        compose.onNode(hasContentDescription("Nombre de la carpeta", substring = true)).performTextReplacement("Viajes")
        journey.tap("Crear")
        journey.waitText("Viajes")
        journey.capture("j08-1-folder")
        // Folder tree through the system picker.
        tapClickable("Nuevo")
        journey.tap("Subir una carpeta", 10_000)
        pickTreeInDocumentsUi("BentoTree$run")
        journey.waitText("BentoTree$run", 120_000)
        journey.tap("BentoTree$run")
        journey.waitText("notas.txt", 120_000)
        journey.waitText("Fotos")
        journey.capture("j08-2-tree")
        // Move notas.txt to Viajes.
        compose.onNode(hasText("notas.txt")).performTouchInput { longClick() }
        compose.onNode(hasContentDescription("Mover")).performClick()
        journey.waitText("Mover a…")
        // The move sheet is the last window; Archivos' own breadcrumb also offers "Subir un nivel".
        compose.onAllNodes(hasContentDescription("Subir un nivel")).onLast().performClick()
        journey.tap("Viajes")
        confirmFolder("Mover aquí")
        journey.waitText("Se movió a «Viajes»")
        // Rename and pin the PDF.
        openMenu("Guia.pdf")
        journey.tap("Renombrar")
        compose.onNode(
            hasContentDescription("Nuevo nombre", substring = true)
        ).performTextReplacement("Guía de viaje.pdf")
        journey.tap("Guardar")
        journey.waitText("Guía de viaje.pdf")
        openMenu("Guía de viaje.pdf")
        journey.tap("Disponible sin conexión")
        journey.waitText("estará disponible sin conexión", substring = true)
        journey.capture("j08-3-pinned")
        // Airplane mode: the pinned PDF opens, the unpinned note explains how to keep it offline.
        airplane(true)
        journey.tap("Guía de viaje.pdf")
        journey.waitText("Página 1 de 1", 60_000)
        journey.capture("j08-4-offline-pinned-opens")
        compose.onNode(hasContentDescription("Atrás") and hasClickAction()).performClick()
        val up = hasContentDescription("Subir un nivel")
        runCatching { journey.waitFor(up, 30_000) }.onFailure { journey.capture("j08-fail-after-reader") }.getOrThrow()
        compose.onNode(up).performClick()
        journey.tap("Viajes")
        journey.tap("notas.txt", 30_000)
        journey.waitText("No disponible sin conexión")
        journey.capture("j08-5-offline-unpinned")
    }

    /** 9. Search: OCR text of an image the desktop indexed is found on the phone; filters; no results. */
    @Test
    fun j09_searchDesktopOcr() {
        joinHostCloud()
        HostDevice.desktop.upload("recibo-noviembre.png", png(), "image/png")
        // Uploads through the HTTP API do not queue OCR by themselves (backend gap, see the handoff): the desktop's
        // own maintenance action queues it, as `Reindexar` would.
        HostDevice.desktop.call("POST", "/admin/reindex")
        waitFor("the desktop's OCR synced to the phone", 180_000) {
            runBlocking { journey.phone.search(q = "luz").items }.firstOrNull { it.title == "recibo-noviembre.png" }
        }
        journey.tap("Archivos")
        journey.tap(SEARCH_PILL)
        compose.onNode(
            hasContentDescription(SEARCH_PILL, substring = true) and hasSetTextAction()
        ).performTextReplacement("luz")
        journey.waitText("Texto en la imagen: «luz»", 30_000)
        journey.waitText("recibo-noviembre.png")
        journey.capture("j09-1-ocr-result")
        journey.tap("Fecha")
        journey.tap("Este mes", 10_000)
        journey.waitText("recibo-noviembre.png", 30_000)
        journey.capture("j09-2-filtered")
        compose.onNode(
            hasContentDescription(SEARCH_PILL, substring = true) and hasSetTextAction()
        ).performTextReplacement("zzqxwv")
        journey.waitText("No encontramos «zzqxwv»", 30_000)
        journey.capture("j09-3-no-results")
        compose.onAllNodes(hasText("Quitar filtros") and hasClickAction())[0].performClick()
        journey.waitText("No encontramos «zzqxwv»", 30_000)
    }

    /** English copy of Archivos and Buscar (run with APP_LOCALE=en-US). */
    @Test
    fun j90_englishFiles() {
        joinHostCloud(english = true)
        journey.tap("Files")
        // The host cloud may already hold files from other journeys: assert copy that is always there.
        journey.waitText("Sorted by name", 30_000)
        journey.capture("en-1-files")
        tapClickable("New")
        journey.waitText("Upload photos or videos", 10_000)
        journey.capture("en-2-new-sheet")
        device.pressBack()
        journey.tap("Search Bento")
        journey.waitText("Spreadsheets", 10_000)
        journey.waitText("Last year")
        journey.capture("en-3-search")
    }

    // Steps --------------------------------------------------------------------------------------------------------

    private fun joinHostCloud(english: Boolean = false) {
        val desktop = HostDevice.desktop
        assumeTrue("files_host.ts is not running", desktop.reachable())
        desktop.ensureVault()
        val code = desktop.call("POST", "/vault/recovery-code").getString("recovery_code")
        journey.clipboard(code)
        journey.launch()
        if (english) {
            journey.tap("I already use Bento on another device", 90_000)
            journey.tap("I don’t have the other device")
            journey.phoneStep("Use my phone number", "Phone number")
        } else {
            journey.tap("Ya uso Bento en otro dispositivo", 90_000)
            journey.tap("No tengo el otro dispositivo")
        }
        if (english) {
            journey.type("Phone number", "3001234567")
            journey.tap("Send code")
            if (runCatching {
                    journey.waitText("Enter the code", 20_000)
                }.isSuccess
            ) {
                journey.type("Telegram code", Journey.FAKE_CODE)
            }
            journey.tap("Use my recovery kit", 60_000)
            journey.tap("Paste the copied code")
            journey.waitText("Files", 120_000)
        } else {
            journey.signInWithPhone()
            journey.tap("Usar mi kit de recuperación", 60_000)
            journey.tap("Pegar el código copiado")
            journey.inLibrary(120_000)
        }
    }

    /** Drives DocumentsUI (system folder picker) to grant [folder] under Downloads. */
    private fun pickTreeInDocumentsUi(folder: String) = try {
        pickTree(folder)
    } catch (error: Throwable) {
        val dir = java.io.File(journey.context.getExternalFilesDir(null), "journeys").apply { mkdirs() }
        device.dumpWindowHierarchy(java.io.File(dir, "documentsui.xml"))
        device.takeScreenshot(java.io.File(dir, "documentsui.png"))
        throw error
    }

    private fun pickTree(folder: String) {
        val timeout = 20_000L
        device.wait(Until.hasObject(By.pkg(Pattern.compile(".*documentsui.*"))), timeout)
        // DocumentsUI opens at the storage root (folder grid) or, on some versions, a recent location.
        val download = device.wait(Until.findObject(By.text(Pattern.compile("Download|Descargas"))), timeout / 2)
        if (download != null) {
            download.click()
        } else {
            device.findObject(By.desc(Pattern.compile("Show roots|Mostrar raíces", Pattern.CASE_INSENSITIVE)))?.click()
            device.wait(Until.findObject(By.text(Pattern.compile("Downloads|Descargas"))), timeout)?.click()
        }
        device.wait(Until.findObject(By.text(folder)), timeout)!!.click()
        device.wait(
            Until.findObject(By.text(Pattern.compile("Use this folder|Usar esta carpeta", Pattern.CASE_INSENSITIVE))),
            timeout
        )!!.click()
        device.wait(
            Until.findObject(By.text(Pattern.compile("Allow|Permitir", Pattern.CASE_INSENSITIVE))),
            timeout
        )!!.click()
    }

    private fun airplane(on: Boolean) {
        val state = if (on) "enable" else "disable"
        InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(
            "cmd connectivity airplane-mode $state"
        ).close()
        val connectivity = journey.context.getSystemService(ConnectivityManager::class.java)
        waitFor("airplane mode $state", 20_000) {
            val online =
                connectivity.getNetworkCapabilities(
                    connectivity.activeNetwork
                )?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) ==
                    true
            (online != on).takeIf { it }
        }
    }

    /**
     * What the test-only `MediaStore.waitForIdle` does: MediaProvider's `wait_for_idle` call returns once its pending
     * work (the boot-time volume scans included) is done. Best effort: an older provider just returns.
     */
    private fun waitForMediaIdle() {
        runCatching { resolver.call(MediaStore.AUTHORITY, "wait_for_idle", null, null) }
    }

    /** Inserts with [insert] until this app can read the item back (a scan racing the insert can drop its owner). */
    private fun readable(insert: () -> Uri): Uri {
        repeat(MEDIA_INSERT_ATTEMPTS - 1) {
            val uri = insert()
            waitForMediaIdle()
            if (runCatching { resolver.openInputStream(uri)!!.close() }.isSuccess) return uri
            android.util.Log.w("BentoJourney", "lost access to $uri after inserting it; inserting again")
            runCatching { resolver.delete(uri, null, null) }
        }
        val uri = insert()
        waitForMediaIdle()
        resolver.openInputStream(uri)!!.close() // fails here, clearly, if access is lost again
        return uri
    }

    private fun insertImage(name: String, color: Int): Uri {
        val bitmap = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888).apply { eraseColor(color) }
        val bytes = ByteArrayOutputStream().also { bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it) }.toByteArray()
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, "image/jpeg")
            put(MediaStore.MediaColumns.RELATIVE_PATH, "Pictures/BentoShare")
            // Kept from the media scanner until it is written: sharing it right after a scan was refused at times.
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)!!
        resolver.openOutputStream(uri)!!.use { it.write(bytes) }
        resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
        return uri
    }

    private fun insertDownload(folder: String, name: String, mime: String, bytes: ByteArray): Uri {
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            put(MediaStore.MediaColumns.RELATIVE_PATH, "Download/$folder")
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)!!
        resolver.openOutputStream(uri)!!.use { it.write(bytes) }
        return uri
    }

    private fun pdf(title: String): ByteArray {
        val document = PdfDocument()
        val page = document.startPage(PdfDocument.PageInfo.Builder(595, 842, 1).create())
        page.canvas.drawText(title, 72f, 96f, Paint().apply { textSize = 24f })
        document.finishPage(page)
        return ByteArrayOutputStream().also { document.writeTo(it) }.toByteArray().also { document.close() }
    }

    private fun png(): ByteArray {
        val bitmap = Bitmap.createBitmap(800, 400, Bitmap.Config.ARGB_8888).apply { eraseColor(Color.WHITE) }
        Canvas(bitmap).drawText("FACTURA DE LUZ", 40f, 200f, Paint().apply { textSize = 64f })
        return ByteArrayOutputStream().also { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    /** Opens an item menu, retrying while a previous sheet is still animating away. */
    private fun openMenu(name: String) {
        val options = hasContentDescription("Opciones de «$name»")
        repeat(MENU_ATTEMPTS) {
            journey.waitFor(options, 30_000)
            compose.waitForIdle()
            compose.onNode(options).performClick()
            if (runCatching { journey.waitText("Detalles", 5_000) }.isSuccess) return
        }
        journey.waitText("Detalles", 5_000)
    }

    private fun tapClickable(text: String, timeoutMs: Long = 60_000) {
        journey.waitText(text, timeoutMs)
        compose.onAllNodes(hasText(text) and hasClickAction())[0].performClick()
    }

    /**
     * The picker's confirm button is disabled while the opened folder loads (async, so Compose idling does not wait):
     * a tap then is silently dropped and the sheet stays on the picker.
     */
    private fun confirmFolder(label: String) {
        val confirm = hasText(label) and hasClickAction() and isEnabled()
        journey.waitFor(confirm, 30_000, merged = true)
        compose.onNode(confirm).performClick()
    }

    private fun <T : Any> waitFor(what: String, timeoutMs: Long, probe: () -> T?): T {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            runCatching(probe).getOrNull()?.let { return it }
            Thread.sleep(500)
        }
        throw AssertionError("Timed out waiting for $what")
    }

    private companion object {
        const val SHEET_BUDGET_MS = 200L
        const val MENU_ATTEMPTS = 3
        const val MEDIA_INSERT_ATTEMPTS = 3
        const val SEARCH_PILL = "Buscar en Bento"
    }
}
