package dev.bento.feature.spaces

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import dev.bento.data.SpacesState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.spaces.PeopleFixtures.CARLOS
import dev.bento.feature.spaces.PeopleFixtures.EMOJIS
import dev.bento.feature.spaces.PeopleFixtures.LUIS
import dev.bento.testing.SpaceFixtures
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class SpacePeopleUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val asked = mutableListOf<PeopleDialog>()

    private fun people(state: SpacePeopleState, requests: RequestActions = RequestActions()) = compose.setContent {
        BentoTheme {
            SpacePeopleContent(state, PeopleActions(onAsk = { asked += it }, requests = requests), onBack = {})
        }
    }

    private fun dialog(state: SpacePeopleState, actions: PeopleDialogActions = PeopleDialogActions()) =
        compose.setContent { BentoTheme { PeopleDialogs(state, actions) } }

    private fun button(text: String) = compose.onNode(hasText(text) and hasClickAction())

    @Test
    fun aMemberOnlySeesWhatTheyCanDo() {
        people(PeopleStates.member)
        compose.onNodeWithText("Invitar").assertDoesNotExist()
        compose.onNodeWithText("Reparar acceso").assertDoesNotExist()
        compose.onNodeWithText("Eliminar Familia", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Salir de Familia…").performScrollTo().performClick()
        assertEquals(listOf<PeopleDialog>(PeopleDialog.Leave), asked)
    }

    @Test
    fun cancellingTheAccessOfSomebodyLetInAsksAboutThatPerson() {
        people(PeopleStates.owner)
        button("Cancelar el acceso de Carlos Ruiz…").performScrollTo().performClick()
        assertEquals(
            listOf<PeopleDialog>(PeopleDialog.CancelInvite("inv_granted", CARLOS, "Carlos Ruiz", false)),
            asked
        )
    }

    @Test
    fun theDialogSaysThatCancellingAnAccessIsForGood() {
        dialog(PeopleStates.owner.copy(dialog = PeopleDialog.CancelInvite("i", CARLOS, "Carlos Ruiz")))
        compose.onNodeWithText("¿Cancelar el acceso de Carlos Ruiz?").assertIsDisplayed()
        compose.onNodeWithText("Esa cuenta de Telegram no podrá entrar a Familia", substring = true).assertIsDisplayed()
    }

    @Test
    fun aMemberComingBackIsComparedFirstAndIsNotCalledAStranger() {
        val compared = mutableListOf<CompareSubject>()
        people(PeopleStates.requesting(PeopleStates.comesBack), RequestActions(onCompare = { compared += it }))
        compose.onNodeWithText("Devolver acceso").assertDoesNotExist()
        compose.onNodeWithText("contactos", substring = true).assertDoesNotExist()
        button("Comparar emojis").performScrollTo().performClick()
        assertEquals(LUIS, (compared.single() as CompareSubject.Asker).request.person.userId)
    }

    @Test
    fun emojisAreReadByNameAndOnceTheyChangeThereIsNothingToAnswer() {
        val compare = PeopleDialog.Compare(CompareSubject.Member(LUIS, "Luis"), EMOJIS)
        var state by mutableStateOf(PeopleStates.owner.copy(dialog = compare))
        compose.setContent { BentoTheme { PeopleDialogs(state, PeopleDialogActions()) } }
        compose.onNodeWithContentDescription("Emojis de seguridad: ", substring = true).assertExists()
        button("Coinciden").assertIsEnabled()
        compose.runOnUiThread { state = state.copy(dialog = compare.copy(changed = true)) }
        compose.onNodeWithText("Coinciden").assertDoesNotExist()
        compose.onNodeWithText("No coinciden").assertDoesNotExist()
        button("Comparar otra vez").assertIsEnabled()
    }

    @Test
    fun deletingNeedsTheNameAndCannotBeTappedTwice() {
        val typed = mutableListOf<String>()
        var state by mutableStateOf(PeopleStates.owner.copy(dialog = PeopleDialog.Delete))
        compose.setContent { BentoTheme { PeopleDialogs(state, PeopleDialogActions(onDelete = { typed += it })) } }
        button("Eliminar para todos").assertIsNotEnabled()
        compose.onNode(hasSetTextAction()).performTextInput("Familia")
        button("Eliminar para todos").performClick()
        assertEquals(listOf("Familia"), typed)
        compose.runOnUiThread { state = state.copy(busy = true) }
        compose.waitForIdle()
        button("Volver").assertIsNotEnabled()
        assertEquals(1, typed.size)
    }

    @Test
    fun leavingWithThingsNotSentNamesBoth() {
        dialog(PeopleStates.member.copy(dialog = PeopleDialog.LeavePending(uploads = 3, changes = 2)))
        compose.onNodeWithText("3 archivos", substring = true).assertIsDisplayed()
        compose.onNodeWithText("cambios", substring = true).assertIsDisplayed()
    }

    @Test
    fun everySafetyEmojiOfTheEngineHasAName() {
        assertEquals(64, safetyEmojiNames.size)
        assertTrue(EMOJIS.all { it in safetyEmojiNames })
    }

    @Test
    fun aRequestIsCancelledFromSettingsOnlyWhileItWaits() {
        val cancelled = mutableListOf<String?>()
        val joins = listOf(
            SpaceFixtures.join(name = "Viaje"),
            SpaceFixtures.join("join_2", "joining", "Piso")
        ).map(PeopleFixtures::toJoin)
        compose.setContent {
            BentoTheme {
                SpacesSettingsContent(
                    SpacesState.Ready(emptyList(), limit = 4, canCreate = true, joins = joins),
                    SpacesSettingsState(),
                    alerts = true,
                    navigation = SpacesNavigation(),
                    actions = SpacesSettingsActions(onAskCancel = { cancelled += it?.id }),
                    onBack = {}
                )
            }
        }
        compose.onNodeWithContentDescription("Cancelar la solicitud para entrar a Piso").assertDoesNotExist()
        compose.onNodeWithContentDescription("Cancelar la solicitud para entrar a Viaje")
            .performScrollTo()
            .performClick()
        assertEquals(listOf<String?>("join_1"), cancelled)
    }
}
