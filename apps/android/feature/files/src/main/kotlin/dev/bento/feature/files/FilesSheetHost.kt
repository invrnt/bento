package dev.bento.feature.files

import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.api.generated.DriveItemResponse
import dev.bento.designsystem.component.BentoSheet
import dev.bento.strings.R as StringsR

/** The bottom sheet for [FilesState.sheet], if any. */
@Composable
internal fun FilesSheetHost(
    state: FilesState,
    viewModel: FilesViewModel,
    scanAvailable: Boolean,
    launchers: FilesLaunchers
) {
    val sheet = state.sheet ?: return
    val root = stringResource(StringsR.string.files_title)
    BentoSheet(onDismissRequest = viewModel::dismissSheet) {
        when (sheet) {
            FilesSheet.New -> NewSheetBody(
                folderName = state.folderName ?: root,
                scanAvailable = scanAvailable,
                onUploadFiles = launchers::pickFiles,
                onUploadMedia = launchers::pickMedia,
                onUploadFolder = launchers::pickTree,
                onScan = launchers::scan,
                onNewFolder = { viewModel.showSheet(FilesSheet.NewFolder) }
            )

            FilesSheet.NewFolder -> NewFolderSheet(state, viewModel)

            FilesSheet.Sort -> SortSheetBody(state.sort, viewModel::setSort)

            is FilesSheet.ItemMenu -> ItemMenuBody(
                sheet.item,
                pinned = sheet.item.pinnedIn(state.pinned),
                onClose = viewModel::dismissSheet
            ) { action ->
                onMenuAction(viewModel, state, sheet.item, action)
            }

            is FilesSheet.Rename -> RenameItemSheet(sheet.item, state, viewModel)

            is FilesSheet.Move -> MoveItemsSheet(sheet.items, viewModel)

            is FilesSheet.Details -> DetailsSheetBody(
                sheet.item,
                location = detailsLocation(root, state.breadcrumbs.map { it.name }),
                pinned = sheet.item.pinnedIn(state.pinned)
            )

            is FilesSheet.Telegram -> TelegramSheetBody(state.telegram, viewModel::loadChats) {
                viewModel.sendToTelegram(sheet.item, it)
            }

            is FilesSheet.Disclosure -> DisclosureSheetBody(
                sheet.kind,
                viewModel::confirmDisclosure,
                viewModel::dismissSheet
            )

            is FilesSheet.OfflineUnavailable -> OfflineSheetBody(sheet.item, viewModel::dismissSheet)
        }
    }
}

@Composable
private fun NewFolderSheet(state: FilesState, viewModel: FilesViewModel) {
    val field = rememberTextFieldState(stringResource(StringsR.string.files_new_folder_default))
    NameSheetBody(
        title = stringResource(StringsR.string.files_new_folder),
        label = stringResource(StringsR.string.files_new_folder_label),
        confirm = stringResource(StringsR.string.files_new_folder_create),
        field = field,
        error = state.newFolderError,
        busy = state.busy,
        onConfirm = { viewModel.createFolder(field.text.toString()) }
    )
}

@Composable
private fun RenameItemSheet(item: DriveItemResponse, state: FilesState, viewModel: FilesViewModel) {
    val field = rememberTextFieldState(item.name)
    NameSheetBody(
        title = stringResource(StringsR.string.files_rename_title),
        label = stringResource(StringsR.string.files_rename_label),
        confirm = stringResource(StringsR.string.common_action_save),
        field = field,
        error = state.renameError,
        busy = state.busy,
        onConfirm = { viewModel.rename(item, field.text.toString()) }
    )
}

@Composable
private fun MoveItemsSheet(items: List<DriveItemResponse>, viewModel: FilesViewModel) {
    val browser by viewModel.moveBrowser.state.collectAsStateWithLifecycle()
    FolderPickerBody(
        title = stringResource(StringsR.string.files_move_title),
        confirmLabel = stringResource(StringsR.string.files_move_here),
        state = browser,
        onOpen = viewModel.moveBrowser::open,
        onUp = viewModel.moveBrowser::up,
        onSearch = viewModel.moveBrowser::search,
        onCreate = viewModel.moveBrowser::create,
        onConfirm = { viewModel.moveTo(items, it) }
    )
}

private fun onMenuAction(viewModel: FilesViewModel, state: FilesState, item: DriveItemResponse, action: MenuAction) {
    when (action) {
        MenuAction.Open -> {
            viewModel.dismissSheet()
            viewModel.open(item)
        }

        MenuAction.Share -> viewModel.share(listOf(item))

        MenuAction.Download -> viewModel.download(listOf(item))

        MenuAction.Offline -> viewModel.setPinned(item, !item.pinnedIn(state.pinned))

        MenuAction.Move -> viewModel.showSheet(FilesSheet.Move(listOf(item)))

        MenuAction.Rename -> viewModel.showSheet(FilesSheet.Rename(item))

        MenuAction.Favorite -> viewModel.setFavorite(item, item.asset?.favorite != true)

        MenuAction.Telegram -> viewModel.showSheet(FilesSheet.Telegram(item))

        MenuAction.Details -> viewModel.showSheet(FilesSheet.Details(item))

        MenuAction.Delete -> viewModel.trash(listOf(item))
    }
}
