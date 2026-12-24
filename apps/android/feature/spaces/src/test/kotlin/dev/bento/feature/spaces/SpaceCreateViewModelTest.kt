package dev.bento.feature.spaces

import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private const val CREATE = "POST /api/spaces"

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceCreateViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private var spaces = listOf<String>()
    private var joins = listOf<String>()
    private var canCreate = true
    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(*spaces.toTypedArray(), canCreate = canCreate) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins(*joins.toTypedArray()) }
    }

    // The fixtures' spaces are green.
    private val trip = SpaceFixtures.space("space_trip", "Viaje")

    private fun TestScope.create(): SpaceCreateViewModel =
        SpaceCreateViewModel(PeopleFixtures.repository(transport, temp.root, backgroundScope)).also {
            advanceUntilIdle()
            it.pickColor("green")
        }

    @Test
    fun `the first space suggests a name and the others another color`() = runTest(main.dispatcher) {
        assertTrue(create().state.value.suggestName)
        spaces = listOf(SpaceFixtures.space().replace("\"green\"", "\"indigo\""))
        val second = SpaceCreateViewModel(PeopleFixtures.repository(transport, temp.root, backgroundScope))
        advanceUntilIdle()
        assertFalse(second.state.value.suggestName)
        assertEquals("shu", second.state.value.color)
    }

    @Test
    fun `two taps make one space`() = runTest(main.dispatcher) {
        transport.on(CREATE) {
            spaces = listOf(trip)
            trip
        }
        val create = create()
        create.create("   ")
        create.create(" Viaje ")
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals(1, transport.count(CREATE))
        assertEquals("space_trip", create.state.value.created)
    }

    @Test
    fun `after a lost answer the space is looked for instead of made again`() = runTest(main.dispatcher) {
        var looks = 0
        transport.on(CREATE) { PeopleFixtures.lost() }
        val create = create()
        transport.on("GET /api/spaces") {
            looks += 1
            if (looks > 4) SpaceFixtures.list(trip) else SpaceFixtures.list()
        }
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals("space_trip", create.state.value.created)
        assertEquals(1, transport.count(CREATE))
    }

    @Test
    fun `trying again after a lost answer looks first`() = runTest(main.dispatcher) {
        transport.on(CREATE) { PeopleFixtures.lost() }
        val create = create()
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals(SpaceCreateStep.Uncertain, create.state.value.step)
        spaces = listOf(trip)
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals("space_trip", create.state.value.created)
        assertEquals(1, transport.count(CREATE))
    }

    @Test
    fun `a refusal goes back to the form`() = runTest(main.dispatcher) {
        transport.fail(CREATE, 409, "space_limit_reached")
        val create = create()
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals(SpaceCreateStep.Editing, create.state.value.step)
        assertEquals("space_limit_reached", create.state.value.problem?.code)
    }

    @Test
    fun `requests under way take up a place too`() = runTest(main.dispatcher) {
        canCreate = false
        assertEquals(SpaceCreateBlock.NotReady, create().state.value.block)
        spaces = listOf(SpaceFixtures.space("a"), SpaceFixtures.space("b"), SpaceFixtures.space("c"))
        joins = listOf(SpaceFixtures.join())
        assertEquals(SpaceCreateBlock.Full, create().state.value.block)
    }

    @Test
    fun `names count what people see`() {
        assertFalse(isSpaceName("  "))
        assertTrue(isSpaceName("🏠".repeat(40)))
        assertFalse(isSpaceName("a".repeat(41)))
    }
}
