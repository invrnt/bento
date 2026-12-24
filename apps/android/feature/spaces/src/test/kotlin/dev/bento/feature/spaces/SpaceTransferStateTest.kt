package dev.bento.feature.spaces

import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import dev.bento.feature.spaces.SpaceLibraryFixtures.group
import dev.bento.feature.spaces.SpaceLibraryFixtures.transferJson
import dev.bento.feature.spaces.SpaceLibraryFixtures.trip
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SpaceTransferStateTest {
    @Test
    fun `an undo counts what came back and what did not`() {
        val none = group(transferJson(state = "completed", total = 3, failed = 3, undone = true))
        assertEquals(TransferPhase.Undone, none.phase)
        assertEquals(0, none.returned)
        assertEquals(3, none.notReturned)
        assertFalse(none.wentWell)
        val some = group(transferJson(state = "completed", total = 10, failed = 1, cancelled = 4, undone = true))
        assertEquals(5, some.returned)
        assertEquals(1, some.notReturned)
        // A part that could not be undone stays in the target.
        val half = group(
            transferJson("tr_1", state = "completed", total = 4, undone = true),
            transferJson("tr_2", state = "completed", total = 6, done = 6)
        )
        assertEquals(4, half.returned)
        assertEquals(6, half.notReturned)
        assertFalse(half.wentWell)
    }

    @Test
    fun `it never says the original is there when nobody knows`() {
        fun failed(vararg codes: String, count: Int = codes.size) =
            group(transferJson(state = "completed", done = 1, failed = count, failures = codes.toList()))
        assertTrue(failed("disk_full").originalsStay)
        assertFalse(failed("disk_full", "asset_not_found").originalsStay)
        assertFalse("not all of them were listed", failed("disk_full", count = 200).originalsStay)
    }

    @Test
    fun `only a move is undone, whatever it is doing`() {
        assertTrue(group(transferJson(copied = 2, undoable = true)).undoable)
        assertTrue(group(transferJson(copied = 2, cancelled = 8, undoable = true)).undoable)
        assertFalse(group(transferJson(mode = "copy", copied = 2, undoable = true)).undoable)
    }

    @Test
    fun `progress goes from copying to uploading and is silent while it stops`() {
        assertEquals(0.4f, group(transferJson(copied = 4)).progress!!, 0.001f)
        val uploading = group(transferJson(copied = 10, done = 5))
        assertEquals(TransferPhase.Uploading, uploading.phase)
        assertEquals(0.5f, uploading.progress!!, 0.001f)
        assertNull(group(transferJson(copied = 4, cancelled = 6)).progress)
    }

    @Test
    fun `the menu offers the other spaces, and undoing also without any`() {
        val all = listOf(SpaceRef.PERSONAL, family)
        assertEquals(
            listOf(
                TransferChoice(SpaceValues.COPY, listOf(family)),
                TransferChoice(SpaceValues.MOVE, listOf(family))
            ),
            transferChoices(SpaceRef.PERSONAL, all, canUndo = false)
        )
        val inside = transferChoices(family, all + trip, canUndo = false)
        assertEquals(listOf(SpaceRef.PERSONAL), inside.first().targets)
        assertEquals(listOf(trip), inside.last().targets)
        assertEquals(
            listOf(TransferChoice(null, emptyList())),
            transferChoices(SpaceRef.PERSONAL, listOf(SpaceRef.PERSONAL), canUndo = true)
        )
    }
}
