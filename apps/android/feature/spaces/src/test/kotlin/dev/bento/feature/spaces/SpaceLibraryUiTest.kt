package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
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
        SpaceDialogCard(draft.title(), { TransferDialogButtons(draft, actions) }) { TransferDialogBody(draft, actions) }
    }

    private fun tray(vararg groups: TransferGroup, actions: TransferCardActions = TransferCardActions()) = show {
        TransferTray(groups.toList(), SpaceRef.PERSONAL_ID, { state.nameOf(it) }, actions)
    }

    private val folder = SpaceTransferSelection(emptyList(), folderIds = listOf("f_1"), fromFiles = true)

    @Test
    fun aMoveSaysWhoWillSeeItAndEverythingThatGoes() {
        dialog(TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), folder))
        compose.onNodeWithText("Mover 1 carpeta a Familia").assertIsDisplayed()
        compose.onNodeWithText("Los verán todas las personas de Familia.").assertExists()
        compose.onNodeWithText("1 carpeta y todo lo que contiene.").assertExists()
        compose.onNodeWithText("Mover").assertIsEnabled()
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
        val files = mutableListOf<NewsItem>()
        val document = NewsItem("a2", isMedia = false, name = "Plan.pdf", mimeType = "application/pdf")
        show {
            NewsStrip(
                NewsState(family, event(eventJson(count = 2, media = 1)), open = true, items = listOf(document)),
                NewsActions(onPhoto = { photos += it }, onFile = { files += it })
            )
        }
        compose.onNodeWithContentDescription("Plan.pdf").performClick()
        assertTrue(photos.isEmpty())
        assertEquals(listOf(document), files)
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
