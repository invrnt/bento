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
import org.junit.Assert.assertNotNull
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

    /** What each `POST` said this creation is. */
    private fun creations(): List<String?> {
        val id = Regex("\"creation_id\":\"([A-Za-z0-9_-]{1,64})\"")
        return transport.calls.filter { "${it.method} ${it.path}" == CREATE }
            .map { call -> id.find(call.body.orEmpty())?.groupValues?.get(1) }
    }

    @Test
    fun `trying again after a lost answer is the same creation`() = runTest(main.dispatcher) {
        transport.on(CREATE) { PeopleFixtures.lost() }
        val create = create()
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals(SpaceCreateStep.Uncertain, create.state.value.step)
        assertEquals("nothing is sent again by itself", 1, transport.count(CREATE))
        transport.on(CREATE) { trip }
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals("space_trip", create.state.value.created)
        assertEquals(2, creations().size)
        assertNotNull(creations().first())
        assertEquals(1, creations().toSet().size)
    }

    @Test
    fun `each form is another creation, and so is one whose space was dismissed`() = runTest(main.dispatcher) {
        transport.fail(CREATE, 404, "space_not_found")
        val create = create()
        create.create("Viaje")
        advanceUntilIdle()
        assertEquals(SpaceCreateStep.Editing, create.state.value.step)
        create.create("Viaje")
        advanceUntilIdle()
        create().create("Viaje")
        advanceUntilIdle()
        assertEquals(3, creations().toSet().size)
    }

    @Test
    fun `when Telegram asks to wait it says how long and goes on with the same space`() = runTest(main.dispatcher) {
        transport.on(CREATE) { PeopleFixtures.refuse(429, "telegram_flood_wait", """{"retry_after_seconds":90}""") }
        val create = create()
        create.create("Viaje")
        advanceUntilIdle()
        val state = create.state.value
        assertEquals(SpaceCreateStep.Uncertain, state.step)
        assertEquals("telegram_flood_wait", state.problem?.code)
        assertEquals(90L, state.problem?.retryAfterSeconds)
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
