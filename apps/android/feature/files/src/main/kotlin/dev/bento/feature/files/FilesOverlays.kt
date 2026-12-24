package dev.bento.feature.files

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.DriveItemResponse
import dev.bento.data.upload.UploadsState
import dev.bento.designsystem.component.BentoFab
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.FloatingAction
import dev.bento.designsystem.component.FloatingActionBar
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Bottom layers: snackbar, decrypting card, audio mini player, upload card, then the selection bar or the FAB. */
@Composable
internal fun FilesOverlays(
    state: FilesState,
    uploads: UploadsState,
    audio: AudioState,
    actions: FilesActions,
    snackbar: BentoSnackbarHostState,
    fabExpanded: Boolean
) {
    Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Bottom) {
        BentoSnackbarHost(snackbar)
        state.preparing?.let { PreparingCard(it, actions.onCancelPreparing) }
        AudioMiniPlayer(audio, actions.onToggleAudio, actions.onCloseAudio)
        UploadCard(uploads, actions.onPauseUploads, actions.onResumeUploads, actions.onDismissUploads)
        if (state.selecting) {
            FilesSelectionBar(state.selectedItems, actions)
        } else {
            Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.End) {
                BentoFab(
                    stringResource(StringsR.string.files_new),
                    BentoIcons.Plus,
                    actions.onNew,
                    expanded = fabExpanded
                )
            }
        }
    }
}

@Composable
private fun FilesSelectionBar(selected: List<DriveItemResponse>, actions: FilesActions) {
    val transfers = LocalSpaceSlots.current.transferActions
    FloatingActionBar(
        visible = true,
        title = pluralCountResource(StringsR.plurals.common_count_selected, selected.size),
        compactTitle = formatCount(selected.size),
        actions = listOf(
            FloatingAction(BentoIcons.Share2, stringResource(StringsR.string.common_action_share), {
                actions.onShare(selected)
            }),
            FloatingAction(BentoIcons.FolderInput, stringResource(StringsR.string.common_action_move), {
                actions.onMove(selected)
            }),
            FloatingAction(BentoIcons.Download, stringResource(StringsR.string.common_action_download), {
                actions.onDownload(selected)
            }),
            FloatingAction(BentoIcons.Trash2, stringResource(StringsR.string.common_action_delete), {
                actions.onTrash(selected)
            }, destructive = true)
        ),
        overflow = listOf(
            FloatingAction(BentoIcons.Pin, stringResource(StringsR.string.files_menu_offline), {
                actions.onPin(selected, true)
            }),
            FloatingAction(
                BentoIcons.Check,
                stringResource(StringsR.string.common_action_select_all),
                actions.onSelectAll
            )
        ) + transfers.map { action ->
            FloatingAction(action.icon, action.label, { action.onSelectItems(selected, actions.onClearSelection) })
        },
        onClose = actions.onClearSelection,
        modifier = Modifier.padding(16.dp)
    )
}

@Composable
private fun PreparingCard(preparing: Preparing, onCancel: () -> Unit) {
    val c = BentoTheme.colors
    Column(
        Modifier.fillMaxWidth().padding(
            horizontal = 16.dp,
            vertical = 8.dp
        ).background(c.raised, BentoShapes.lg).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(StringsR.string.files_preparing, preparing.name),
                Modifier.weight(1f),
                color = c.ink,
                style = BentoTheme.typography.label
            )
            BentoIconButton(BentoIcons.X, stringResource(StringsR.string.common_action_cancel), onCancel, dense = true)
        }
        ProgressBar(preparingProgress(preparing), Modifier.fillMaxWidth())
    }
}
