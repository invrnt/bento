package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.api.generated.SpaceEventItemResponse
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SpaceBackupDestination
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceSlots
import dev.bento.designsystem.component.SpaceTransferAction
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.feature.files.LocalBentoImageLoader
import dev.bento.feature.files.di.FilesEntryPoint
import dev.bento.strings.R as StringsR

/**
 * What shared spaces add to Fotos, Archivos, the viewer, Papelera, Ajustes › Respaldo and Compartir
 * (design/shared-spaces.md, Stage 38; owner: the Library writer):
 *
 * - `newsStrip`: `PhotosContent`, under the top bar.
 * - `transferActions`: menus of the viewer, the photo selection (whole months too, as `selectionIds`), an Archivos item
 *   and the Archivos selection.
 * - `addedBy`: the information panel of the viewer.
 * - `backupDestination`: each folder of the backup folder chooser.
 * - `movesToUndo`: Papelera, under its title.
 * - `shareDestination`: the share sheet, above its destination folder ([ShareSpaceSlots]).
 *
 * `messages` shows results over whatever screen is open. What they start is followed by [SpaceLibraryOverlay].
 * [library] is null only in tests of the shell alone.
 */
@Composable
internal fun rememberSpaceSlots(
    current: SpaceRef,
    messages: BentoSnackbarHostState,
    library: SpaceLibraryViewModel?,
    navigation: SpacesNavigation
): SpaceSlots {
    if (library == null) return remember(messages) { SpaceSlots(messages = messages) }
    val state by library.spaces.collectAsStateWithLifecycle()
    val transfers by library.transfers.state.collectAsStateWithLifecycle()
    val goTo by rememberUpdatedState(navigation)
    val canUndo = transfers.undoable.isNotEmpty()
    val choices = transferChoices(current, state.destinations(), canUndo).map { it to transferLabel(it) }
    return remember(current, messages, library, choices) {
        SpaceSlots(
            newsStrip = if (current.isPersonal) null else newsSlot(library) { goTo.file(it.assetId, it.folderId) },
            transferActions = choices.map { (choice, label) -> transferAction(choice, label, current, library) },
            addedBy = { AddedByRow(it) },
            backupDestination = backupSlot(library),
            messages = messages,
            movesToUndo = if (canUndo) movesSlot(library) else null
        )
    }
}

/** An entry of a menu; without [mode], the one that opens what can be undone. */
internal data class TransferChoice(val mode: String?, val targets: List<SpaceRef>) {
    val isMove: Boolean get() = mode == SpaceValues.MOVE
}

/**
 * From Mi espacio, to the shared space by its name, or "a otro espacio" with several. From a shared one, first back to
 * Mi espacio. Undoing is offered also when no other space is left.
 */
internal fun transferChoices(
    current: SpaceRef,
    destinations: List<SpaceRef>,
    canUndo: Boolean
): List<TransferChoice> {
    val (personal, shared) = destinations.filter { it.id != current.id }.partition { it.isPersonal }
    val groups = listOf(personal, shared).filter { it.isNotEmpty() }
    return groups.flatMap { targets ->
        listOf(TransferChoice(SpaceValues.COPY, targets), TransferChoice(SpaceValues.MOVE, targets))
    } + listOfNotNull(TransferChoice(null, emptyList()).takeIf { canUndo })
}

@Composable
private fun transferLabel(choice: TransferChoice): String {
    val only = choice.targets.singleOrNull()
    return when {
        choice.mode == null -> stringResource(StringsR.string.spaces_transfer_undo_moves)

        only == null -> stringResource(
            if (choice.isMove) {
                StringsR.string.spaces_transfer_move_elsewhere
            } else {
                StringsR.string.spaces_transfer_copy_elsewhere
            }
        )

        only.isPersonal -> stringResource(
            if (choice.isMove) {
                StringsR.string.spaces_transfer_move_personal
            } else {
                StringsR.string.spaces_transfer_copy_personal
            }
        )

        else -> stringResource(
            if (choice.isMove) StringsR.string.spaces_transfer_move_to else StringsR.string.spaces_transfer_copy_to,
            spaceName(only.name)
        )
    }
}

private fun transferAction(
    choice: TransferChoice,
    label: String,
    source: SpaceRef,
    library: SpaceLibraryViewModel
): SpaceTransferAction {
    val icon: ImageVector = when {
        choice.mode == null -> BentoIcons.Undo2
        choice.isMove -> BentoIcons.FolderInput
        else -> BentoIcons.Copy
    }
    return SpaceTransferAction(label, icon) { selection, onStarted ->
        if (choice.mode == null) {
            library.showMoves(true)
        } else {
            library.transfers.ask(TransferDraft(choice.mode, source, choice.targets, selection), onStarted)
        }
    }
}

private fun newsSlot(
    library: SpaceLibraryViewModel,
    onFile: (SpaceEventItemResponse) -> Unit
): @Composable (onOpenItem: (assetId: String) -> Unit) -> Unit = { onPhoto ->
    val news by library.news.state.collectAsStateWithLifecycle()
    BentoImages {
        NewsStrip(news, NewsActions(library.news::open, library.news::dismiss, onPhoto, onFile))
    }
}

private fun backupSlot(library: SpaceLibraryViewModel): SpaceBackupDestination = { folder, onSelect, reload ->
    val state by library.spaces.collectAsStateWithLifecycle()
    BackupDestinationRow(state, folder) { target -> library.backup.ask(folder, target, onSelect, reload) }
}

private fun movesSlot(library: SpaceLibraryViewModel): @Composable () -> Unit = {
    SettingsRow(
        title = stringResource(StringsR.string.spaces_transfer_undo_moves),
        onClick = { library.showMoves(true) },
        icon = BentoIcons.Undo2
    )
}

/** The loader that knows the engine's thumbnails; none in previews and screenshots. */
@Composable
private fun BentoImages(content: @Composable () -> Unit) {
    val context = LocalContext.current
    val loader = remember(context) { runCatching { FilesEntryPoint.get(context).imageLoader() }.getOrNull() }
    CompositionLocalProvider(LocalBentoImageLoader provides loader, content = content)
}

/** Compartir con Bento runs in its own activity: only "Guardar en", starting with the last choice. */
@Composable
fun ShareSpaceSlots(viewModel: SpaceShareViewModel = hiltViewModel(), content: @Composable () -> Unit) {
    val slots = remember(viewModel) {
        SpaceSlots(
            shareDestination = { selected, onSelect ->
                val visible by viewModel.visible.collectAsStateWithLifecycle()
                val state by viewModel.state.collectAsStateWithLifecycle()
                ShareDestination(visible, state, viewModel.last, selected, viewModel::gone) { space ->
                    viewModel.pick(space)
                    onSelect(if (space.isPersonal) null else SpaceLabel(space.id, space.name.orEmpty(), space.color))
                }
            }
        )
    }
    CompositionLocalProvider(LocalSpaceSlots provides slots, content = content)
}
