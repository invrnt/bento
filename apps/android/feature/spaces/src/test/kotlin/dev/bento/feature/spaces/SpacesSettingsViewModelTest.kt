package dev.bento.feature.spaces

import dev.bento.feature.spaces.PeopleFixtures.SPACE
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private const val CANCEL = "DELETE /api/spaces/joins/join_1"

@OptIn(ExperimentalCoroutinesApi::class)
class SpacesSettingsViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(SpaceFixtures.space(state = "removed")) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins(SpaceFixtures.join()) }
    }
    private val join = PeopleFixtures.toJoin(SpaceFixtures.join())

    private fun TestScope.settings() =
        SpacesSettingsViewModel(PeopleFixtures.repository(transport, temp.root, backgroundScope)).also {
            it.refresh()
            advanceUntilIdle()
        }

    @Test
    fun `a request is cancelled once and only when asked`() = runTest(main.dispatcher) {
        transport.on(CANCEL) { SpaceFixtures.join(state = "cancelled") }
        val settings = settings()
        settings.cancelJoin()
        settings.askCancel(join)
        settings.cancelJoin()
        settings.cancelJoin()
        settings.askCancel(null)
        assertEquals("it does not close as if nothing happened", join, settings.state.value.cancelling)
        advanceUntilIdle()
        assertEquals(1, transport.count(CANCEL))
        assertEquals(SpacesSettingsState(), settings.state.value)
    }

    @Test
    fun `cancelling somebody already let in says so`() = runTest(main.dispatcher) {
        transport.fail(CANCEL, 409, "space_already_member")
        val settings = settings()
        settings.askCancel(join)
        settings.cancelJoin()
        advanceUntilIdle()
        assertEquals("Familia", settings.state.value.late)
        assertNull(settings.state.value.cancelling)
    }

    @Test
    fun `an ended space that stays in the list says it failed`() = runTest(main.dispatcher) {
        transport.fail("POST $SPACE/dismiss", 503, "storage_unavailable")
        val settings = settings()
        settings.dismiss(FAMILY)
        settings.dismiss(FAMILY)
        advanceUntilIdle()
        assertEquals(1, transport.count("POST $SPACE/dismiss"))
        assertTrue(settings.state.value.dismissFailed)
        assertTrue(settings.state.value.dismissing.isEmpty())
    }

    @Test
    fun `without a first answer the page offers to try again`() = runTest(main.dispatcher) {
        transport.fail("GET /api/spaces", 503, "storage_unavailable")
        assertTrue(settings().state.value.unreadable)
    }
}
