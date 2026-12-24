package dev.bento.feature.spaces

import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesState
import dev.bento.designsystem.component.SpaceBackupFolder
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.spaces.SpaceLibraryFixtures.event
import dev.bento.feature.spaces.SpaceLibraryFixtures.eventJson
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import dev.bento.feature.spaces.SpaceLibraryFixtures.group
import dev.bento.feature.spaces.SpaceLibraryFixtures.ready
import dev.bento.feature.spaces.SpaceLibraryFixtures.sample
import dev.bento.feature.spaces.SpaceLibraryFixtures.transferJson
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
class SpaceLibraryUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val state = ready(SpaceFixtures.space())

    private fun show(content: @Composable () -> Unit) =
        compose.setContent { BentoTheme(reducedMotion = true) { content() } }

    private fun dialog(draft: TransferDraft, actions: TransferDialogActions = TransferDialogActions()) = show {
        SpaceDialogCard(draft.title(), { TransferDialogButtons(draft, actions) }, draft.status()) {
            TransferDialogBody(draft, actions)
        }
    }

    private fun tray(vararg groups: TransferGroup, actions: TransferCardActions = TransferCardActions()) = show {
        TransferTray(groups.toList(), SpaceRef.PERSONAL_ID, { state.nameOf(it) }, actions)
    }

    private val folder = SpaceTransferSelection(emptyList(), folderIds = listOf("f_1"), fromFiles = true)

    @Test
    fun aMoveSaysWhoWillSeeItAndEverythingThatGoes() {
        dialog(TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), folder))
        compose.onNodeWithText("Mover 1 carpeta a Familia").assertIsDisplayed()
        compose.onNodeWithText("Lo verán todas las personas de Familia.").assertExists()
        compose.onNodeWithText("Los originales irán", substring = true).assertExists()
        compose.onNodeWithText("1 carpeta y todo lo que contiene.").assertExists()
        compose.onNodeWithText("Mover").assertIsEnabled()
    }

    @Test
    fun oneItemIsSaidInSingular() {
        val photo = SpaceTransferSelection(listOf("a1"))
        var draft by mutableStateOf(TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), photo))
        show { SpaceDialogCard("", {}) { TransferDialogBody(draft, TransferDialogActions()) } }
        compose.onNodeWithText("Lo verán todas las personas de Familia.").assertExists()
        compose.onNodeWithText("El original irá a la papelera de tu espacio", substring = true).assertExists()
        compose.runOnUiThread { draft = TransferDraft(SpaceValues.MOVE, family, listOf(SpaceRef.PERSONAL), photo) }
        compose.onNodeWithText("Dejarán de verlo las demás personas", substring = true).assertExists()
        compose.runOnUiThread { draft = draft.copy(selection = SpaceTransferSelection(listOf("a1", "a2"))) }
        compose.onNodeWithText("Dejarán de verlos las demás personas", substring = true).assertExists()
    }

    @Test
    fun whileItIsSentItSaysSoAndCannotBeCancelled() {
        dialog(TransferDraft(SpaceValues.COPY, SpaceRef.PERSONAL, listOf(family), folder, sending = true))
        compose.onNodeWithText("Preparando…", substring = true).assertExists()
        compose.onNodeWithText("Cancelar").assertIsNotEnabled()
    }

    @Test
    fun withSeveralSpacesNothingIsSentUntilOneIsChosen() {
        val targets = listOf(family, SpaceLibraryFixtures.trip)
        val chosen = mutableListOf<SpaceRef>()
        dialog(
            TransferDraft(SpaceValues.COPY, SpaceRef.PERSONAL, targets, folder),
            TransferDialogActions(onTarget = { chosen += it })
        )
        compose.onNodeWithText("Copiar").assertIsNotEnabled()
        compose.onNodeWithText("Viaje").performClick()
        assertEquals(listOf(SpaceLibraryFixtures.trip), chosen)
    }

    @Test
    fun anExpiredSelectionAsksToSelectAgainInsteadOfRetrying() {
        val problem = TransferProblem("selection_not_found")
        val draft = TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), folder, sent = listOf("tr_1"))
        dialog(draft.copy(problem = problem))
        compose.onNodeWithText("Vuelve a seleccionarlo todo", substring = true).assertExists()
        compose.onNodeWithText("Reintentar").assertDoesNotExist()
        compose.onNodeWithText("Reintenta para", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Cerrar").assertIsEnabled()
    }

    @Test
    fun tooManyIdsNamesTheMostAlsoWhenTheEngineDoesNot() {
        val problem = TransferProblem("validation_failed", "too_many_ids")
        dialog(TransferDraft(SpaceValues.COPY, SpaceRef.PERSONAL, listOf(family), folder, problem = problem))
        compose.onNodeWithText("el máximo es 2", substring = true).assertExists()
        compose.onNodeWithText("Copiar").assertDoesNotExist()
    }

    @Test
    fun whatWasNotSentIsStillKnownAfterTheAppIsClosed() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("transfers_test", Context.MODE_PRIVATE)
        val part = UnsentPart(1_000, 2, SpaceValues.MOVE, SpaceRef.PERSONAL_ID, family.id)
        val record = TransferRecord(mapOf("tr_2" to "tr_1"), listOf(part, part.copy(at = 2_000, group = "tr_1")))
        SharedTransferMemory(prefs).record = record
        val read = SharedTransferMemory(prefs).record
        assertEquals(record.groups, read.groups)
        assertEquals(record.unsent, read.unsent.sortedBy { it.at })
    }

    @Test
    fun aMoveTheAppWasClosedInTheMiddleOfSaysWhatStayed() {
        val part = UnsentPart(1_000, 1, SpaceValues.MOVE, SpaceRef.PERSONAL_ID, family.id)
        val hidden = mutableListOf<String>()
        show {
            val actions = TransferCardActions(onHide = { hidden += it })
            TransferTray(emptyList(), SpaceRef.PERSONAL_ID, { state.nameOf(it) }, actions, unsent = listOf(part))
        }
        compose.onNodeWithText("No todo se movió a Familia", substring = true).assertExists()
        compose.onNodeWithText("Sigue en tu espacio", substring = true).assertExists()
        compose.onNodeWithContentDescription("Ocultar").performClick()
        assertEquals(listOf(part.key), hidden)
    }

    @Test
    fun aMoveOffersCancelAndUndoWhileItCopies() {
        val undone = mutableListOf<String>()
        tray(
            group(transferJson(total = 10, copied = 4, undoable = true)),
            actions = TransferCardActions(onUndo = { undone += it })
        )
        compose.onNodeWithText("Moviendo 10 elementos a Familia…").assertIsDisplayed()
        compose.onNodeWithText("Cancelar").assertIsEnabled()
        compose.onNodeWithText("Deshacer").performClick()
        assertEquals(listOf("tr_1"), undone)
    }

    @Test
    fun anUndoThatReturnedNothingSaysSo() {
        tray(group(transferJson(state = "completed", total = 3, failed = 3, undone = true)))
        compose.onNodeWithText("No se pudo deshacer. Nada volvió a tu espacio.").assertIsDisplayed()
    }

    @Test
    fun aFailureWithoutTheOriginalNeverSaysItIsStillThere() {
        tray(group(transferJson(state = "completed", total = 1, failed = 1, failures = listOf("asset_not_found"))))
        compose.onNodeWithText("El original ya no estaba", substring = true).assertExists()
    }

    /** A phone with the largest font. */
    private fun large(height: Dp, content: @Composable () -> Unit) = show {
        val density = Density(LocalDensity.current.density, fontScale = 2f)
        CompositionLocalProvider(LocalDensity provides density) {
            Box(Modifier.size(width = 360.dp, height = height)) { content() }
        }
    }

    @Test
    fun withTheLargestFontTheButtonsAndTheCloseOfACardStayInSight() {
        val failed = transferJson(
            state = "completed",
            total = 24,
            done = 21,
            failed = 3,
            failures = listOf("disk_full", "asset_not_found", "space_not_ready"),
            undoable = true
        )
        large(800.dp) {
            val height = trayMaxHeight(800.dp, 2f)
            TransferTray(
                listOf(group(failed)),
                SpaceRef.PERSONAL_ID,
                { state.nameOf(it) },
                TransferCardActions(),
                maxHeight = height
            )
        }
        listOf("Ver en Actividad", "Deshacer", "Ver").forEach { compose.onNodeWithText(it).assertIsDisplayed() }
        compose.onNodeWithContentDescription("Ocultar").assertIsDisplayed()
        compose.onNodeWithText("3 elementos", substring = true).assertIsDisplayed()
    }

    @Test
    fun withTheLargestFontWhatWentWrongStaysInSight() {
        val draft = TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), folder)
            .copy(sent = listOf("tr_1"), problem = TransferProblem("disk_full"))
        large(800.dp) {
            SpaceDialogCard(draft.title(), { TransferDialogButtons(draft, TransferDialogActions()) }, draft.status()) {
                TransferDialogBody(draft, TransferDialogActions())
            }
        }
        compose.onNodeWithText("Una parte ya está en marcha", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Reintentar").assertIsDisplayed()
    }

    @Test
    fun theNewsSayFilesWhenNoneIsAPhoto() {
        var opened = 0
        show {
            NewsStrip(
                NewsState(family, event(eventJson(count = 3, media = 0))),
                NewsActions(onOpen = { opened++ })
            )
        }
        compose.onNodeWithText("Carlos añadió 3 archivos", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Ver").performClick()
        assertEquals(1, opened)
    }

    @Test
    fun aDocumentAmongTheNewsNeverOpensAsAPhoto() {
        val photos = mutableListOf<String>()
        val files = mutableListOf<String?>()
        val document = sample("a2", "pdf", "Plan.pdf", "f_docs")
        show {
            NewsStrip(
                NewsState(family, event(eventJson(count = 2, media = 1, samples = listOf(document))), open = true),
                NewsActions(onPhoto = { photos += it }, onFile = { files += it.folderId })
            )
        }
        compose.onNodeWithContentDescription("Plan.pdf").performClick()
        assertTrue(photos.isEmpty())
        assertEquals(listOf("f_docs"), files)
    }

    @Test
    fun aFolderOfAnEndedSpaceNamesTheDateItsFilesGoFrom() {
        // 2024-12-03T12:00:00Z
        val camera = SpaceBackupFolder("s_cam", "Cámara", "space_old", "space_ended", 12, 1_733_227_200_000)
        show { SpaceDialogCard("", {}) { BackupQuestionBody(BackupQuestion(camera, family, checking = false)) } }
        compose.onNodeWithText("Los verán todas las personas de Familia.").assertIsDisplayed()
        compose.onNodeWithText("2024", substring = true).assertExists()
        compose.onNodeWithText("Además se enviarán", substring = true).assertExists()
    }

    @Test
    fun whatTheFolderHadBeforeIsOfferedForMiEspacio() {
        val camera = SpaceBackupFolder("s_cam", "Cámara", family.id, sinceMs = 1_733_227_200_000)
        var question by mutableStateOf(BackupQuestion(camera, SpaceRef.PERSONAL, checking = false))
        show {
            SpaceDialogCard("", {}) {
                BackupQuestionBody(question) { question = question.copy(includeBefore = it) }
            }
        }
        val onward = "El cambio solo cuenta para los que lleguen a partir de ahora."
        compose.onNodeWithText(onward, substring = true).assertExists()
        compose.onNodeWithText("Incluir lo que la carpeta ya tenía").performClick()
        assertTrue(question.everything)
        compose.onNodeWithText(onward, substring = true).assertDoesNotExist()
        question = BackupQuestion(camera.copy(spaceId = SpaceRef.PERSONAL_ID), family, checking = false)
        compose.onNodeWithText("Incluir lo que la carpeta ya tenía").assertDoesNotExist()
    }

    @Test
    fun aShareGoesBackToMiEspacioOnlyWhenItsSpaceIsGoneAndSaysIt() {
        var selected by mutableStateOf(family.id)
        var spaces by mutableStateOf<SpacesState>(SpacesState.Unknown)
        show { ShareDestination(visible = true, spaces, family, selected) { selected = it.id } }
        compose.onNodeWithText("Familia").assertIsDisplayed()
        spaces = ready(SpaceFixtures.space(state = "removed"))
        compose.waitForIdle()
        assertEquals(SpaceRef.PERSONAL_ID, selected)
        compose.onNodeWithText("Familia ya no está disponible. Se guardará en tu espacio.").assertIsDisplayed()
    }
}
