package dev.bento.feature.spaces

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import dev.bento.data.ActivityRepository
import dev.bento.data.SpacesState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.spaces.SyncFixtures.NOW
import dev.bento.feature.spaces.SyncFixtures.status
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val STATUS = "GET /api/sync/status"

/** Ajustes › Avanzado: what each space says about its sync. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class SpacesSyncUiTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(spaces: SpacesState, state: SpacesSyncState) =
        compose.setContent { BentoTheme { SpacesSyncContent(spaces, state, NOW) } }

    @Test
    fun eachSpaceSaysItsStateAndItsLastSync() {
        show(
            SyncFixtures.ready(SpaceFixtures.space()),
            SpacesSyncState(
                listOf(
                    status("personal", "idle", lastPullAt = "2026-12-20T09:55:00Z"),
                    status(FAMILY, "offline", pending = 3)
                )
            )
        )
        compose.onNodeWithText("Mi espacio").assertIsDisplayed()
        compose.onNodeWithText("Al día\nÚltima sincronización: ", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Familia").assertIsDisplayed()
        compose.onNodeWithText("3 cambios por enviar\nTodavía no se ha sincronizado", substring = true).assertExists()
    }

    @Test
    fun theProgressIsOnlySaidWhileItIsDownloading() {
        val progress = """{"done":1240,"total":3000}"""
        show(
            SyncFixtures.ready(SpaceFixtures.space()),
            SpacesSyncState(
                listOf(
                    status("personal", "bootstrapping", progress = progress),
                    status(FAMILY, "offline", progress = progress)
                )
            )
        )
        assertEquals(1, compose.onAllNodesWithText("Descargando", substring = true).fetchSemanticsNodes().size)
        compose.onNodeWithText("Sin conexión. Se reanudará al volver.", substring = true).assertExists()
    }

    @Test
    fun aStateThisVersionDoesNotKnowIsNotShownRaw() {
        show(SyncFixtures.ready(SpaceFixtures.space()), SpacesSyncState(listOf(status(FAMILY, "something_new"))))
        compose.onNodeWithText("Sin sincronizar", substring = true).assertExists()
        assertEquals(0, compose.onAllNodesWithText("something_new", substring = true).fetchSemanticsNodes().size)
    }

    @Test
    fun withoutSharedSpacesThereIsNothing() {
        show(SyncFixtures.ready(), SpacesSyncState(listOf(status("personal", "idle"))))
        compose.onNodeWithText("Sincronización por espacio").assertDoesNotExist()
        compose.onNodeWithText("Mi espacio").assertDoesNotExist()
    }

    @Test
    fun itSaysWhenItCouldNotBeRead() {
        show(SyncFixtures.ready(SpaceFixtures.space()), SpacesSyncState(unreadable = true))
        compose.onNodeWithText("No se pudo consultar la sincronización.").assertIsDisplayed()
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class SpacesSyncViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(SpaceFixtures.space()) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        on(STATUS) { SyncFixtures.answer(SyncFixtures.json("personal", "idle"), SyncFixtures.json(FAMILY, "syncing")) }
    }

    private fun TestScope.sync() = SpacesSyncViewModel(
        PeopleFixtures.repository(transport, temp.root, backgroundScope),
        ActivityRepository(transport.endpoints())
    )

    @Test
    fun `it is read again only while it is on screen`() = runTest(main.dispatcher) {
        val sync = sync()
        sync.follow()
        runCurrent()
        assertEquals(listOf("personal", FAMILY), sync.state.value.statuses.map { it.spaceId })
        advanceTimeBy(5_100)
        assertEquals(2, transport.count(STATUS))
        sync.rest()
        advanceTimeBy(60_000)
        assertEquals(2, transport.count(STATUS))
    }

    @Test
    fun `an error keeps what was read`() = runTest(main.dispatcher) {
        val sync = sync()
        sync.follow()
        runCurrent()
        transport.fail(STATUS, 503, "storage_unavailable")
        advanceTimeBy(5_100)
        assertTrue(sync.state.value.unreadable)
        assertEquals(2, sync.state.value.statuses.size)
        sync.rest()
    }

    @Test
    fun `with shared spaces off nothing is asked`() = runTest(main.dispatcher) {
        transport.on("GET /api/spaces") { SpaceFixtures.list(enabled = false, canCreate = false) }
        val sync = sync()
        sync.follow()
        advanceTimeBy(60_000)
        assertEquals(0, transport.count(STATUS))
    }
}
