package dev.bento.data

import dev.bento.api.generated.AssetResponse
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

private fun dayPhoto(date: String, i: Int) = TimelineEntry.Photo(
    date = date,
    asset = AssetResponse(
        createdAt = "${date}T00:00:00Z",
        favorite = false,
        filename = "p$i.jpg",
        folderId = null,
        id = "p$i",
        kind = "image",
        mimeType = "image/jpeg",
        mode = "photos",
        processingState = "ready",
        sha256 = "x",
        sizeBytes = 1,
        updatedAt = "${date}T00:00:00Z"
    )
)

/** Keyset fake over dated photos (newest first): cursor "c<n>" = from position n. */
private class DatedTimeline(val photos: List<TimelineEntry.Photo>) {
    val requests = mutableListOf<Pair<String?, Int>>()

    suspend fun page(cursor: String?, limit: Int): CursorPage<TimelineEntry.Photo> {
        requests += cursor to limit
        val start = cursor?.removePrefix("c")?.toInt() ?: 0
        val end = (start + limit).coerceAtMost(photos.size)
        return CursorPage(photos.subList(start, end), if (end < photos.size) "c$end" else null)
    }
}

class TimelineJumpsTest {
    // April: 3 photos; March: 250 on the 20th, 100 on the 12th, 50 on the 3rd; February: 10.
    private val photos = buildList {
        var i = 0
        repeat(3) { add(dayPhoto("2024-04-02", i++)) }
        repeat(250) { add(dayPhoto("2024-03-20", i++)) }
        repeat(100) { add(dayPhoto("2024-03-12", i++)) }
        repeat(50) { add(dayPhoto("2024-03-03", i++)) }
        repeat(10) { add(dayPhoto("2024-02-14", i++)) }
    }
    private val layout = TimelineLayout(
        listOf(
            MonthIndexEntry("2024-04", 3, "c0"),
            MonthIndexEntry("2024-03", 400, "c3"),
            MonthIndexEntry("2024-02", 10, "c403")
        )
    )

    @Test
    fun `day position is the month start plus the newer photos of that month`() = runTest {
        val backend = DatedTimeline(photos)
        assertEquals(3 + 250, TimelineJumps.dayPosition(layout, "2024-03-12", backend::page))
        // Walked from the month cursor, 200 at a time, stopping at the first page holding the day.
        assertEquals(listOf<Pair<String?, Int>>("c3" to 200, "c203" to 200), backend.requests)
    }

    @Test
    fun `first day of a month needs one request and lands on the month start`() = runTest {
        val backend = DatedTimeline(photos)
        assertEquals(3, TimelineJumps.dayPosition(layout, "2024-03-20", backend::page))
        assertEquals(1, backend.requests.size)
    }

    @Test
    fun `a day without photos lands on the next older photo of its month`() = runTest {
        assertEquals(3 + 350, TimelineJumps.dayPosition(layout, "2024-03-05", DatedTimeline(photos)::page))
        assertEquals(3 + 399, TimelineJumps.dayPosition(layout, "2024-03-01", DatedTimeline(photos)::page))
    }

    @Test
    fun `a day whose month is not in the index has no position`() = runTest {
        assertNull(TimelineJumps.dayPosition(layout, "2023-03-12", DatedTimeline(photos)::page))
    }

    @Test
    fun `a seeded day start is loaded with one request from its cursor`() = runTest {
        val backend = DatedTimeline(photos)
        val jumps = AtomicReference<Int?>(253)
        val source =
            TimelinePositionalSource(backend::page, { layout.months }, {}, jumps, seeds = { mapOf(253 to "c253") })
        val refreshKey = jumps.get()
        val page = source.load(
            androidx.paging.PagingSource.LoadParams.Refresh(refreshKey, loadSize = 40, placeholdersEnabled = true)
        ) as androidx.paging.PagingSource.LoadResult.Page
        assertEquals(253, page.itemsBefore)
        assertEquals("2024-03-12", page.data.first().date)
        assertEquals(listOf<Pair<String?, Int>>("c253" to 40), backend.requests)
    }
}
