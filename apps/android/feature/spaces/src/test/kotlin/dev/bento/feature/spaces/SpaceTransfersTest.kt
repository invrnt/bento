package dev.bento.feature.spaces

import dev.bento.api.ApiErrors
import dev.bento.data.CurrentSpace
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesRepository
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.UiCache
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.feature.files.Destination
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import dev.bento.feature.spaces.SpaceLibraryFixtures.items
import dev.bento.feature.spaces.SpaceLibraryFixtures.transferJson
import dev.bento.feature.spaces.SpaceLibraryFixtures.trip
import dev.bento.testing.FakeApiTransport
import kotlin.coroutines.EmptyCoroutineContext
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceTransfersTest {
    @get:Rule
    val temp = TemporaryFolder()

    private var next = 0
    private var listed = items()
    private val api = FakeApiTransport().apply {
        on(START) { """{"transfer_id":"tr_${++next}","accepted":5}""" }
        on(LIST) { listed }
        on("POST /api/photos/selection") { """{"selection_id":"sel_big","count":2001}""" }
    }
    private val invalidations = Invalidations()
    private val memory = InMemoryTransferMemory()

    private fun TestScope.transfers(
        store: InMemorySpaceStore = InMemorySpaceStore(enabled = true)
    ): SpaceTransfers {
        val current = CurrentSpace(store)
        val cache = UiCache(temp.root, "1")
        val endpoints = api.endpoints()
        val spaces = SpacesRepository(endpoints, current, invalidations, cache, backgroundScope)
        val timeline = TimelineRepository(endpoints, invalidations, cache, backgroundScope, current)
        return SpaceTransfers(spaces, timeline, invalidations, backgroundScope, memory, EmptyCoroutineContext)
            .also { runCurrent() }
    }

    private fun draft(
        selection: SpaceTransferSelection = SpaceTransferSelection(listOf("a1")),
        mode: String = SpaceValues.MOVE,
        targets: List<SpaceRef> = listOf(family)
    ) = TransferDraft(mode, SpaceRef.PERSONAL, targets, selection)

    private fun sent(): List<String> = api.calls.filter { it.path == "/api/spaces/transfer" }.map { it.body!! }

    /** Lets the reads that wait for their turn happen. */
    private fun TestScope.settle() {
        runCurrent()
        advanceTimeBy(1_000)
        runCurrent()
    }

    @Test
    fun `a whole day plus loose photos goes as one, each request with exactly its part`() = runTest {
        val transfers = transfers()
        var started = 0
        val selection = SpaceTransferSelection(listOf("a1", "a2"), selectionIds = listOf("sel_1", "sel_2"), count = 90)
        transfers.ask(draft(selection)) { started++ }
        transfers.send()
        listed = items(transferJson("tr_3"), transferJson("tr_2"), transferJson("tr_1"))
        settle()
        assertEquals(
            listOf(
                """{"mode":"move","selection_id":"sel_1","target_space_id":"space_family"}""",
                """{"mode":"move","selection_id":"sel_2","target_space_id":"space_family"}""",
                """{"asset_ids":["a1","a2"],"mode":"move","target_space_id":"space_family"}"""
            ),
            sent()
        )
        assertEquals(1, started)
        assertNull(transfers.draft.value)
        val group = transfers.state.value.cards.single()
        assertEquals("tr_1", group.key)
        assertEquals(30, group.total)
        // Still one after the app is closed.
        assertEquals("tr_1", memory.record.groups["tr_3"])
        assertTrue(memory.record.unsent.isEmpty())
    }

    @Test
    fun `more loose photos than a request takes become one selection of exactly them`() = runTest {
        val transfers = transfers()
        val ids = (1..2_001).map { "a$it" }
        transfers.ask(draft(SpaceTransferSelection(ids))) {}
        transfers.send()
        settle()
        val selection = api.calls.single { it.path == "/api/photos/selection" }.body!!
        assertTrue(selection.contains("\"a2001\""))
        assertTrue(selection.contains("\"space_id\":\"personal\""))
        assertEquals(listOf("""{"mode":"move","selection_id":"sel_big","target_space_id":"space_family"}"""), sent())
    }

    @Test
    fun `when part of it was refused only what is left is tried again`() = runTest {
        val transfers = transfers()
        var cleared = 0
        api.on(START) { call ->
            if (call.body!!.contains("sel_2")) {
                throw ApiErrors.from(503, """{"error":{"code":"disk_full","message":"x"}}""")
            }
            """{"transfer_id":"tr_${++next}","accepted":5}"""
        }
        val selection = SpaceTransferSelection(emptyList(), selectionIds = listOf("sel_1", "sel_2"), count = 10)
        transfers.ask(draft(selection)) { cleared++ }
        transfers.send()
        settle()
        val stopped = transfers.draft.value!!
        assertFalse(stopped.sending)
        assertEquals("disk_full", stopped.problem?.code)
        assertEquals("closing the app now would hide it", 1, memory.record.unsent.single().left)
        assertEquals(listOf(TransferPart("sel_2")), stopped.left)
        assertFalse("where it goes is fixed once a part went", stopped.canChange)
        assertEquals(0, cleared)
        transfers.send()
        settle()
        assertEquals(1, sent().count { it.contains("sel_1") })
        assertEquals(2, sent().count { it.contains("sel_2") })
        transfers.close()
        settle()
        assertNull(transfers.draft.value)
        assertEquals(1, cleared)
        assertTrue("it was told", memory.record.unsent.isEmpty())
    }

    @Test
    fun `an expired selection is not tried again`() = runTest {
        api.fail(START, 404, "selection_not_found")
        val transfers = transfers()
        transfers.ask(draft()) {}
        transfers.send()
        settle()
        assertTrue(transfers.draft.value!!.mustSelectAgain)
        transfers.send()
        settle()
        assertEquals(1, sent().size)
        assertTrue("nothing went, and it was said", memory.record.unsent.isEmpty())
    }

    private fun unsent(left: Int, group: String?) =
        UnsentPart(1_000, left, SpaceValues.MOVE, SpaceRef.PERSONAL_ID, family.id, group)

    @Test
    fun `what is left to send is written before each request`() = runTest {
        val seen = mutableListOf<UnsentPart>()
        api.on(START) {
            seen += memory.record.unsent.single()
            """{"transfer_id":"tr_${++next}","accepted":5}"""
        }
        val transfers = transfers()
        transfers.ask(draft(SpaceTransferSelection(listOf("a1"), selectionIds = listOf("sel_1"), count = 6))) {}
        transfers.send()
        settle()
        assertEquals(listOf(2 to null, 1 to "tr_1"), seen.map { it.left to it.group })
        assertTrue(memory.record.unsent.isEmpty())
    }

    @Test
    fun `an app closed between two parts does not end as if all of it had gone`() = runTest {
        memory.record = TransferRecord(unsent = listOf(unsent(left = 1, group = "tr_1")))
        listed = items(transferJson(state = "completed", done = 10, undoable = true))
        val transfers = transfers()
        transfers.refresh()
        settle()
        val group = transfers.state.value.cards.single()
        assertEquals(TransferPhase.Completed, group.phase)
        assertTrue(group.unsent)
        assertFalse("its card stays", group.wentWell)
        assertTrue(transfers.state.value.loose.isEmpty())
        assertEquals("until it is closed", 1, memory.record.unsent.size)
        transfers.dismiss("tr_1")
        settle()
        assertTrue(memory.record.unsent.isEmpty())
        assertTrue(transfers.state.value.groups.single().wentWell)
    }

    @Test
    fun `it says so also when nothing of it is left to follow`() = runTest {
        memory.record = TransferRecord(unsent = listOf(unsent(left = 2, group = null)))
        val transfers = transfers()
        transfers.refresh()
        settle()
        val part = transfers.state.value.loose.single()
        assertEquals(2, part.left)
        transfers.dismiss(part.key)
        settle()
        assertTrue(transfers.state.value.loose.isEmpty())
        assertTrue(memory.record.unsent.isEmpty())
    }

    @Test
    fun `a part the engine took without the app hearing it was sent`() = runTest {
        memory.record = TransferRecord(unsent = listOf(unsent(left = 1, group = "tr_1")))
        listed = items(transferJson("tr_2"), transferJson("tr_1"), transferJson("tr_other", mode = "copy"))
        val transfers = transfers()
        transfers.refresh()
        settle()
        val group = transfers.state.value.group("tr_1")!!
        assertEquals(2, group.parts.size)
        assertFalse(group.unsent)
        assertTrue(memory.record.unsent.isEmpty())
        assertEquals("tr_1", memory.record.groups["tr_2"])
    }

    @Test
    fun `while it is being sent it cannot be closed as if it were cancelled`() = runTest {
        val transfers = transfers()
        transfers.ask(draft()) {}
        transfers.send()
        assertTrue(transfers.draft.value!!.sending)
        transfers.close()
        transfers.send()
        assertNotNull(transfers.draft.value)
        settle()
        assertNull(transfers.draft.value)
        assertEquals(1, sent().size)
    }

    @Test
    fun `only a real folder of the target is taken`() = runTest {
        val transfers = transfers()
        transfers.ask(draft(targets = listOf(family, trip))) {}
        assertNull("with several spaces none is chosen for the person", transfers.draft.value!!.target)
        transfers.send()
        settle()
        assertTrue(sent().isEmpty())
        transfers.chooseTarget(family)
        transfers.chooseFolder(Destination(null, "Archivos", family.id))
        assertNull(transfers.draft.value!!.folder)
        transfers.chooseFolder(Destination("f_other", "Otra", trip.id))
        assertNull(transfers.draft.value!!.folder)
        transfers.chooseFolder(Destination("f_1", "Paseo", family.id))
        assertEquals("f_1", transfers.draft.value!!.folder?.id)
        transfers.chooseTarget(trip)
        assertNull("a folder belongs to one space", transfers.draft.value!!.folder)
    }

    @Test
    fun `a move can be undone while it is still copying`() = runTest {
        listed = items(transferJson(copied = 4, undoable = true))
        val transfers = transfers()
        transfers.refresh()
        settle()
        assertTrue(transfers.state.value.undoable.single().isRunning)
        val undone = transferJson(state = "completed", total = 10, cancelled = 6, undone = true)
        api.on("POST /api/spaces/transfers/tr_1/undo") { undone }
        api.on("GET /api/spaces/transfers/tr_1") { undone }
        transfers.undo("tr_1")
        listed = items()
        settle()
        val group = transfers.state.value.cards.single()
        assertEquals(TransferPhase.Undone, group.phase)
        assertEquals(4, group.returned)
        assertEquals(0, group.notReturned)
        assertTrue(transfers.state.value.undoable.isEmpty())
    }

    @Test
    fun `a cancelled move still offers undo`() = runTest {
        listed = items(transferJson(copied = 4))
        val transfers = transfers()
        transfers.refresh()
        settle()
        val cancelled = transferJson(copied = 4, cancelled = 6, undoable = true)
        api.on("DELETE /api/spaces/transfers/tr_1") { cancelled }
        listed = items(cancelled)
        transfers.cancel("tr_1")
        settle()
        val group = transfers.state.value.group("tr_1")!!
        assertEquals(TransferPhase.Cancelling, group.phase)
        assertTrue(group.undoable)
        assertFalse(group.canCancel)
    }

    @Test
    fun `an undo that came too late says so and is not offered again`() = runTest {
        listed = items(transferJson(state = "completed", done = 10, undoable = true))
        val transfers = transfers()
        transfers.refresh()
        settle()
        api.fail("POST /api/spaces/transfers/tr_1/undo", 404, "space_transfer_not_found")
        transfers.undo("tr_1")
        // What the engine forgot is gone from the list too.
        listed = items()
        settle()
        val group = transfers.state.value.group("tr_1")!!
        assertEquals("space_transfer_not_found", group.problem?.code)
        assertNull(group.busy)
        assertFalse(group.undoable)
    }

    @Test
    fun `it follows the events only while something runs, and its end is asked for when the list drops it`() = runTest {
        listed = items(transferJson(mode = "copy", copied = 1))
        val transfers = transfers()
        transfers.refresh()
        settle()
        listed = items()
        api.on("GET /api/spaces/transfers/tr_1") { transferJson(mode = "copy", state = "completed", done = 10) }
        invalidations.invalidate(Topic.ACTIVITY)
        settle()
        val group = transfers.state.value.cards.single()
        assertEquals(TransferPhase.Completed, group.phase)
        assertTrue(group.wentWell)
        transfers.dismiss("tr_1")
        val asked = api.count(LIST)
        repeat(3) {
            invalidations.invalidate(Topic.ACTIVITY)
            settle()
        }
        assertEquals(asked, api.count(LIST))
    }

    @Test
    fun `a failed start keeps the question and asks the list whether it was accepted`() = runTest {
        api.fail(START, 503, "disk_full")
        val transfers = transfers()
        transfers.ask(draft()) {}
        transfers.send()
        settle()
        assertEquals("disk_full", transfers.draft.value?.problem?.code)
        assertTrue(transfers.draft.value!!.canSend)
        assertEquals(1, api.count(LIST))
    }

    @Test
    fun `without shared spaces nothing is asked`() = runTest {
        val transfers = transfers(InMemorySpaceStore())
        transfers.refresh()
        invalidations.invalidate(Topic.ACTIVITY, Topic.SPACES)
        settle()
        assertTrue(api.calls.isEmpty())
    }

    private companion object {
        const val START = "POST /api/spaces/transfer"
        const val LIST = "GET /api/spaces/transfers"
    }
}
