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
import java.io.File
import org.junit.Assert.assertEquals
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
    fun cancellingAnAccessIsOnlyForGoodOnceTheirDeviceShowedItsKeys() {
        val cancel = PeopleDialog.CancelInvite("i", CARLOS, "Carlos Ruiz")
        var state by mutableStateOf(PeopleStates.owner.copy(dialog = cancel))
        compose.setContent { BentoTheme { PeopleDialogs(state, PeopleDialogActions()) } }
        compose.onNodeWithText("¿Cancelar el acceso de Carlos Ruiz?").assertIsDisplayed()
        compose.onNodeWithText("podrás enviarle otra", substring = true).assertIsDisplayed()
        compose.runOnUiThread { state = state.copy(dialog = cancel.copy(introduced = true)) }
        compose.onNodeWithText("Su Bento ya respondió", substring = true).assertIsDisplayed()
        compose.onNodeWithText("podrás enviarle otra", substring = true).assertDoesNotExist()
    }

    @Test
    fun repairingNamesWhomItTakesOut() {
        val repair = PeopleDialog.Repair(damaged = true, RepairForecast("Beto"))
        var state by mutableStateOf(PeopleStates.owner.copy(dialog = repair))
        compose.setContent { BentoTheme { PeopleDialogs(state, PeopleDialogActions()) } }
        compose.onNodeWithText("Beto sale de Familia", substring = true).assertIsDisplayed()
        compose.runOnUiThread { state = state.copy(dialog = repair.copy(forecast = RepairForecast(null))) }
        compose.onNodeWithText("no sale nadie", substring = true).assertIsDisplayed()
        compose.runOnUiThread { state = state.copy(dialog = repair.copy(forecast = null)) }
        compose.onNodeWithText("puede que quien lo envió", substring = true).assertIsDisplayed()
    }

    @Test
    fun aRequestWhoseKeyChangedSaysSoAndCannotBeAdmittedYet() {
        val state = PeopleStates.requesting(PeopleStates.asks)
        val old = state.requests.single().key.copy(signPub = "key_0")
        people(state.copy(compared = mapOf(old to true)))
        compose.onNodeWithText("Los emojis de Carlos Ruiz cambiaron", substring = true).assertExists()
        compose.onNodeWithText("Admitir").assertDoesNotExist()
        button("Comparar otra vez").performScrollTo().assertIsEnabled()
    }

    @Test
    fun aRequestThatMayBeAContactSaysNothingAboutIt() {
        val unknown = PeopleFixtures.toInvite(PeopleFixtures.invite(requests = PeopleFixtures.request(contact = null)))
        people(PeopleStates.requesting(unknown))
        compose.onNodeWithText("Admitir").assertExists()
        compose.onNodeWithText("contactos", substring = true).assertDoesNotExist()
    }

    @Test
    fun somebodyVerifiedCanBeComparedAgain() {
        val compared = mutableListOf<CompareSubject>()
        val members = listOf(PeopleStates.ana, PeopleStates.luis)
        people(PeopleStates.owner.copy(members = members), RequestActions(onCompare = { compared += it }))
        compose.onNodeWithContentDescription("Opciones de Luis").performScrollTo().performClick()
        button("Verificar…").performClick()
        assertEquals(listOf<CompareSubject>(CompareSubject.Member(LUIS, "Luis")), compared)
    }

    @Test
    fun aLockedPhoneIsAskedToUnlockAlsoDuringSetup() {
        val block = InvitationBlock.NeedsSetup(InvitationSetup.Unlock)
        val state = InvitationState.Ready(PeopleFixtures.toPreview(PeopleFixtures.preview("vault_not_ready")), block)
        var continued = 0
        compose.setContent {
            BentoTheme {
                SpaceInvitationContent(state, inSetup = true, InvitationActions(onContinueSetup = { continued++ }))
            }
        }
        compose.onNodeWithText("Bento está bloqueado", substring = true).assertExists()
        compose.onNodeWithText("Primero termina", substring = true).assertDoesNotExist()
        button("Desbloquear Bento").performScrollTo().performClick()
        assertEquals(1, continued)
    }

    @Test
    fun whenTelegramAsksToWaitTheFormSaysHowLong() {
        val problem = SpaceProblem("telegram_flood_wait", retryAfterSeconds = 90)
        val state = SpaceCreateState(SpaceCreateStep.Uncertain, limit = 4, name = "Viaje", problem = problem)
        compose.setContent { BentoTheme { SpaceCreateContent(state, {}, {}, {}, {}) } }
        compose.onNodeWithText("Telegram pidió esperar 2 minutos", substring = true).assertExists()
        compose.onNodeWithText("No llegó la confirmación", substring = true).assertDoesNotExist()
    }

    @Test
    fun withSpacesOffTheirSettingsSaySo() {
        compose.setContent {
            BentoTheme {
                SpacesSettingsContent(
                    SpacesState.Disabled,
                    SpacesSettingsState(),
                    alerts = true,
                    navigation = SpacesNavigation(),
                    actions = SpacesSettingsActions(),
                    onBack = {}
                )
            }
        }
        compose.onNodeWithText("Los espacios compartidos no están activados").assertIsDisplayed()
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
        val delete = { name: String ->
            typed += name
            state = state.copy(busy = true)
        }
        compose.setContent { BentoTheme { PeopleDialogs(state, PeopleDialogActions(onDelete = delete)) } }
        button("Eliminar para todos").assertIsNotEnabled()
        compose.onNode(hasSetTextAction()).performTextInput("Familia")
        button("Eliminar para todos").performClick()
        button("Eliminar para todos").performClick()
        button("Volver").assertIsNotEnabled()
        assertEquals(listOf("Familia"), typed)
    }

    @Test
    fun leavingWithThingsNotSentNamesBoth() {
        dialog(PeopleStates.member.copy(dialog = PeopleDialog.LeavePending(uploads = 3, changes = 2)))
        compose.onNodeWithText("3 archivos", substring = true).assertIsDisplayed()
        compose.onNodeWithText("cambios", substring = true).assertIsDisplayed()
    }

    @Test
    fun everySafetyEmojiOfTheEngineHasAName() {
        val source = File("../../../engine/crates/bento-adapters/src/security/pairing_crypto.rs").readText()
        val list = source.substringAfter("pub const SAS_EMOJIS: [&str; 64] = [").substringBefore("];")
        val engine = Regex("^\\s*\"(.+?)\"", RegexOption.MULTILINE).findAll(list).map { line ->
            Regex("""\\u\{([0-9a-f]+)\}""").findAll(line.groupValues[1])
                .joinToString("") { String(Character.toChars(it.groupValues[1].toInt(radix = 16))) }
                .replace("\uFE0F", "")
        }.toList()
        assertEquals(64, engine.size)
        assertEquals(engine, safetyEmojiNames.keys.toList())
        assertEquals("each has its own name", 64, safetyEmojiNames.values.toSet().size)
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
        compose.onNodeWithContentDescription("Cancelar la solicitud para entrar en Piso").assertDoesNotExist()
        compose.onNodeWithContentDescription("Cancelar la solicitud para entrar en Viaje")
            .performScrollTo()
            .performClick()
        assertEquals(listOf<String?>("join_1"), cancelled)
        compose.onNodeWithText("Todavía no compartes ningún espacio").assertDoesNotExist()
        compose.onNodeWithText("Tus espacios compartidos").assertDoesNotExist()
        button("Crear un espacio compartido…").assertIsEnabled()
    }
}
