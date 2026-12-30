package dev.bento.app

import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.media.ExifInterface
import android.net.Uri
import android.provider.MediaStore
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import dev.bento.api.generated.AssetResponse
import java.io.File
import java.text.NumberFormat
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.runBlocking

/**
 * MediaStore seeding for the photo backup journeys (testing/android-journeys.md P1-P12): JPEGs with chosen bytes, EXIF
 * and file name in a chosen `RELATIVE_PATH` (the bucket the backend classifies by path). Items are inserted by the app
 * process itself (the androidTest runs in it), so it may overwrite them in place (P12) and hand them to the upload
 * coordinator (P9). [cleanup] removes everything this seeder inserted.
 */
internal class MediaSeeder(private val context: Context) {
    private val inserted = mutableListOf<Uri>()
    private var made = 0

    /** A unique JPEG (distinct bytes per call) with [exif] attributes written by the framework ExifInterface. */
    fun jpeg(label: String, exif: Map<String, String> = emptyMap(), width: Int = 320, height: Int = 240): ByteArray {
        made += 1
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        Canvas(bitmap).apply {
            drawColor(
                Color.rgb(
                    (made * 37 + label.hashCode()) and 0xff,
                    (made * 91) and 0xff,
                    (label.length * 53 + made) and 0xff
                )
            )
            drawText("$label #$made ${System.nanoTime()}", 12f, height / 2f, Paint().apply { textSize = 22f })
        }
        val file = File(context.cacheDir, "seed-${System.nanoTime()}.jpg")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it) }
        bitmap.recycle()
        if (exif.isNotEmpty()) {
            ExifInterface(file.absolutePath).apply {
                exif.forEach { (tag, value) -> setAttribute(tag, value) }
                saveAttributes()
            }
        }
        return file.readBytes().also { file.delete() }
    }

    /** Inserts [bytes] as `RELATIVE_PATH/displayName`; returns the `content://media/external/images/media/<id>` URI. */
    fun insert(relativePath: String, displayName: String, bytes: ByteArray, mime: String = "image/jpeg"): Uri {
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, displayName)
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            put(MediaStore.MediaColumns.RELATIVE_PATH, relativePath)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val collection = MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val uri =
            context.contentResolver.insert(collection, values) ?: error("MediaStore refused $relativePath$displayName")
        context.contentResolver.openOutputStream(uri)!!.use { it.write(bytes) }
        context.contentResolver.update(
            uri,
            ContentValues().apply {
                put(MediaStore.MediaColumns.IS_PENDING, 0)
            },
            null,
            null
        )
        inserted += uri
        return ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, ContentUris.parseId(uri))
    }

    fun photo(relativePath: String, displayName: String, exif: Map<String, String> = emptyMap()): Uri =
        insert(relativePath, displayName, jpeg(displayName, exif))

    /** An edit in the phone's gallery: same MediaStore id, new bytes (D4). */
    fun overwrite(uri: Uri, bytes: ByteArray) {
        context.contentResolver.openOutputStream(uri, "wt")!!.use { it.write(bytes) }
    }

    /** Items (images and videos) and their bytes in [relativePath] as MediaStore reports them (all owners). */
    fun bucketTotals(relativePath: String): Pair<Int, Long> {
        val files = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL)
        val selection = "${MediaStore.MediaColumns.RELATIVE_PATH} = ? AND " +
            "${MediaStore.Files.FileColumns.MEDIA_TYPE} IN (?, ?)"
        val args = arrayOf(
            relativePath,
            MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE.toString(),
            MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO.toString()
        )
        return context.contentResolver.query(
            files,
            arrayOf(MediaStore.MediaColumns.SIZE),
            selection,
            args,
            null
        )?.use { c ->
            var bytes = 0L
            while (c.moveToNext()) bytes += c.getLong(0)
            c.count to bytes
        } ?: (0 to 0L)
    }

    fun cleanup() {
        inserted.forEach { runCatching { context.contentResolver.delete(it, null, null) } }
        inserted.clear()
    }

    companion object {
        const val CAMERA = "DCIM/Camera/"
        const val SCREENSHOTS = "Pictures/Screenshots/"
        const val WHATSAPP = "Pictures/WhatsApp Images/"

        private val exifFormat = DateTimeFormatter.ofPattern("yyyy:MM:dd HH:mm:ss")

        /** EXIF capture time (local wall time), with `OffsetTimeOriginal` when [offset] is given ("-05:00"). */
        fun taken(local: LocalDateTime, offset: String? = null): Map<String, String> = buildMap {
            put("DateTimeOriginal", local.format(exifFormat))
            put("DateTime", local.format(exifFormat))
            if (offset != null) {
                put("OffsetTimeOriginal", offset)
                put("OffsetTime", offset)
            }
            put("Make", "Bento")
            put("Model", "Journey")
        }
    }
}

/** Every photo-mode asset of [space]'s live timeline ("Mi espacio" by default), newest first (paged, at most [max]). */
internal fun Journey.timelineAssets(max: Int = 3_000, space: String? = null): List<AssetResponse> = runBlocking {
    val out = mutableListOf<AssetResponse>()
    var cursor: String? = null
    do {
        val page = phone.photosTimeline(cursor = cursor, limit = 200, space = space)
        page.groups.forEach { out += it.assets }
        cursor = page.nextCursor
    } while (cursor != null && out.size < max)
    out
}

/** Ids in the Papelera. */
internal fun Journey.trashIds(): Set<String> = runBlocking {
    phone.listTrash(limit = 200).items.map { it.id }.toSet()
}

// Onboarding and "Elige qué respaldar" -------------------------------------------------------------------------

/** Onboarding up to "Elige qué respaldar" (media access is granted, so `Respaldar fotos` opens it directly). */
internal fun Journey.toChooser(signIn: Journey.() -> Unit = { signInWithPhone() }) {
    launch()
    waitText("Empezar con respaldo en Telegram", 90_000)
    tap("Empezar con respaldo en Telegram")
    signIn()
    waitText("Respalda este teléfono", 180_000)
    tap("Respaldar fotos")
    waitText("Elige qué respaldar", 60_000)
}

internal fun Journey.applyChooser(label: String) {
    waitFor(hasText(label) and hasClickAction(), 30_000, merged = true)
    compose.onNode(hasText(label) and hasClickAction()).performClick()
}

/** `backup.choose.primary` in Spanish ("many" is only for millions). */
internal fun primaryLabel(count: Int): String =
    if (count == 1) "Respaldar 1 elemento" else "Respaldar ${count.es()} elementos"

internal fun Int.es(): String = NumberFormat.getIntegerInstance(Locale.forLanguageTag("es-ES")).format(this)

internal fun Journey.finishOnboarding() {
    tap("Más tarde", 60_000)
    tap("Ir a mis fotos", 30_000)
    inLibrary()
}

/** First run with the backup left for later, up to the library; [seeded] as in [Journey.signInWithPhone]. */
internal fun Journey.firstRunWithoutBackup(seeded: String? = null) {
    launch()
    waitText("Empezar con respaldo en Telegram", 90_000)
    tap("Empezar con respaldo en Telegram")
    signInWithPhone(seeded)
    waitText("Respalda este teléfono", 180_000)
    tap("Ahora no", 90_000)
    finishOnboarding()
}

/** Detalles from the viewer's overflow (the chrome shows on a tap when hidden). */
internal fun Journey.openViewerInfo() {
    waitFor(hasTestTag("viewer:pager"), 30_000)
    if (compose.onAllNodes(hasContentDescription("Más opciones")).fetchSemanticsNodes().isEmpty()) {
        val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        device.click(device.displayWidth / 2, device.displayHeight / 2)
    }
    waitFor(hasContentDescription("Más opciones"), 10_000)
    compose.onNode(hasContentDescription("Más opciones") and hasClickAction()).performClick()
    tap("Detalles", 10_000)
    waitFor(hasTestTag("viewer:info"), 10_000)
}

/** The folder row (toggleable, labelled "name, N elementos, size…"). */
internal fun Journey.chooserRowNode(name: String): SemanticsNodeInteraction = compose.onNode(folderRow(name))

internal fun Journey.chooserRow(name: String): SemanticsNodeInteraction = chooserRowNode(name).performScrollTo()

/** Other folders beyond the first five sit behind "Ver todas (N)". */
internal fun Journey.reveal(name: String) {
    if (compose.onAllNodes(folderRow(name)).fetchSemanticsNodes().isNotEmpty()) return
    compose.onNode(hasText("Ver todas", substring = true) and hasClickAction()).performScrollTo().performClick()
    waitFor(folderRow(name), 10_000)
}

private fun folderRow(name: String): SemanticsMatcher =
    hasContentDescription("$name,", substring = true) and isToggleable()

internal fun shellCommand(command: String): String = InstrumentationRegistry
    .getInstrumentation()
    .uiAutomation
    .executeShellCommand(command)
    .use { fd -> android.os.ParcelFileDescriptor.AutoCloseInputStream(fd).bufferedReader().readText() }

/** Polls [probe] every [stepMs] until it returns a non-null, non-false value. */
internal fun <T : Any> awaitValue(what: String, timeoutMs: Long = 60_000, stepMs: Long = 500, probe: () -> T?): T {
    val deadline = System.currentTimeMillis() + timeoutMs
    var last: Throwable? = null
    while (System.currentTimeMillis() < deadline) {
        val value = runCatching(probe).onFailure { last = it }.getOrNull()
        if (value != null && value != false) return value
        Thread.sleep(stepMs)
    }
    throw AssertionError("Timed out waiting for $what", last)
}
