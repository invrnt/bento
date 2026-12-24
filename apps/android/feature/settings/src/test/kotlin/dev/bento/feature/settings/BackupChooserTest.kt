package dev.bento.feature.settings

import dev.bento.api.generated.BackupSuggestionResponse
import dev.bento.designsystem.component.SpaceBackupFolder
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pure rules of "Elige qué respaldar": order, sections, defaults, summary, plan and the worker mirror. */
class BackupChooserTest {
    private fun s(
        id: String?,
        label: String,
        kind: String,
        count: Long,
        isNew: Boolean = false
    ) = BackupSuggestionResponse(
        bucketId = id,
        bucketKind = kind,
        count = count,
        isNew = isNew,
        kind = BackupRepository.MEDIA_STORE,
        label = label,
        path = "media_store:${id ?: "camera"}",
        recommended = kind == "camera",
        sizeBytes = count * 1_000
    )

    private fun row(
        key: String,
        kind: BucketKind,
        count: Int,
        sourceId: String? = null,
        enabled: Boolean = false,
        sinceMs: Long? = null
    ) =
        BucketRow(
            key = key,
            bucketId = key,
            name = key,
            kind = kind,
            count = count,
            sizeBytes = count * 1_000L,
            recommended = kind == BucketKind.Camera,
            sourceId = sourceId,
            enabled = enabled,
            sinceMs = sinceMs
        )

    @Test
    fun `a folder has a destination while it is backed up or an ended space left it waiting`() {
        val camera = row("b_cam", BucketKind.Camera, 10, sourceId = "s_1", enabled = true, sinceMs = 5)
        assertEquals(SpaceBackupFolder("s_1", "b_cam", "personal", sinceMs = 5), camera.destination)
        assertEquals(null, camera.copy(sourceId = null).destination)
        val off = camera.copy(enabled = false)
        assertEquals(null, off.destination)
        assertEquals(3L, off.copy(spaceEndedFiles = 3).destination?.endedFiles)
        assertEquals("space_ended", off.copy(error = "space_ended").destination?.error)
    }

    @Test
    fun `recommended first, then screenshots, then by count`() {
        val rows = BackupChooser.rows(
            listOf(
                s("b_wa", "WhatsApp Images", "messaging", 6104),
                s("b_dl", "Descargas", "downloads", 95),
                s("b_shots", "Capturas de pantalla", "screenshots", 880),
                s("b_cam", "Cámara", "camera", 3412)
            ),
            emptyList()
        )
        assertEquals(listOf("b_cam", "b_shots", "b_wa", "b_dl"), rows.map { it.key })
        assertEquals(BucketKind.Messaging, rows[2].kind)
    }

    @Test
    fun `placeholder camera row has its own key and no overflow source`() {
        val rows = BackupChooser.rows(listOf(s(null, "Cámara", "camera", 0)), emptyList())
        assertTrue(rows.single().placeholder)
        assertEquals(BucketRow.CAMERA_KEY, rows.single().key)
    }

    @Test
    fun `only the camera is preselected until backup is set up`() {
        val rows =
            listOf(
                row("cam", BucketKind.Camera, 10),
                row("shots", BucketKind.Screenshots, 5),
                row("wa", BucketKind.Messaging, 9)
            )
        val draft = BackupChooser.initial(rows, BackupPolicy())
        assertEquals(listOf("cam"), rows.filter { draft.on(it) }.map { it.key })
        val configured = rows.map { if (it.key == "wa") it.copy(sourceId = "s", enabled = true) else it }
        val saved = BackupChooser.initial(configured, BackupPolicy())
        assertEquals(listOf("wa"), configured.filter { saved.on(it) }.map { it.key })
    }

    @Test
    fun `long tail hides behind see all but keeps chosen and new folders`() {
        val others = (1..8).map { row("o$it", BucketKind.Apps, 100 - it) }
        val rows = listOf(row("cam", BucketKind.Camera, 10)) + others
        var draft = BackupChooser.initial(rows, BackupPolicy())
        var sections = BackupChooser.sections(rows, draft)
        assertEquals(5, sections.others.size)
        assertEquals(3, sections.hidden)
        draft = BackupChooser.toggle(draft, others.last(), true)
        sections = BackupChooser.sections(rows, draft)
        assertEquals(6, sections.others.size)
        assertEquals(2, sections.hidden)
        sections = BackupChooser.sections(rows, draft.copy(expanded = true))
        assertEquals(8, sections.others.size)
        assertEquals(0, sections.hidden)
    }

    @Test
    fun `summary counts only folders that back up what is already there`() {
        val rows = listOf(row("cam", BucketKind.Camera, 10), row("wa", BucketKind.Messaging, 900))
        var draft = BackupChooser.initial(rows, BackupPolicy())
        draft = BackupChooser.toggle(draft, rows[1], true, BackupSince.NewFromToday)
        assertEquals(ChooserSummary(10, 10_000, 2), BackupChooser.summary(rows, draft))
    }

    @Test
    fun `plan adds, patches and follows the camera intent`() {
        val today = 1_000L
        val rows = listOf(
            row("cam", BucketKind.Camera, 10, sourceId = "s_cam", enabled = true),
            row("wa", BucketKind.Messaging, 900, sourceId = "s_wa", enabled = true, sinceMs = 500),
            row("dl", BucketKind.Downloads, 9)
        )
        var draft = BackupChooser.initial(rows, BackupPolicy())
        assertFalse(BackupChooser.changed(rows, draft, BackupPolicy(), today))
        draft = BackupChooser.toggle(draft, rows[0], false)
        draft = BackupChooser.setSince(draft, rows[1], BackupSince.All)
        draft = BackupChooser.toggle(draft, rows[2], true, BackupSince.NewFromToday)
        assertEquals(
            listOf(
                ChooserOp.Update("s_cam", enabled = false, sinceMs = null),
                ChooserOp.Update("s_wa", enabled = null, sinceMs = 0L),
                ChooserOp.Add("dl", "dl", today),
                ChooserOp.CameraAuto(false)
            ),
            BackupChooser.plan(rows, draft, BackupPolicy(cameraAuto = true), today)
        )
    }

    @Test
    fun `turning off asks only for active folders, start point only for large non-camera ones`() {
        assertTrue(BackupChooser.confirmsOff(row("cam", BucketKind.Camera, 1, sourceId = "s", enabled = true)))
        assertFalse(BackupChooser.confirmsOff(row("cam", BucketKind.Camera, 1)))
        assertTrue(BackupChooser.asksSince(row("wa", BucketKind.Messaging, 501)))
        assertFalse(BackupChooser.asksSince(row("wa", BucketKind.Messaging, 500)))
        assertFalse(BackupChooser.asksSince(row("cam", BucketKind.Camera, 5000)))
    }

    @Test
    fun `mirror counts active folders and the waiting camera intent`() {
        val placeholder = BucketRow(BucketRow.CAMERA_KEY, null, "Cámara", BucketKind.Camera, 0, recommended = true)
        assertEquals(
            true to 1,
            BackupChooser.mirror(listOf(placeholder), BackupPolicy(cameraAuto = true), MediaAccess.Full)
        )
        assertEquals(
            false to 0,
            BackupChooser.mirror(listOf(placeholder), BackupPolicy(cameraAuto = false), MediaAccess.Full)
        )
        assertEquals(
            false to 0,
            BackupChooser.mirror(listOf(placeholder), BackupPolicy(cameraAuto = true), MediaAccess.Denied)
        )
        val active = row("wa", BucketKind.Messaging, 3, sourceId = "s", enabled = true)
        assertEquals(
            true to 1,
            BackupChooser.mirror(listOf(active), BackupPolicy(cameraAuto = false), MediaAccess.Denied)
        )
    }

    @Test
    fun `folders that appeared after the draft keep their saved state, the camera takes the placeholder's`() {
        val draft = ChooserDraft(mapOf(BucketRow.CAMERA_KEY to FolderChoice(on = true), "wa" to FolderChoice(false)))
        val rows = listOf(
            row("cam", BucketKind.Camera, 1),
            row("shots", BucketKind.Screenshots, 5, sourceId = "s_shots", enabled = true),
            row("wa", BucketKind.Messaging, 9, sourceId = "s_wa", enabled = true)
        )
        val kept = BackupChooser.keepUnlisted(draft, rows)
        assertEquals(listOf("cam", "shots"), rows.filter { kept.on(it) }.map { it.key })
        assertEquals(draft, BackupChooser.keepUnlisted(draft, rows.filter { it.key == "wa" }))
    }

    @Test
    fun `today starts at local midnight`() {
        val zone = ZoneId.of("America/Bogota")
        val evening = java.time.ZonedDateTime.of(2026, 11, 29, 21, 30, 0, 0, zone).toInstant().toEpochMilli()
        val midnight = java.time.ZonedDateTime.of(2026, 11, 29, 0, 0, 0, 0, zone).toInstant().toEpochMilli()
        assertEquals(midnight, BackupChooser.todayStart(evening, zone))
    }
}
