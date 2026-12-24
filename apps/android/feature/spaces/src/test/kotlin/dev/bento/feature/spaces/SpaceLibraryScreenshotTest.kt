package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.designsystem.component.SpaceAttribution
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
import dev.bento.feature.spaces.SpaceLibraryFixtures.trip
import dev.bento.testing.BentoScreenshots
import dev.bento.testing.SpaceFixtures
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Dates are of a past year, so the pictures never change with the calendar. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = BentoScreenshots.QUALIFIERS)
class SpaceLibraryScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    private val state = ready(SpaceFixtures.space(), SpaceFixtures.space(trip.id, "Viaje"))
    private val selection = SpaceTransferSelection(listOf("a1", "a2", "a3"), folderIds = listOf("f_1"))
    private val move = TransferDraft(SpaceValues.MOVE, SpaceRef.PERSONAL, listOf(family), selection)
    private val camera = SpaceBackupFolder("s_cam", "Cámara", family.id)

    // 2024-12-03T12:00:00Z
    private val ended = camera.copy(
        spaceId = "space_old",
        error = "space_ended",
        endedFiles = 12,
        sinceMs = 1_733_227_200_000
    )

    private fun shot(name: String, content: @Composable () -> Unit) =
        BentoScreenshots.capture(compose, "screenshots", name, content)

    private fun card(
        name: String,
        title: @Composable () -> String,
        actions: @Composable () -> Unit,
        status: (@Composable () -> Unit)?,
        body: @Composable () -> Unit
    ) = shot(name) { DialogOnScreen(title(), actions, status, body) }

    private fun dialog(name: String, draft: TransferDraft) = card(
        name,
        { draft.title() },
        { TransferDialogButtons(draft, TransferDialogActions()) },
        draft.status(),
        { TransferDialogBody(draft, TransferDialogActions()) }
    )

    private fun backup(name: String, question: BackupQuestion) = card(
        name,
        { question.title() },
        { BackupQuestionButtons(question, {}, {}, {}) },
        question.status(),
        { BackupQuestionBody(question) }
    )

    private fun tray(name: String, vararg groups: TransferGroup) = shot(name) {
        BoxWithConstraints(Modifier.fillMaxSize().padding(16.dp), contentAlignment = Alignment.BottomCenter) {
            TransferTray(
                groups.toList(),
                SpaceRef.PERSONAL_ID,
                { state.nameOf(it) },
                TransferCardActions(),
                maxHeight = trayMaxHeight(maxHeight, LocalDensity.current.fontScale)
            )
        }
    }

    private fun page(name: String, content: @Composable () -> Unit) = shot(name) {
        Column(Modifier.fillMaxSize().background(BentoTheme.colors.surface).padding(vertical = 16.dp)) { content() }
    }

    @Test fun move() = dialog("transfer-move", move)

    @Test fun sending() = dialog("transfer-sending", move.copy(sending = true))

    @Test fun chooseASpace() = dialog(
        "transfer-choose",
        TransferDraft(SpaceValues.COPY, SpaceRef.PERSONAL, listOf(family, trip), selection)
    )

    @Test fun partlySent() = dialog(
        "transfer-partly-sent",
        move.copy(sent = listOf("tr_1"), problem = TransferProblem("selection_not_found"))
    )

    @Test fun moving() = tray("transfer-tray-moving", group(transferJson(total = 24, copied = 8, undoable = true)))

    @Test fun endedWithFailures() = tray(
        "transfer-tray-failures",
        group(
            transferJson(
                state = "completed",
                total = 24,
                copied = 21,
                done = 21,
                failed = 3,
                failures = listOf("disk_full", "disk_full", "asset_not_found"),
                undoable = true
            )
        )
    )

    @Test fun closedInTheMiddle() = tray(
        "transfer-tray-unsent",
        group(transferJson(state = "completed", total = 24, copied = 24, done = 24, undoable = true))
            .copy(unsent = true)
    )

    @Test fun undoneInPart() = tray(
        "transfer-tray-undone",
        group(transferJson(state = "completed", total = 24, failed = 4, undone = true))
    )

    @Test fun recentMoves() = page("transfer-recent") {
        RecentMovesBody(
            listOf(
                group(transferJson(state = "completed", total = 24, copied = 24, done = 24, undoable = true)),
                group(
                    transferJson(
                        state = "completed",
                        total = 1,
                        copied = 1,
                        done = 1,
                        source = family.id,
                        target = SpaceRef.PERSONAL_ID,
                        undoable = true
                    )
                )
            ),
            { state.nameOf(it) },
            {}
        )
    }

    @Test fun news() = page("news-strip") { NewsStrip(NewsState(family, event(eventJson())), NewsActions()) }

    @Test fun newsOpen() = page("news-strip-open") {
        val samples = listOf(sample("a1"), sample("a2", "pdf", "Itinerario del viaje.pdf"))
        NewsStrip(
            NewsState(family, event(eventJson(count = 5, media = 4, samples = samples)), open = true),
            NewsActions()
        )
    }

    @Test fun addedBy() = page("added-by") { AddedByRow(SpaceAttribution(9, "Carlos", "2024-12-03T12:00:00Z")) }

    @Test fun backupOfAnEndedSpace() =
        backup("backup-question-ended", BackupQuestion(ended, family, checking = false))

    @Test fun backupWithWhatItHad() = backup(
        "backup-question-before",
        BackupQuestion(
            camera.copy(sinceMs = 1_733_227_200_000),
            SpaceRef.PERSONAL,
            checking = false,
            includeBefore = true
        )
    )

    @Test fun backupNotApplied() = backup(
        "backup-question-not-applied",
        BackupQuestion(camera, SpaceRef.PERSONAL, checking = false, error = BackupChoiceError.NotApplied)
    )

    @Test fun backupRows() = page("backup-destination") {
        BackupDestinationRow(state, camera) {}
        BackupDestinationRow(state, ended) {}
    }

    @Test fun shareTo() = page("share-destination") {
        SpacePicker(
            label = "Guardar en",
            description = "Guardar en Familia. Cambiar de espacio",
            value = "Familia",
            current = family,
            spaces = state.destinations(),
            note = "Se guardará en Familia. Lo verán todas sus personas.",
            onPick = {},
            initiallyOpen = true
        )
    }
}
