package dev.bento.data

import androidx.paging.testing.asSnapshot
import dev.bento.api.generated.PhotoBulkRequest
import dev.bento.testing.FakeApiTransport
import java.time.LocalDate
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private fun photoJson(
    id: String,
    favorite: Boolean = false,
    rotation: Int = 0,
    takenLocal: String? = "2026-03-10T21:30:00"
) =
    """{"id":"$id","filename":"$id.jpg","kind":"photo","mime_type":"image/jpeg",""" +
        """"mode":"photos","processing_state":"ready",""" +
        """"sha256":"x","size_bytes":10,"created_at":"2026-03-11T02:30:00Z","favorite":$favorite,"folder_id":null,""" +
        """"rotation":$rotation,"taken_local":${takenLocal?.let { "\"$it\"" } ?: "null"},"taken_offset_min":-300,""" +
        """"updated_at":"2026-03-11T02:30:00Z"}"""

private fun page(date: String, ids: List<String>) =
    """{"groups":[{"date":"$date","assets":[${ids.joinToString(",") { photoJson(it) }}]}],"next_cursor":null}"""

private fun index(count: Int) = """{"months":[{"month":"2026-03","count":$count,"first_cursor":"k.m"}]}"""

class TimelineFilterTest {
    @Test
    fun `wire strings round-trip`() {
        val filters = listOf(
            TimelineFilter.All,
            TimelineFilter.Favorites,
            TimelineFilter.Videos,
            TimelineFilter.Screenshots,
            TimelineFilter.Motion,
            TimelineFilter.Album("al1"),
            TimelineFilter.Device("dev_9")
        )
        assertEquals(
            listOf("all", "favorites", "videos", "screenshots", "motion", "album:al1", "device:dev_9"),
            filters.map { it.wire }
        )
        filters.forEach { assertEquals(it, TimelineFilter.parse(it.wire)) }
        assertNull(TimelineFilter.parse("album:"))
        assertNull(TimelineFilter.parse("raw"))
        assertNull(TimelineFilter.parse(null))
    }

    @Test
    fun `selection bounds cover one day or one month with an exclusive older bound`() {
        assertEquals("2026-03-10" to "2026-03-09", SelectionBounds.day("2026-03-10"))
        assertEquals("2024-03-01" to "2024-02-29", SelectionBounds.day("2024-03-01"))
        assertEquals("2026-03" to "2026-02", SelectionBounds.month("2026-03"))
        assertEquals("2026-01" to "2025-12", SelectionBounds.month("2026-01"))
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class InvalidationsCoalescingTest {
    @Test
    fun `timeline topics are coalesced to one per window, others pass at once`() = runTest {
        val invalidations =
            Invalidations(backgroundScope, timelineWindowMs = 2_000, clock = { testScheduler.currentTime })
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launch { invalidations.topics.collect { seen += it } }
        testScheduler.runCurrent()

        invalidations.invalidate(Topic.TIMELINE, Topic.DRIVE)
        testScheduler.runCurrent()
        assertEquals(listOf(setOf(Topic.DRIVE), setOf(Topic.TIMELINE)), seen)

        repeat(10) {
            invalidations.invalidate(Topic.TIMELINE_CONTENT)
            advanceTimeBy(100)
        }
        invalidations.invalidate(Topic.TIMELINE, Topic.ALBUMS)
        testScheduler.runCurrent()
        assertEquals("non-timeline topics are never delayed", setOf(Topic.ALBUMS), seen.last())
        assertEquals(3, seen.size)

        advanceTimeBy(2_000)
        testScheduler.runCurrent()
        assertEquals(4, seen.size)
        assertEquals("one merged trailing emission", setOf(Topic.TIMELINE_CONTENT, Topic.TIMELINE), seen.last())

        advanceTimeBy(5_000)
        assertEquals(4, seen.size)
    }

    @Test
    fun `without a scope nothing is delayed`() = runTest {
        val invalidations = Invalidations()
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launch { invalidations.topics.collect { seen += it } }
        testScheduler.runCurrent()
        repeat(3) { invalidations.invalidate(Topic.TIMELINE) }
        testScheduler.runCurrent()
        assertEquals(3, seen.size)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class PhotoTimelineRepositoryTest {
    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport()
    private val invalidations = Invalidations()

    private fun repository(scope: CoroutineScope) = TimelineRepository(
        transport.endpoints(),
        invalidations,
        UiCache(temp.root, "1"),
        scope
    )

    @Test
    fun `a filtered positional timeline sends its filter to both endpoints and is never UI cached`() = runTest {
        transport.on("GET /api/photos/timeline") { page("2026-03-10", listOf("a", "b")) }
        transport.on("GET /api/photos/timeline/index") { index(2) }
        val repo = repository(backgroundScope)
        val keys = repo.positionalTimeline(TimelineFilter.Album("al1")).asSnapshot().map { it.key }
        assertEquals(listOf("day:2026-03-10", "asset:a", "asset:b"), keys)
        assertEquals("album:al1", transport.calls.first { it.path == "/api/photos/timeline/index" }.query["filter"])
        assertTrue(
            transport.calls.filter {
                it.path == "/api/photos/timeline"
            }.all { it.query["filter"] == "album:al1" }
        )
        assertEquals(2, repo.layoutOf(TimelineFilter.Album("al1")).value.total)
        assertNull("only Todas fills the first-screen cache", repo.cachedFirstScreen())

        repo.positionalTimeline(TimelineFilter.All).asSnapshot()
        assertEquals(listOf("a", "b"), repo.cachedFirstScreen()!!.map { it.id })
    }

    @Test
    fun `the month index is refetched after TIMELINE, not after TIMELINE_CONTENT`() = runTest {
        transport.on("GET /api/photos/timeline") { page("2026-03-10", listOf("a", "b")) }
        transport.on("GET /api/photos/timeline/index") { index(2) }
        val repo = repository(backgroundScope)
        repo.positionalTimeline().asSnapshot()
        testScheduler.runCurrent()
        assertEquals(1, transport.count("GET /api/photos/timeline/index"))

        invalidations.invalidate(Topic.TIMELINE_CONTENT)
        testScheduler.runCurrent()
        repo.positionalTimeline().asSnapshot()
        assertEquals(1, transport.count("GET /api/photos/timeline/index"))

        val published = repo.layout.value
        invalidations.invalidate(Topic.TIMELINE)
        testScheduler.runCurrent()
        repo.positionalTimeline().asSnapshot()
        assertEquals(2, transport.count("GET /api/photos/timeline/index"))
        assertTrue("unchanged counts keep the published layout", published === repo.layout.value)
    }

    @Test
    fun `select sends the filter and bounds`() = runTest {
        transport.on("POST /api/photos/selection") { """{"selection_id":"sel_1","count":42}""" }
        val (from, to) = SelectionBounds.month("2026-03")
        val selection = repository(backgroundScope).select(TimelineFilter.Favorites, from, to)
        assertEquals("sel_1", selection.selectionId)
        assertEquals(42L, selection.count)
        assertEquals(
            """{"filter":"favorites","from_local":"2026-03","to_local":"2026-02"}""",
            transport.calls.last().body
        )
    }

    @Test
    fun `bulk favorite by ids is optimistic and undo sends the opposite action`() = runTest {
        transport.on("GET /api/photos/timeline") { page("2026-03-10", listOf("a", "b")) }
        transport.on("POST /api/photos/bulk") { """{"count":2}""" }
        val repo = repository(backgroundScope)
        val undo = repo.bulk(PhotoBulkRequest(action = PhotoBulkActions.FAVORITE, assetIds = listOf("a")))
        val photos = repo.timeline().asSnapshot().filterIsInstance<TimelineEntry.Photo>().associate {
            it.asset.id to
                it.asset.favorite
        }
        assertEquals(mapOf("a" to true, "b" to false), photos)
        assertTrue(undo.canUndo)
        undo.undo()
        assertEquals("""{"action":"unfavorite","asset_ids":["a"]}""", transport.calls.last().body)
    }

    @Test
    fun `trashing a selection waits for the server and cannot be undone`() = runTest {
        transport.on("POST /api/photos/bulk") { """{"count":300}""" }
        val undo = repository(
            backgroundScope
        ).bulk(PhotoBulkRequest(action = PhotoBulkActions.TRASH, selectionId = "sel_1"))
        assertFalse(undo.canUndo)
        undo.undo()
        assertEquals(1, transport.calls.size)
        assertEquals("""{"action":"trash","selection_id":"sel_1"}""", transport.calls.single().body)
    }

    @Test
    fun `shift_date undo shifts back`() = runTest {
        transport.on("POST /api/photos/bulk") { """{"count":3}""" }
        val undo = repository(backgroundScope).bulk(
            PhotoBulkRequest(action = PhotoBulkActions.SHIFT_DATE, selectionId = "sel_1", deltaMinutes = 60)
        )
        undo.undo()
        assertEquals(
            """{"action":"shift_date","delta_minutes":-60,"selection_id":"sel_1"}""",
            transport.calls.last().body
        )
    }

    @Test
    fun `rotate is applied at once and undo rotates back`() = runTest {
        transport.on("GET /api/photos/timeline") { page("2026-03-10", listOf("a")) }
        transport.on("POST /api/photos/a/rotate") { call ->
            photoJson("a", rotation = if (call.body!!.contains("-90")) 0 else 90)
        }
        val repo = repository(backgroundScope)
        val undo = repo.rotate("a", 90)
        val rotated = repo.timeline().asSnapshot().filterIsInstance<TimelineEntry.Photo>().single().asset
        assertEquals(90L, rotated.rotation)
        assertEquals("""{"degrees":90}""", transport.calls.first { it.path == "/api/photos/a/rotate" }.body)
        undo.undo()
        assertEquals("""{"degrees":-90}""", transport.calls.last().body)
    }

    @Test
    fun `editDate sends the local time and undo restores the previous one`() = runTest {
        transport.on("GET /api/photos/a") { photoJson("a") }
        transport.on("PATCH /api/photos/a/date") { call ->
            photoJson(
                "a",
                takenLocal = if (call.body!!.contains("2020")) "2020-01-01T10:00:00" else "2026-03-10T21:30:00"
            )
        }
        val repo = repository(backgroundScope)
        val undo = repo.editDate("a", "2020-01-01T10:00:00", -300)
        assertEquals("""{"offset_min":-300,"taken_local":"2020-01-01T10:00:00"}""", transport.calls.last().body)
        undo.undo()
        assertEquals("""{"offset_min":-300,"taken_local":"2026-03-10T21:30:00"}""", transport.calls.last().body)
    }

    @Test
    fun `memories pass the local date`() = runTest {
        transport.on("GET /api/photos/memories") {
            """{"items":[{"years_ago":3,"day":"2023-11-29","count":12,"cover_asset_id":"a","cursor":"k.x"}]}"""
        }
        val items = repository(backgroundScope).memories(LocalDate.of(2026, 11, 29))
        assertEquals("2026-11-29", transport.calls.last().query["today"])
        assertEquals(3L, items.single().yearsAgo)
    }
}
