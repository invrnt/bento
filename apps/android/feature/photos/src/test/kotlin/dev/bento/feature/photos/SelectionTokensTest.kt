package dev.bento.feature.photos

import dev.bento.api.generated.PhotoMemoryResponse
import dev.bento.api.generated.PhotoSelectionResponse
import dev.bento.feature.photos.date.EditDateKind
import dev.bento.feature.photos.date.EditDateMath
import dev.bento.feature.photos.date.EditDateMode
import dev.bento.feature.photos.date.EditDateResult
import dev.bento.feature.photos.date.EditDateState
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DateSpanTest {
    @Test
    fun `day, month and year spans follow the contract bounds`() {
        assertEquals(DateSpan("2026-03-10", "2026-03-09"), DateSpan.day("2026-03-10"))
        assertEquals(DateSpan("2026-03", "2026-02"), DateSpan.month("2026-03"))
        assertEquals(DateSpan("2026-01", "2025-12"), DateSpan.month("2026-01"))
        assertEquals(DateSpan("2019", "2018"), DateSpan.year("2019"))
        assertEquals(DateSpan("2024-03-01", "2024-02-29"), DateSpan.day("2024-03-01"))
    }

    @Test
    fun `spans cover local days by prefix`() {
        val march = DateSpan.month("2026-03")
        assertTrue(march.covers("2026-03-01"))
        assertTrue(march.covers("2026-03-31"))
        assertFalse(march.covers("2026-02-28"))
        assertFalse(march.covers("2026-04-01"))
        val day = DateSpan.day("2026-03-10")
        assertTrue(day.covers("2026-03-10"))
        assertFalse(day.covers("2026-03-09"))
        assertFalse(day.covers("2026-03-11"))
        assertTrue(DateSpan.All.covers("1999-01-01"))
    }

    @Test
    fun `containment between spans`() {
        val march = DateSpan.month("2026-03")
        assertTrue(DateSpan.day("2026-03-10") in march)
        assertFalse(march in DateSpan.day("2026-03-10"))
        assertFalse(DateSpan.day("2026-04-01") in march)
        assertTrue(march in DateSpan.All)
        assertFalse(DateSpan.All in march)
        assertTrue(march in DateSpan.year("2026"))
    }
}

class SelectionTokensTest {
    private val cells = ListMediaCells(cellsOf(MediaSamples.library))
    private val requests = mutableListOf<DateSpan>()
    private val resolver = SelectionResolver { span ->
        requests += span
        PhotoSelectionResponse(count = 500, selectionId = "sel-${requests.size}")
    }

    private fun day(date: String) = MediaSamples.library.filter { MediaFormat.dayOf(it) == date }

    @Test
    fun `a fully loaded day is selected explicitly, without a token`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.day("2024-03-14"), day("2024-03-14"), complete = true, resolver = resolver)
        assertTrue(requests.isEmpty())
        assertEquals(9, selection.count)
        assertFalse(selection.hasUnloaded)
    }

    @Test
    fun `an incomplete month becomes a server token that covers its photos`() = runBlocking {
        val selection = SelectionState()
        selection.toggle(MediaSamples.library.first())
        selection.toggle(MediaSamples.library.last())
        selection.selectSpan(DateSpan.month("2024-03"), emptyList(), complete = false, resolver = resolver)
        assertEquals(listOf(DateSpan("2024-03", "2024-02")), requests)
        assertTrue(selection.hasUnloaded)
        assertEquals(
            "explicit photos inside the month fold into the token",
            setOf(MediaSamples.library.last().id),
            selection.selected.keys
        )
        assertEquals(501, selection.count)
        assertTrue(selection.isSelected(MediaSamples.library[3]))
        val snapshot = selection.snapshot()
        assertEquals("sel-1", snapshot.ranges.single().selectionId)
        assertEquals(501, snapshot.count)
    }

    @Test
    fun `a day inside a selected month needs no second token`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.month("2024-03"), emptyList(), complete = false, resolver = resolver)
        selection.selectSpan(DateSpan.day("2024-03-12"), emptyList(), complete = false, resolver = resolver)
        assertEquals(1, requests.size)
        assertTrue(selection.spanSelected(DateSpan.day("2024-03-12"), emptyList()))
    }

    @Test
    fun `select all replaces narrower tokens`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.month("2024-03"), emptyList(), complete = false, resolver = resolver)
        selection.selectAll(PartialCells(cells), resolver)
        assertEquals(listOf(DateSpan.All), selection.ranges.map { it.span })
        assertEquals(500, selection.count)
    }

    @Test
    fun `tapping a photo held by a token breaks it into the loaded photos minus that one`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.day("2024-03-14"), emptyList(), complete = false, resolver = resolver)
        val tapped = day("2024-03-14").first()
        selection.toggle(tapped, "2024-03-14", cells)
        assertFalse(selection.hasUnloaded)
        assertEquals(day("2024-03-14").drop(1).map { it.id }.toSet(), selection.selected.keys)
    }

    @Test
    fun `unselecting a day inside a month token keeps the month's other loaded photos`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.month("2024-03"), emptyList(), complete = false, resolver = resolver)
        selection.unselectSpan(DateSpan.day("2024-03-14"), cells)
        assertFalse(selection.hasUnloaded)
        val march = MediaSamples.library.filter { MediaFormat.dayOf(it).startsWith("2024-03") }
        assertEquals(
            march.filter {
                MediaFormat.dayOf(it) != "2024-03-14"
            }.map { it.id }.toSet(),
            selection.selected.keys
        )
    }

    @Test
    fun `without a resolver or when the request fails, the loaded photos are selected`() = runBlocking {
        val selection = SelectionState()
        selection.selectSpan(DateSpan.day("2024-03-12"), day("2024-03-12"), complete = false, resolver = null)
        assertEquals(7, selection.count)
        val failing = SelectionResolver { throw dev.bento.api.ApiException.EngineUnavailable() }
        selection.clear()
        selection.selectSpan(DateSpan.day("2024-03-12"), day("2024-03-12"), complete = false, resolver = failing)
        assertEquals(7, selection.count)
        assertFalse(selection.hasUnloaded)
    }

    /** The same cells reported with placeholders after them (a paged grid that has not loaded everything). */
    private class PartialCells(private val inner: ListMediaCells) : MediaCells by inner {
        override fun positions(): PositionMap = PositionMap(0, inner.loaded(), 100)
    }
}

class MemoriesTest {
    private val today = LocalDate.of(2026, 3, 14)
    private fun memory(years: Long) =
        PhotoMemoryResponse(
            count = 5,
            coverAssetId = "c$years",
            cursor = "k$years",
            day = "20${26 - years}-03-14",
            yearsAgo = years
        )

    @Test
    fun `one card, the nearest year, hidden when off or dismissed today`() {
        val items = listOf(memory(3), memory(1), memory(5))
        assertEquals(1L, Memories.pick(items, enabled = true, dismissedDay = null, today = today)?.yearsAgo)
        assertNull(Memories.pick(items, enabled = false, dismissedDay = null, today = today))
        assertNull(Memories.pick(items, enabled = true, dismissedDay = "2026-03-14", today = today))
        assertEquals(
            "a dismiss from yesterday does not hide today's",
            1L,
            Memories.pick(items, true, "2026-03-13", today)?.yearsAgo
        )
        assertNull(Memories.pick(emptyList(), true, null, today))
    }
}

class EditDateTest {
    @Test
    fun `wall time is fixed width and shifts combine days and hours`() {
        assertEquals("2024-03-12T18:04:00", EditDateMath.takenLocal(LocalDate.of(2024, 3, 12), LocalTime.of(18, 4)))
        assertEquals(-(2 * 1440 + 3 * 60), EditDateMath.shiftMinutes(-2, -3))
        assertEquals(2 to 3, EditDateMath.parts(-(2 * 1440 + 3 * 60)))
        assertEquals(14 * 60, EditDateMath.stepOffset(14 * 60, 1))
        assertEquals(-285, EditDateMath.stepOffset(-300, 1))
        val date = LocalDate.of(2024, 2, 29)
        assertEquals(date, EditDateMath.fromPickerMillis(EditDateMath.pickerMillis(date)))
        assertEquals(
            -300,
            EditDateMath.deviceOffsetMin(Instant.parse("2024-06-01T00:00:00Z"), ZoneId.of("America/Bogota"))
        )
    }

    @Test
    fun `bulk starts on shift and confirms nothing until it moves`() {
        val state = EditDateState(EditDateMode.Bulk(12), deviceOffsetMin = -300)
        assertEquals(EditDateKind.Shift, state.kind)
        assertNull(state.result())
        state.stepHours(-1)
        state.stepHours(-1)
        state.stepHours(-1)
        assertEquals(EditDateResult.Shift(-180), state.result())
        state.kind = EditDateKind.Set
        assertTrue(state.result() is EditDateResult.Set)
    }

    @Test
    fun `single is seeded from the photo's taken_local and offset`() {
        val state = EditDateState(
            EditDateMode.Single("2019-07-04T09:30:15.000000", 120),
            deviceOffsetMin = -300,
            now = LocalDateTime.of(2026, 1, 1, 0, 0)
        )
        assertEquals(EditDateKind.Set, state.kind)
        assertEquals(EditDateResult.Set("2019-07-04T09:30:15", 120), state.result())
        state.stepOffset(-1)
        assertEquals(EditDateResult.Set("2019-07-04T09:30:15", 105), state.result())
        val fresh =
            EditDateState(
                EditDateMode.Single(null, null),
                deviceOffsetMin = -300,
                now = LocalDateTime.of(2026, 1, 1, 8, 0)
            )
        assertEquals(EditDateResult.Set("2026-01-01T08:00:00", -300), fresh.result())
    }
}

class FindDayTest {
    @Test
    fun `finds the headers above a day, or asks to load further`() {
        val cells = ListMediaCells(cellsOf(MediaSamples.library))
        val found = findDay(cells, "2024-03-12") as DaySearch.Found
        assertEquals(GridCell.Day("2024-03-12"), cells.peek(found.index))
        val february = findDay(cells, "2024-02-27") as DaySearch.Found
        assertEquals(
            "a month's first day lands on the month header",
            GridCell.Month("2024-02"),
            cells.peek(february.index)
        )
        val newer = ListMediaCells(cellsOf(MediaSamples.library.take(9)))
        assertTrue(findDay(newer, "2024-03-02") is DaySearch.Further)
        assertEquals(DaySearch.NotLoaded, findDay(ListMediaCells(emptyList()), "2024-03-02"))
    }
}
