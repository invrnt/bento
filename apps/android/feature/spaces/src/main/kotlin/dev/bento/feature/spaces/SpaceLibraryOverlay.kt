package dev.bento.feature.spaces

import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.BentoSnackbarTone
import dev.bento.feature.files.FolderPickerBody
import dev.bento.strings.R as StringsR

/**
 * Over every screen: the question before a copy or a move, its progress, what can be undone, and the question before a
 * change of backup destination. It outlives the menu, screen and space they were started from.
 */
@Composable
internal fun SpaceLibraryOverlay(
    library: SpaceLibraryViewModel,
    current: SpaceRef,
    messages: BentoSnackbarHostState,
    navigation: SpacesNavigation,
    onSelectSpace: (spaceId: String) -> Boolean
) {
    LaunchedEffect(library, current.id) { library.news.show(current) }
    LifecycleResumeEffect(library) {
        library.transfers.refresh()
        onPauseOrDispose { }
    }
    TransferQuestion(library)
    MovesSheet(library)
    BackupChange(library, messages)
    Tray(library, current, navigation, onSelectSpace)
}

@Composable
private fun Tray(
    library: SpaceLibraryViewModel,
    current: SpaceRef,
    navigation: SpacesNavigation,
    onSelectSpace: (String) -> Boolean
) {
    val state by library.spaces.collectAsStateWithLifecycle()
    val transfers by library.transfers.state.collectAsStateWithLifecycle()
    if (transfers.cards.isEmpty() && transfers.loose.isEmpty()) return
    BoxWithConstraints(Modifier.fillMaxSize().navigationBarsPadding(), contentAlignment = Alignment.BottomCenter) {
        TransferTray(
            transfers.cards,
            current.id,
            nameOf = { state.nameOf(it) },
            actions = TransferCardActions(
                onCancel = library.transfers::cancel,
                onUndo = library.transfers::undo,
                onHide = library.transfers::dismiss,
                onOpen = { group ->
                    if (onSelectSpace(group.targetId)) {
                        library.transfers.dismiss(group.key)
                        navigation.library(group.targetId, group.place?.folderId, group.place?.files == true)
                    }
                },
                onActivity = navigation.activity
            ),
            // Above the tabs.
            modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 88.dp),
            maxHeight = trayMaxHeight(maxHeight, LocalDensity.current.fontScale),
            unsent = transfers.loose
        )
    }
}

@Composable
private fun TransferQuestion(library: SpaceLibraryViewModel) {
    val asked by library.transfers.draft.collectAsStateWithLifecycle()
    val picking by library.picking.collectAsStateWithLifecycle()
    val draft = asked ?: return
    val target = draft.target
    if (picking && target != null && draft.canChange) {
        FolderSheet(library, target)
        return
    }
    TransferDialog(
        draft,
        TransferDialogActions(
            onTarget = library.transfers::chooseTarget,
            onPickFolder = library::pickFolder,
            onClearFolder = { library.transfers.chooseFolder(null) },
            onSend = library.transfers::send,
            onClose = library.transfers::close
        )
    )
}

/** Only a real folder can be taken: the top of Archivos would file photos by date, as with no folder. */
@Composable
private fun FolderSheet(library: SpaceLibraryViewModel, target: SpaceRef) {
    val browser by library.folders.state.collectAsStateWithLifecycle()
    BentoSheet(onDismissRequest = library::folderPicked) {
        FolderPickerBody(
            title = stringResource(StringsR.string.spaces_transfer_folder_title, target.inSentence()),
            confirmLabel = stringResource(StringsR.string.spaces_transfer_folder_confirm),
            state = browser,
            onOpen = library.folders::open,
            onUp = library.folders::up,
            onSearch = library.folders::search,
            onCreate = library.folders::create,
            onConfirm = { folder ->
                library.transfers.chooseFolder(folder.copy(spaceId = target.id))
                library.folderPicked()
            },
            rootNote = stringResource(StringsR.string.spaces_transfer_folder_open_one)
        )
    }
}

@Composable
private fun MovesSheet(library: SpaceLibraryViewModel) {
    val open by library.undoing.collectAsStateWithLifecycle()
    if (!open) return
    val state by library.spaces.collectAsStateWithLifecycle()
    val transfers by library.transfers.state.collectAsStateWithLifecycle()
    BentoSheet(
        onDismissRequest = { library.showMoves(false) },
        title = stringResource(StringsR.string.spaces_transfer_recent_title)
    ) {
        RecentMovesBody(
            transfers.undoable,
            nameOf = { state.nameOf(it) },
            onUndo = { key ->
                // The card over the screen tells how it goes.
                library.showMoves(false)
                library.transfers.undo(key)
            }
        )
    }
}

@Composable
private fun BackupChange(library: SpaceLibraryViewModel, messages: BentoSnackbarHostState) {
    val question by library.backup.question.collectAsStateWithLifecycle()
    val saved by library.backup.saved.collectAsStateWithLifecycle()
    question?.let { BackupQuestionDialog(it, library.backup) }
    saved?.let { change ->
        val done = if (change.everything) StringsR.string.spaces_backup_done_all else StringsR.string.spaces_backup_done
        val text = stringResource(done, change.folder, change.target.inSentence())
        LaunchedEffect(change) {
            messages.show(text, tone = BentoSnackbarTone.Success)
            library.backup.savedShown()
        }
    }
}
