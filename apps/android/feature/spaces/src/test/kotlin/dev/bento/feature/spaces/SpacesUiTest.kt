package dev.bento.feature.spaces

import androidx.compose.material3.Text
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import dev.bento.api.BentoJson
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.CurrentSpace
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceNotice
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.UiCache
import dev.bento.designsystem.component.LocalInSharedSpaces
import dev.bento.designsystem.component.LocalSharedSpace
import dev.bento.designsystem.component.LocalTopBarContent
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class SpacesUiTest {
    @get:Rule
    val compose = createComposeRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val family = SpaceRef(FAMILY, "Familia", "green")

    private fun space(json: String): SpaceResponse = BentoJson.decodeFromString(SpaceResponse.serializer(), json)

    private fun ready(vararg shared: String, canCreate: Boolean = true, joins: List<String> = emptyList()) =
        SpacesState.Ready(
            spaces = (listOf(SpaceFixtures.personal()) + shared).map(::space),
            limit = 4,
            canCreate = canCreate,
            joins = joins.map { BentoJson.decodeFromString(SpaceJoinResponse.serializer(), it) }
        )

    private fun sheet(
        state: SpacesState,
        current: SpaceRef = SpaceRef.PERSONAL,
        actions: SpaceSwitcherActions = SpaceSwitcherActions()
    ) = compose.setContent { BentoTheme { SpaceSheetBody(state, current, actions) } }

    @Test
    fun theSheetListsSpacesWithRolePeopleAndPendingJoins() {
        val chosen = mutableListOf<String>()
        sheet(
            ready(SpaceFixtures.space(), joins = listOf(SpaceFixtures.join(name = "Viaje"))),
            actions = SpaceSwitcherActions(onSelect = { chosen += it })
        )
        compose.onNodeWithText("Mi espacio").assertIsDisplayed()
        compose.onNodeWithText("Organizador/a · 3 personas").assertIsDisplayed()
        compose.onNodeWithText("Viaje · pendiente").assertIsDisplayed()
        compose.onNodeWithText("Esperando a que te admitan").assertIsDisplayed()
        compose.onNodeWithText("Personas y ajustes").assertDoesNotExist()
        compose.onNodeWithText("Familia").performClick()
        assertEquals(listOf(FAMILY), chosen)
    }

    @Test
    fun insideASharedSpaceTheSheetOffersItsPeople() {
        val opened = mutableListOf<String>()
        sheet(ready(SpaceFixtures.space()), family, SpaceSwitcherActions(onPeople = { opened += it }))
        compose.onNodeWithText("Personas y ajustes").performClick()
        assertEquals(listOf(FAMILY), opened)
    }

    @Test
    fun aSpaceThatEndedSaysWhyAndCanBeDismissed() {
        val dismissed = mutableListOf<String>()
        sheet(
            ready(SpaceFixtures.space(state = "removed")),
            actions = SpaceSwitcherActions(onDismiss = { dismissed += it })
        )
        compose.onNodeWithText("Ana te quitó de Familia").assertIsDisplayed()
        compose.onNodeWithText("Entendido").performClick()
        assertEquals(listOf(FAMILY), dismissed)
    }

    @Test
    fun whatThePersonEndedIsSaidAsTheirsAndAsksForNothing() {
        val deleted = SpaceFixtures.space(state = "closed", role = "owner")
        val left = SpaceFixtures.space("space_trip", "Viaje", state = "left", role = "member")
        val closed = SpaceFixtures.space("space_flat", "Piso", state = "closed", role = "member")
        sheet(ready(deleted, left, closed))
        compose.onNodeWithText("Eliminaste Familia").assertIsDisplayed()
        compose.onNodeWithText("Saliste de Viaje").assertIsDisplayed()
        compose.onNodeWithText("Ana eliminó Piso").assertIsDisplayed()
        assertFalse(ready(deleted, left).attention)
        assertTrue(ready(closed).attention)
    }

    @Test
    fun somebodyComingBackIsNotToldThatTheyWereLetIn() {
        sheet(ready(joins = listOf(SpaceFixtures.join(state = "joining", readmission = true))))
        compose.onNodeWithText("Esperando a que Ana te devuelva el acceso").assertIsDisplayed()
        compose.onNodeWithText("Ya te admitieron", substring = true).assertDoesNotExist()
    }

    @Test
    fun creatingIsOffWhenTheEngineSaysSo() {
        sheet(ready(SpaceFixtures.space(), canCreate = false))
        compose.onNode(hasText("Crear un espacio compartido…") and hasClickAction()).assertIsNotEnabled()
    }

    @Test
    fun theChipTellsTheSpaceAndWhatItIsWaitingFor() {
        var opened = 0
        compose.setContent {
            BentoTheme {
                SpaceTopBar(
                    family,
                    ready(SpaceFixtures.space(pendingRequests = 1, bootstrap = 5 to 20)),
                    notice = null,
                    onOpen = { opened++ },
                    onRetry = {}
                )
            }
        }
        compose
            .onNodeWithContentDescription("Espacio actual: Familia. Cambiar de espacio. Necesita tu atención")
            .performClick()
        assertEquals(1, opened)
        compose.onNodeWithContentDescription("Descargando Familia… 5 de 20", substring = true).assertExists()
    }

    @Test
    fun aSpaceThatIsNotReadyOffersRetry() {
        var retried = 0
        compose.setContent {
            BentoTheme {
                SpaceTopBar(
                    family,
                    ready(SpaceFixtures.space()),
                    SpaceNotice.NotReady("Familia"),
                    onOpen = {},
                    onRetry = { retried++ }
                )
            }
        }
        compose.onNodeWithText("Familia todavía no está listo en este teléfono.").assertIsDisplayed()
        compose.onNodeWithText("Reintentar").performClick()
        assertEquals(1, retried)
    }

    private fun host(list: String, store: InMemorySpaceStore = InMemorySpaceStore()): FakeApiTransport {
        val transport = FakeApiTransport().apply {
            on("GET /api/spaces") { list }
            on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        }
        val current = CurrentSpace(store)
        val repository = SpacesRepository(
            transport.endpoints(),
            current,
            Invalidations(),
            UiCache(temp.root, "1"),
            CoroutineScope(Dispatchers.Unconfined)
        )
        val viewModel = SpacesViewModel(repository, current)
        compose.setContent {
            BentoTheme {
                SpacesHost(SpacesNavigation(), viewModel, library = null) { spaceId ->
                    val bar = LocalTopBarContent.current
                    Text("$spaceId bar=${bar != null} shared=${LocalSharedSpace.current?.name}")
                    Text("member=${LocalInSharedSpaces.current}")
                    bar?.invoke()
                }
            }
        }
        compose.waitForIdle()
        return transport
    }

    @Test
    fun withTheFlagOffTheShellGetsNothing() {
        val transport = host(
            SpaceFixtures.list(enabled = false, canCreate = false),
            InMemorySpaceStore(SpaceRef(FAMILY, "Familia"), enabled = true)
        )
        compose.onNodeWithText("personal bar=false shared=null").assertExists()
        compose.onNodeWithText("member=false").assertExists()
        assertTrue(transport.calls.all { it.path == "/api/spaces" })
    }

    @Test
    fun withTheFlagOnTheShellGetsTheChipAndTheSpace() {
        host(SpaceFixtures.list(SpaceFixtures.space()), InMemorySpaceStore(family, enabled = true))
        compose.onNodeWithText("$FAMILY bar=true shared=Familia").assertExists()
        compose.onNodeWithText("member=true").assertExists()
        compose.onNodeWithContentDescription("Espacio actual: Familia. Cambiar de espacio").assertExists()
    }

    @Test
    fun aSpaceThatEndedIsNotOneThePersonIsIn() {
        host(SpaceFixtures.list(SpaceFixtures.space(state = "removed")), InMemorySpaceStore(enabled = true))
        compose.onNodeWithText("member=false").assertExists()
    }

    @Test
    fun anInvitationSaysWhoInvitesAndDuringFirstRunOnlyGoesOn() {
        var continued = 0
        val preview = BentoJson.decodeFromString(
            SpaceJoinPreviewResponse.serializer(),
            """{"space_id":"spc_a","space":{"name":"Familia","color":"green"},"owner":{"name":"Ana"},""" +
                """"expires_at":"2026-12-08T00:00:00Z","already_member":false,"can_join":false,""" +
                """"reason":"vault_not_ready"}"""
        )
        compose.setContent {
            BentoTheme {
                SpaceInvitationContent(
                    InvitationState.Ready(preview),
                    inSetup = true,
                    actions = InvitationActions(onContinueSetup = { continued++ })
                )
            }
        }
        compose.onNodeWithText("Ana te invita a Familia").assertIsDisplayed()
        compose.onNodeWithText("Continuar").performClick()
        assertEquals(1, continued)
    }
}
