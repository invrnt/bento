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
import androidx.test.platform.app.InstrumentationRegistry
import dev.bento.api.generated.AssetResponse
import java.io.File
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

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

/** Every photo-mode asset of the live timeline, newest first (paged, at most [max]). */
internal fun Journey.timelineAssets(max: Int = 3_000): List<AssetResponse> = runBlocking {
    val out = mutableListOf<AssetResponse>()
    var cursor: String? = null
    do {
        val page = phone.photosTimeline(cursor = cursor, limit = 200)
        page.groups.forEach { out += it.assets }
        cursor = page.nextCursor
    } while (cursor != null && out.size < max)
    out
}

/** Ids in the Papelera. */
internal fun Journey.trashIds(): Set<String> = runBlocking {
    phone.listTrash(limit = 200).jsonObject["items"]!!.jsonArray.map {
        it.jsonObject["id"]!!.jsonPrimitive.content
    }.toSet()
}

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
