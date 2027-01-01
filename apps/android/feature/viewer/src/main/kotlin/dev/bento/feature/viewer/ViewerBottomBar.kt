package dev.bento.feature.viewer

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.AssetResponse
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoFavoriteButton
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.Disclosure
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.MediaFormat
import dev.bento.feature.photos.MediaSheet
import dev.bento.strings.R as StringsR

/** What the bottom actions open or change. */
internal class ViewerActionHandlers(
    val onSheet: (MediaSheet) -> Unit,
    val onRename: () -> Unit,
    val onDetails: () -> Unit,
    val onSpeed: () -> Unit,
    val onOffline: (AssetResponse, Boolean) -> Unit,
    val onEditDate: () -> Unit,
    val onRotate: (AssetResponse) -> Unit,
    val onEdit: ((AssetResponse) -> Unit)? = null
)

/** Bottom stack: the offline notice, the snackbar, the copy progress and the fading actions bar. */
@Composable
internal fun ViewerBottomBar(
    visible: Boolean,
    current: AssetResponse?,
    info: ViewerInfo?,
    state: ViewerScreenState,
    bars: ViewerBars,
    modifier: Modifier = Modifier
) {
    val actions = bars.actions
    Column(modifier.fillMaxWidth()) {
        if (state.offlineNotice && current != null) {
            Callout(
                tone = CalloutTone.Warning,
                title = stringResource(StringsR.string.viewer_offline_title),
                body = stringResource(StringsR.string.viewer_offline_hint),
                icon = BentoIcons.CloudOff,
                modifier = Modifier.padding(16.dp).testTag(ViewerTestTags.Offline)
            )
        }
        BentoSnackbarHost(bars.snackbar, Modifier.fillMaxWidth())
        if (bars.busy) {
            ProgressBar(
                null,
                Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                label = stringResource(StringsR.string.photos_preparing_copy)
            )
        }
        AnimatedVisibility(
            visible && current != null && actions != null,
            enter = BentoTheme.motion.fadeIn,
            exit = BentoTheme.motion.fadeOut
        ) {
            if (current != null && actions != null) {
                Column {
                    val social = bars.social
                    val ui = social?.ui?.takeIf { it.assetId == current.id }
                    if (social != null && ui != null) {
                        var commentsOpen by remember(current.id) { mutableStateOf(false) }
                        SocialRow(ui, onLike = social.onLike, onComments = { commentsOpen = true })
                        if (commentsOpen) CommentsSheet(social) { commentsOpen = false }
                    }
                    BottomActions(
                        asset = current,
                        pinned = offlinePinnedOf(info, current),
                        actions = actions,
                        handlers = ViewerActionHandlers(
                            onSheet = { state.mediaSheet = it },
                            onRename = { state.viewerSheet = ViewerSheet.Rename },
                            onDetails = state::openInfo,
                            onSpeed = { state.viewerSheet = ViewerSheet.Speed },
                            onOffline = bars.onOffline,
                            onEditDate = { state.viewerSheet = ViewerSheet.EditDate },
                            onRotate = bars.onRotate,
                            onEdit = bars.onEdit
                        )
                    )
                }
            }
        }
    }
}

/** Compartir · Editar (photos) · Favorito · Añadir a álbum · Eliminar · overflow (product/android.md §4.4). */
@Composable
private fun BottomActions(
    asset: AssetResponse,
    pinned: Boolean?,
    actions: MediaActions,
    handlers: ViewerActionHandlers
) {
    val c = BentoTheme.colors
    Row(
        Modifier
            .fillMaxWidth()
            .background(c.black.copy(alpha = 0.35f))
            .windowInsetsPadding(WindowInsets.navigationBars)
            .heightIn(min = 64.dp)
            .padding(horizontal = 8.dp)
            .testTag(ViewerTestTags.Actions),
        horizontalArrangement = Arrangement.SpaceEvenly,
        verticalAlignment = Alignment.CenterVertically
    ) {
        BentoIconButton(BentoIcons.Share2, stringResource(StringsR.string.common_action_share), {
            actions.export(Disclosure.Share) { actions.share(listOf(asset)) }
        }, tint = c.white)
        val onEdit = handlers.onEdit
        if (onEdit != null && !MediaFormat.isVideo(asset)) {
            BentoIconButton(
                BentoIcons.SlidersHorizontal,
                stringResource(StringsR.string.editor_open),
                { onEdit(asset) },
                modifier = Modifier.testTag(ViewerTestTags.Edit),
                tint = c.white
            )
        }
        BentoFavoriteButton(asset.favorite, { actions.favorite(listOf(asset), it) }, onMedia = true)
        BentoIconButton(BentoIcons.SquareLibrary, stringResource(StringsR.string.common_action_add_to_album), {
            handlers.onSheet(MediaSheet.AddToAlbum(listOf(asset.id)))
        }, tint = c.white)
        BentoIconButton(BentoIcons.Trash2, stringResource(StringsR.string.common_action_delete), {
            actions.trash(listOf(asset.id))
        }, tint = c.white)
        OverflowMenu(asset, pinned, actions, handlers)
    }
}

@Composable
private fun OverflowMenu(
    asset: AssetResponse,
    pinned: Boolean?,
    actions: MediaActions,
    handlers: ViewerActionHandlers
) {
    val c = BentoTheme.colors
    var menu by remember { mutableStateOf(false) }
    val isVideo = MediaFormat.isVideo(asset)
    val transfers = LocalSpaceSlots.current.transferActions
    Box {
        BentoIconButton(BentoIcons.EllipsisVertical, stringResource(StringsR.string.ds_more_options), {
            menu = true
        }, tint = c.white)
        DropdownMenu(expanded = menu, onDismissRequest = {
            menu = false
        }, shape = BentoShapes.lg, containerColor = c.raised) {
            @Composable
            fun item(
                icon: androidx.compose.ui.graphics.vector.ImageVector,
                label: String,
                onClick: () -> Unit
            ) = DropdownMenuItem(
                text = { Text(label, color = c.ink, style = BentoTheme.typography.body) },
                leadingIcon = { BentoIcon(icon, null, tint = c.ink) },
                onClick = {
                    menu = false
                    onClick()
                },
                modifier = Modifier.heightIn(min = 48.dp).semantics { contentDescription = label }
            )
            item(BentoIcons.Send, stringResource(StringsR.string.common_action_send_telegram)) {
                handlers.onSheet(MediaSheet.Telegram(listOf(asset)))
            }
            // Links read the photo from this phone's own library, so shared spaces do not offer them.
            if (!isVideo && asset.spaceId == SpaceRef.PERSONAL_ID) {
                item(BentoIcons.Link, stringResource(StringsR.string.public_link_action)) {
                    handlers.onSheet(MediaSheet.PublicLink(asset))
                }
            }
            item(BentoIcons.Download, stringResource(StringsR.string.common_action_save_to_phone)) {
                actions.export(Disclosure.SaveToPhone) { actions.saveToPhone(listOf(asset)) }
            }
            item(BentoIcons.FolderInput, stringResource(StringsR.string.photos_action_move_to_folder)) {
                handlers.onSheet(MediaSheet.Move(listOf(asset)))
            }
            transfers.forEach { action ->
                item(action.icon, action.label) { action.onSelect(SpaceTransferSelection(listOf(asset.id))) {} }
            }
            item(BentoIcons.PencilLine, stringResource(StringsR.string.common_action_rename), handlers.onRename)
            item(BentoIcons.Calendar, stringResource(StringsR.string.viewer_action_edit_date), handlers.onEditDate)
            if (!isVideo) {
                item(BentoIcons.RotateCw, stringResource(StringsR.string.viewer_action_rotate)) {
                    handlers.onRotate(asset)
                }
            }
            item(BentoIcons.ExternalLink, stringResource(StringsR.string.common_action_open_with)) {
                actions.export(Disclosure.OpenWith) { actions.openWith(asset) }
            }
            if (!isVideo) {
                item(BentoIcons.ImageUp, stringResource(StringsR.string.viewer_action_use_as)) {
                    actions.export(Disclosure.OpenWith) { actions.useAs(asset) }
                }
            }
            item(
                BentoIcons.CloudOff,
                stringResource(
                    if (pinned ==
                        true
                    ) {
                        StringsR.string.viewer_action_offline_off
                    } else {
                        StringsR.string.viewer_action_offline
                    }
                )
            ) { handlers.onOffline(asset, pinned != true) }
            if (isVideo) item(BentoIcons.Gauge, stringResource(StringsR.string.viewer_action_speed), handlers.onSpeed)
            item(BentoIcons.Info, stringResource(StringsR.string.viewer_action_details), handlers.onDetails)
        }
    }
}
