package dev.bento.feature.photos.benchmark

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.media.ExifInterface
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import dev.bento.benchmark.common.BentoDevice
import dev.bento.benchmark.common.LibrarySeeder
import java.io.File
import java.net.URLEncoder
import java.security.MessageDigest
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.regex.Pattern
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Fotos journeys P4, P6 and P11 of the photo backup program (testing/android-journeys.md, docs/design/photo-backup.md
 * "New journeys") on the real app (embedded engine, fake Telegram cloud), driven from this process like
 * PhotosJourneysTest. Media enters through the real upload API (photo mode, no folder → AUTO placement).
 *
 * Not automatable here: the "web and a second device" halves of P4 (need the web app / a second paired device);
 * P5 (desktop folder backup), P7 (two phones), P10 (reboot), P13 (web): see PhotoBackupJourneysTest's header.
 */
@RunWith(AndroidJUnit4::class)
class PhotoGalleryJourneysTest {
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val tile = Pattern.compile("photos:tile:.*")
    private val stamp = System.currentTimeMillis() % 1_000_000
    private val bogota = ZoneId.of("America/Bogota")

    @Before
    fun spanish() {
        BentoDevice.spanish()
    }

    // Journeys ------------------------------------------------------------------------------------------------

    /**
     * P4. Evening photo at 21:30 in Bogotá (EXIF with `OffsetTimeOriginal -05:00`, i.e. 02:30 UTC the next day):
     * grouped under its local day in Fotos and filed in `Fotos/<año>/<YYYY-MM mes>` of that local day.
     */
    @Test
    fun p04_eveningPhotoLocalDay() {
        BentoDevice.forceStop()
        val endpoint = BentoDevice.ready()
        val day = LocalDate.now(bogota).minusDays(1)
        val local = day.atTime(21, 30)
        val name = "IMG_P4_$stamp.jpg"
        val id = upload(endpoint, name, jpeg(name, exifTaken(local, "-05:00")))
        val asset = photo(endpoint, id)
        assertEquals(
            "taken_local is the wall time lived",
            local.format(LOCAL_MINUTES),
            asset.str("taken_local")?.take(16)
        )
        assertEquals(-300, asset["taken_offset_min"]?.jsonPrimitive?.int)
        assertEquals("grouped under its local day", day.toString(), groupDate(endpoint, id))
        assertFolderOfDay(endpoint, asset, day, name)

        // On the phone: the tile sits under the header of that local day (or of its month at month density).
        BentoDevice.forceStop()
        BentoDevice.launch()
        BentoDevice.awaitEndpoint(previousPid = endpoint.pid)
        val shown = findTile(id) ?: failWithScreen("p4 tile not found")
        val header = headerAbove(shown)
        Log.i(TAG, "p4: tile $id under ${header?.resourceName}")
        assertNotNull("a header above the tile", header)
        val key = header!!.resourceName.removePrefix("photos:header:")
        assertTrue(
            "tile grouped under its local day ($day), was $key",
            key == "day:$day" || key == "month:${day.toString().take(7)}"
        )
    }

    /**
     * P4 with no offset in the EXIF: the uploading device's zone (America/Bogota) decides the local day. Skipped when
     * the emulator's zone cannot be switched from the shell.
     */
    @Test
    fun p04b_eveningPhotoDeviceZone() {
        val previous = BentoDevice.shell("getprop persist.sys.timezone").trim()
        setZone("America/Bogota")
        try {
            assumeTrue(
                "emulator zone switched to America/Bogota",
                BentoDevice.shell("getprop persist.sys.timezone").trim() == "America/Bogota"
            )
            BentoDevice.forceStop() // the engine reads the zone again on start
            val endpoint = BentoDevice.ready()
            val day = LocalDate.now(bogota).minusDays(1)
            val name = "IMG_P4b_$stamp.jpg"
            val id = upload(endpoint, name, jpeg(name, exifTaken(day.atTime(21, 30), offset = null)))
            val asset = photo(endpoint, id)
            assertEquals("exif_zone", asset.str("taken_source"))
            assertEquals(-300, asset["taken_offset_min"]?.jsonPrimitive?.int)
            assertEquals(day.toString(), groupDate(endpoint, id))
            assertFolderOfDay(endpoint, asset, day, name)
        } finally {
            if (previous.isNotEmpty()) setZone(previous)
        }
    }

    /**
     * P6. WhatsApp JPEG without EXIF: the date comes from the file name, the info sheet says "Fecha estimada por el
     * nombre del archivo · Editar"; Editar fecha moves it in the timeline (and its AUTO folder) without moving a copy
     * the person filed by hand.
     */
    @Test
    fun p06_whatsappWithoutExif() {
        BentoDevice.forceStop()
        val endpoint = BentoDevice.ready()
        val today = LocalDate.now()
        val ymd = today.format(DateTimeFormatter.BASIC_ISO_DATE)
        val name = "IMG-$ymd-WA${"%04d".format(stamp % 10_000)}.jpg"
        val id = upload(endpoint, name, jpeg(name, exif = emptyMap()))
        val asset = photo(endpoint, id)
        assertEquals("filename", asset.str("taken_source"))
        assertTrue("date_estimated", asset["date_estimated"]!!.jsonPrimitive.boolean)
        assertEquals(
            "WhatsApp names carry only the day: noon local",
            "${today}T12:00",
            asset.str("taken_local")?.take(16)
        )

        // A copy the person filed by hand in a folder of their own (placement manual).
        val folder = BentoDevice.call(
            endpoint,
            "POST",
            "/api/drive/folders",
            "{\"name\":\"P6 a mano $stamp\"}"
        )["id"]!!.jsonPrimitive.content
        val manualName = "IMG-$ymd-WA${"%04d".format((stamp + 1) % 10_000)}.jpg"
        val manualId = BentoDevice.upload(
            endpoint,
            manualName,
            "image/jpeg",
            jpeg(manualName, emptyMap()),
            folderId = folder
        )["id"]!!.jsonPrimitive.content
        assertEquals("manual", photo(endpoint, manualId).str("placement"))

        // Fotos → viewer → Detalles: the muted estimated-date line.
        BentoDevice.forceStop()
        BentoDevice.launch()
        BentoDevice.awaitEndpoint(previousPid = endpoint.pid)
        val shown = findTile(id) ?: failWithScreen("p6 tile not found")
        shown.click()
        waitRes("viewer:pager", 10_000)
        openInfo()
        val line =
            device.wait(Until.findObject(By.res("viewer:estimated-date")), 10_000)
                ?: failWithScreen("p6 no estimated-date line")
        assertEquals(
            "Fecha estimada por el nombre del archivo · Editar",
            line.text ?: line.findObject(By.textContains("Fecha estimada"))?.text
        )
        // The line opens Editar fecha y hora (the edit itself goes through the same endpoint the sheet uses).
        line.click()
        assertNotNull(
            "Editar fecha y hora opens",
            device.wait(Until.findObject(By.text("Editar fecha y hora")), 10_000)
        )
        device.pressBack()

        val moved = LocalDate.of(2024, 3, 15)
        val endpointNow = BentoDevice.awaitEndpoint()
        val edited = BentoDevice.call(
            endpointNow,
            "PATCH",
            "/api/photos/$id/date",
            "{\"taken_local\":\"${moved}T18:40:00\",\"offset_min\":-300}"
        )
        assertEquals("user", edited.str("taken_source"))
        assertFalse("no longer estimated", edited["date_estimated"]!!.jsonPrimitive.boolean)
        assertEquals("moved in the timeline", moved.toString(), groupDate(endpointNow, id))
        assertEquals(
            "AUTO photo re-filed under the new month",
            monthFolderId(moved),
            photo(endpointNow, id).str("folder_id")
        )

        BentoDevice.call(
            endpointNow,
            "PATCH",
            "/api/photos/$manualId/date",
            "{\"taken_local\":\"${moved}T18:41:00\",\"offset_min\":-300}"
        )
        assertEquals("manual copy moved in the timeline", moved.toString(), groupDate(endpointNow, manualId))
        assertEquals("manual copy stays in its folder", folder, photo(endpointNow, manualId).str("folder_id"))
    }

    /**
     * P11. Select a whole month in Fotos (most of it not loaded) → Añadir a álbum: the album holds exactly the month's
     * count from the server, and the album timeline pages through all of them.
     */
    @Test
    fun p11_selectMonthAddToAlbum() {
        BentoDevice.forceStop()
        val seeding = BentoDevice.ready()
        LibrarySeeder.ensurePhotos(seeding, BentoDevice.argument("bento.p11.seed", "600").toInt())
        val title = "P11 $stamp"
        val albumId = BentoDevice.call(
            seeding,
            "POST",
            "/api/photos/albums",
            "{\"title\":\"$title\"}"
        )["id"]!!.jsonPrimitive.content
        BentoDevice.forceStop()
        BentoDevice.launch()
        val endpoint = BentoDevice.awaitEndpoint(previousPid = seeding.pid)

        // The biggest of the newest months, so most of it is not loaded when it is selected.
        val months = BentoDevice.call(endpoint, "GET", "/api/photos/timeline/index")["months"]!!.jsonArray.map {
            it.jsonObject
        }
        val target = months.take(3).maxByOrNull { it["count"]!!.jsonPrimitive.int }!!
        val month = target["month"]!!.jsonPrimitive.content
        val expected = target["count"]!!.jsonPrimitive.int
        val grid = waitRes("photos:grid", 60_000)
        repeat(6) { grid.fling(Direction.UP, 8_000) }
        device.waitForIdle()
        val headerRes = "photos:header:month:$month"
        var header: UiObject2? = device.findObject(By.res(headerRes))
        repeat(40) {
            if (header != null) return@repeat
            grid.scroll(Direction.DOWN, 0.6f)
            device.waitForIdle(200)
            header = device.findObject(By.res(headerRes))
        }
        val top = header?.visibleBounds?.bottom ?: 0
        val first = device.findObjects(By.res(tile)).filter { it.visibleBounds.top >= top }
            .minWithOrNull(compareBy<UiObject2>({ it.visibleBounds.top }, { it.visibleBounds.left }))
            ?: failWithScreen("p11 no tile of $month")
        val firstId = first.resourceName.removePrefix("photos:tile:")
        assertEquals(
            "first tile under the header is of $month",
            month,
            (
                photo(endpoint, firstId).str("taken_local")
                    ?: ""
                ).take(7)
        )
        Log.i(TAG, "p11: month $month has $expected photos; ${device.findObjects(By.res(tile)).size} tiles on screen")

        first.longClick()
        device.waitForIdle()
        val selectDesc = Pattern.compile("Seleccionar las fotos de .*")
        val selectMonth = device.findObject(By.res(headerRes))?.findObject(By.desc(selectDesc))
            ?: device.wait(Until.findObject(By.desc(selectDesc)), 10_000)
            ?: failWithScreen("p11 no Seleccionar mes")
        selectMonth.click()
        device.waitForIdle()
        val add = device.wait(Until.findObject(By.desc("Añadir a álbum")), 5_000)
            ?: device.wait(Until.findObject(By.text("Añadir a álbum")), 5_000)
            ?: failWithScreen("p11 no Añadir a álbum")
        add.click()
        val row = device.wait(Until.findObject(By.text(title)), 15_000) ?: failWithScreen("p11 album not in the sheet")
        row.click()
        device.wait(Until.findObject(By.textContains("Añadido a")), 15_000)

        // The server holds the whole month, loaded or not.
        val deadline = System.currentTimeMillis() + 60_000
        var albumIds: List<String> = emptyList()
        while (System.currentTimeMillis() < deadline) {
            albumIds =
                BentoDevice.call(endpoint, "GET", "/api/photos/albums/$albumId")["asset_ids"]!!.jsonArray.map {
                    it.jsonPrimitive.content
                }
            if (albumIds.size >= expected) break
            Thread.sleep(500)
        }
        assertEquals("album count matches the month on the server", expected, albumIds.size)

        // Album timeline pages (filter album:<id>, shared keyset cursor).
        val paged = mutableListOf<String>()
        var cursor: String? = null
        do {
            val after = cursor?.let { "&cursor=" + URLEncoder.encode(it, "UTF-8") }.orEmpty()
            val page = BentoDevice.call(
                endpoint,
                "GET",
                "/api/photos/timeline?limit=50&filter=" + URLEncoder.encode("album:$albumId", "UTF-8") + after
            )
            page["groups"]!!.jsonArray.forEach { g ->
                g.jsonObject["assets"]!!.jsonArray.forEach {
                    paged +=
                        it.jsonObject["id"]!!.jsonPrimitive.content
                }
            }
            cursor =
                page["next_cursor"]?.takeIf {
                    it is kotlinx.serialization.json.JsonPrimitive && it.isString
                }?.jsonPrimitive?.content
        } while (cursor != null)
        assertEquals("album timeline pages through every photo once", albumIds.toSet(), paged.toSet())
        assertEquals(paged.size, paged.toSet().size)
        val albumIndex = BentoDevice.call(
            endpoint,
            "GET",
            "/api/photos/timeline/index?filter=" + URLEncoder.encode("album:$albumId", "UTF-8")
        )
        assertEquals(expected, albumIndex["months"]!!.jsonArray.sumOf { it.jsonObject["count"]!!.jsonPrimitive.int })
    }

    // Helpers -------------------------------------------------------------------------------------------------

    private fun upload(endpoint: BentoDevice.Endpoint, name: String, bytes: ByteArray): String =
        BentoDevice.upload(endpoint, name, "image/jpeg", bytes)["id"]!!.jsonPrimitive.content

    private fun photo(endpoint: BentoDevice.Endpoint, id: String): JsonObject = BentoDevice.call(
        endpoint,
        "GET",
        "/api/photos/$id"
    )

    private fun JsonObject.str(key: String): String? =
        this[key]?.takeIf { it is kotlinx.serialization.json.JsonPrimitive && it.isString }?.jsonPrimitive?.content

    /** The timeline group (local day) that holds [id], paging from the newest. */
    private fun groupDate(endpoint: BentoDevice.Endpoint, id: String): String? {
        var cursor: String? = null
        repeat(40) {
            val after = cursor?.let { "&cursor=" + URLEncoder.encode(it, "UTF-8") }.orEmpty()
            val page = BentoDevice.call(endpoint, "GET", "/api/photos/timeline?limit=200$after")
            page["groups"]!!.jsonArray.map { it.jsonObject }.forEach { g ->
                if (g["assets"]!!.jsonArray.any {
                        it.jsonObject["id"]!!.jsonPrimitive.content == id
                    }
                ) {
                    return g["date"]!!.jsonPrimitive.content
                }
            }
            cursor =
                page["next_cursor"]?.takeIf {
                    it is kotlinx.serialization.json.JsonPrimitive && it.isString
                }?.jsonPrimitive?.content
                    ?: return null
        }
        return null
    }

    /** `Fotos/<YYYY>/<YYYY-MM mes>` of [day]: deterministic id and the breadcrumb names; the file is listed there. */
    private fun assertFolderOfDay(endpoint: BentoDevice.Endpoint, asset: JsonObject, day: LocalDate, name: String) {
        val folderId = asset.str("folder_id")
        assertEquals("filed in the month of the local day", monthFolderId(day), folderId)
        val listing = BentoDevice.call(endpoint, "GET", "/api/drive/items?folder_id=$folderId&limit=200")
        val crumbs = listing["breadcrumbs"]?.jsonArray.orEmpty().map { it.jsonObject["name"]!!.jsonPrimitive.content }
        val month = "%s %s".format(day.toString().take(7), MONTHS[day.monthValue - 1])
        assertEquals("breadcrumbs $crumbs", listOf("Fotos", day.year.toString(), month), crumbs.takeLast(3))
        assertTrue(
            "$name listed in $month",
            listing["items"]!!.jsonArray.any { it.jsonObject["name"]?.jsonPrimitive?.content == name }
        )
    }

    /** `domain/photo_layout.py` `photo_folder_ids(local_date)[2]`. */
    private fun monthFolderId(day: LocalDate): String {
        val digest = MessageDigest.getInstance(
            "SHA-256"
        ).digest("bento/photo-layout/v1/${day.toString().take(7)}".toByteArray())
        return "folder_" + digest.joinToString("") { "%02x".format(it) }.take(32)
    }

    private fun exifTaken(local: LocalDateTime, offset: String?): Map<String, String> = buildMap {
        val text = local.format(DateTimeFormatter.ofPattern("yyyy:MM:dd HH:mm:ss"))
        put("DateTimeOriginal", text)
        put("DateTime", text)
        if (offset != null) {
            put("OffsetTimeOriginal", offset)
            put("OffsetTime", offset)
        }
        put("Make", "Bento")
        put("Model", "Journey")
    }

    /** A unique small JPEG; [exif] empty means no EXIF block at all (Bitmap.compress writes none). */
    private fun jpeg(label: String, exif: Map<String, String>): ByteArray {
        val dir = File(InstrumentationRegistry.getInstrumentation().context.cacheDir, "gallery").apply { mkdirs() }
        val bitmap = Bitmap.createBitmap(160, 120, Bitmap.Config.ARGB_8888)
        Canvas(bitmap).apply {
            drawColor(
                android.graphics.Color.HSVToColor(floatArrayOf((label.hashCode() and 0xff).toFloat(), 0.4f, 0.8f))
            )
            drawText("$label ${System.nanoTime()}", 6f, 60f, Paint().apply { textSize = 12f })
        }
        val file = File(dir, "g-${System.nanoTime()}.jpg")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, 85, it) }
        bitmap.recycle()
        if (exif.isNotEmpty()) {
            ExifInterface(file.absolutePath).apply {
                exif.forEach { (tag, value) -> setAttribute(tag, value) }
                saveAttributes()
            }
        }
        return file.readBytes().also { file.delete() }
    }

    private fun setZone(zone: String) {
        BentoDevice.shell("settings put global auto_time_zone 0")
        BentoDevice.shell("service call alarm 3 s16 $zone")
        Thread.sleep(1_000)
    }

    /** Scrolls Fotos to the top, then down until the tile of [id] is on screen. */
    private fun findTile(id: String): UiObject2? {
        val grid = waitRes("photos:grid", 60_000)
        repeat(6) { grid.fling(Direction.UP, 8_000) }
        device.waitForIdle()
        repeat(25) {
            device.findObject(By.res("photos:tile:$id"))?.let { return it }
            grid.scroll(Direction.DOWN, 0.7f)
            device.waitForIdle(200)
        }
        return device.findObject(By.res("photos:tile:$id"))
    }

    /** The nearest day/month header whose bottom is above [tile] (sticky header excluded). */
    private fun headerAbove(tile: UiObject2): UiObject2? =
        device.findObjects(By.res(Pattern.compile("photos:header:(day|month):.*")))
            .filter { it.visibleBounds.bottom <= tile.visibleBounds.top + 4 }
            .maxByOrNull { it.visibleBounds.bottom }

    /** Info sheet: swipe up at fit zoom, or Detalles in the overflow. */
    private fun openInfo() {
        device.swipe(
            device.displayWidth / 2,
            device.displayHeight * 3 / 4,
            device.displayWidth / 2,
            device.displayHeight / 4,
            20
        )
        if (device.wait(Until.findObject(By.res("viewer:info")), 3_000) != null) return
        if (device.findObject(By.desc("Más opciones")) ==
            null
        ) {
            device.click(device.displayWidth / 2, device.displayHeight / 2)
        }
        (device.wait(Until.findObject(By.desc("Más opciones")), 5_000) ?: failWithScreen("no Más opciones")).click()
        (device.wait(Until.findObject(By.text("Detalles")), 5_000) ?: failWithScreen("no Detalles")).click()
        waitRes("viewer:info", 5_000)
    }

    private fun waitRes(res: String, timeoutMs: Long = 20_000): UiObject2 {
        repeat(3) { device.findObject(By.text("Wait"))?.click() }
        return device.wait(Until.findObject(By.res(res)), timeoutMs) ?: failWithScreen("no $res on screen")
    }

    private fun failWithScreen(message: String): Nothing {
        val dir = "/sdcard/Android/media/dev.bento.feature.photos.benchmark"
        val name = message.replace(Regex("[^A-Za-z0-9]+"), "-")
        BentoDevice.shell("mkdir -p $dir")
        BentoDevice.shell("screencap -p $dir/$name.png")
        BentoDevice.shell("uiautomator dump $dir/$name.xml")
        error(message)
    }

    private companion object {
        const val TAG = "BentoJourney"
        val LOCAL_MINUTES: DateTimeFormatter = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm")
        val MONTHS = listOf(
            "enero", "febrero", "marzo", "abril", "mayo", "junio",
            "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"
        )
    }
}
