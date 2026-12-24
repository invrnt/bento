package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.width
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.data.SpacesState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.spaces.PeopleFixtures.EMOJIS
import dev.bento.testing.SpaceFixtures
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What an invitation says to who gets it and to who made it, and the code that carries it. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class SpaceInvitationUiTest {
    @get:Rule
    val compose = createComposeRule()

    private fun join(state: String, readmission: Boolean = false): SpaceJoinResponse =
        PeopleFixtures.toJoin(SpaceFixtures.join(state = state, readmission = readmission)).copy(safetyEmojis = EMOJIS)

    private fun invitation(state: InvitationState, actions: InvitationActions = InvitationActions()) =
        compose.setContent { BentoTheme { SpaceInvitationContent(state, inSetup = false, actions) } }

    private fun emojis() = compose.onNodeWithContentDescription("Emojis de seguridad: ", substring = true)

    @Test
    fun somebodyComingBackSeesTheEmojisTheOrganizerHasToCompare() {
        var closed = 0
        val following = InvitationState.Following(join("joining", readmission = true), mounted = true)
        invitation(following, InvitationActions(onDecline = { closed++ }))
        compose.onNodeWithText("Esperando a que Ana te devuelva el acceso").assertExists()
        compose.onNodeWithText("Compara estos emojis con Ana", substring = true).assertExists()
        emojis().assertExists()
        compose.onNodeWithText("Ya te admitieron", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Cancelar solicitud").assertDoesNotExist()
        compose.onNode(hasText("Volver a Bento") and hasClickAction()).performScrollTo().performClick()
        assertEquals(1, closed)
    }

    @Test
    fun somebodyNewComparesOnceInside() {
        var state by mutableStateOf(InvitationState.Following(join("waiting_approval")))
        compose.setContent { BentoTheme { SpaceInvitationContent(state, inSetup = false, InvitationActions()) } }
        compose.onNodeWithText("Cuando entres, tú y Ana podrán comparar", substring = true).assertExists()
        emojis().assertExists()
        compose.runOnUiThread { state = InvitationState.Following(join("joining")) }
        compose.onNodeWithText("Ya te admitieron en Familia").assertExists()
        emojis().assertDoesNotExist()
    }

    @Test
    fun ajustesShowsTheEmojisOfSomebodyComingBackWithoutOfferingToCancel() {
        val joins = listOf(join("joining", readmission = true))
        compose.setContent {
            BentoTheme {
                SpacesSettingsContent(
                    SpacesState.Ready(emptyList(), limit = 4, canCreate = true, joins = joins),
                    SpacesSettingsState(),
                    alerts = true,
                    navigation = SpacesNavigation(),
                    actions = SpacesSettingsActions(),
                    onBack = {}
                )
            }
        }
        compose.onNodeWithText("Esperando a que Ana te devuelva el acceso").assertExists()
        emojis().assertExists()
        compose.onNodeWithText("Cancelar solicitud").assertDoesNotExist()
    }

    @Test
    fun onlyAnInvitationThatLeadsInSaysWhatIsInside() {
        val preview = PeopleFixtures.toPreview(PeopleFixtures.preview())
        var state by mutableStateOf(InvitationState.Ready(preview))
        compose.setContent { BentoTheme { SpaceInvitationContent(state, inSetup = false, InvitationActions()) } }
        val promise = compose.onNodeWithText("Verás lo que hay", substring = true)
        promise.assertExists()
        compose.runOnUiThread { state = InvitationState.Ready(preview, InvitationBlock.Limit(4)) }
        promise.assertExists()
        val over = listOf(
            InvitationBlock.Expired,
            InvitationBlock.Used,
            InvitationBlock.Former,
            InvitationBlock.Own,
            InvitationBlock.Already
        )
        over.forEach { block ->
            compose.runOnUiThread { state = InvitationState.Ready(preview, block) }
            promise.assertDoesNotExist()
        }
        compose.runOnUiThread { state = InvitationState.Ready(preview, InvitationBlock.Used) }
        compose.onNodeWithText("La invitación a Familia ya no sirve").assertExists()
    }

    @Test
    fun thePersonsOwnInvitationSaysThatItIsTheirs() {
        val preview = PeopleFixtures.toPreview(PeopleFixtures.preview("own_space"))
        invitation(InvitationState.Ready(preview, InvitationBlock.Own))
        compose.onNodeWithText("Tu invitación a Familia").assertExists()
        compose.onNodeWithText("Esta invitación es tuya", substring = true).assertExists()
        compose.onNodeWithText("Ana te invita a Familia").assertDoesNotExist()
        compose.onNodeWithText("Pedir entrar").assertDoesNotExist()
    }

    private fun SemanticsNodeInteraction.assertScannable() {
        val width = getUnclippedBoundsInRoot().width
        assertTrue("$width", width >= 260.dp)
    }

    private fun code() = compose.onNodeWithContentDescription("Código para entrar en Familia")

    @Test
    fun theCodeCanBeScannedFromAnotherPhone() {
        compose.setContent {
            BentoTheme {
                Box(Modifier.size(320.dp, 640.dp)) {
                    SpaceInviteContent(InviteStep.Code(PeopleStates.open), PeopleStates.owner, InviteActions(), {})
                }
            }
        }
        code().assertScannable()
    }

    @Test
    fun aPhoneOnItsSideDoesNotShrinkTheCode() {
        compose.setContent {
            BentoTheme { Box(Modifier.size(600.dp, 200.dp)) { InviteCode(PeopleStates.open, "Familia") } }
        }
        code().assertScannable()
    }
}
