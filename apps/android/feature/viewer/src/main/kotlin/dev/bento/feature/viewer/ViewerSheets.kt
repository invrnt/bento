package dev.bento.feature.viewer

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.media3.common.Player
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.date.EditDateMode
import dev.bento.feature.photos.date.EditDateResult
import dev.bento.feature.photos.date.EditDateSheet
import dev.bento.strings.R as StringsR

@Composable
private fun isWide(): Boolean = LocalConfiguration.current.screenWidthDp >= 600

@Composable
internal fun infoCallbacks(navigation: ViewerNavigation, onRename: () -> Unit, onEditDate: () -> Unit): InfoCallbacks {
    val context = LocalContext.current
    return InfoCallbacks(
        onRename = onRename,
        onOpenFolder = navigation.openFolder,
        onOpenMaps = { lat, lng ->
            val uri = Uri.parse("geo:$lat,$lng?q=$lat,$lng")
            runCatching {
                context.startActivity(Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            }
        },
        onOpenActivity = navigation.openActivity,
        onEditDate = onEditDate,
        onOpenPerson = navigation.openPerson
    )
}

/** On wide screens the info is a side pane next to the photo instead of a bottom sheet. */
@Composable
internal fun ViewerInfoPane(asset: AssetResponse, info: ViewerInfo?, callbacks: InfoCallbacks, onClose: () -> Unit) {
    val c = BentoTheme.colors
    Column(
        Modifier
            .width(360.dp)
            .fillMaxHeight()
            .background(c.raised)
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .verticalScroll(rememberScrollState())
            .padding(16.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(StringsR.string.viewer_info),
                color = c.ink,
                style = BentoTheme.typography.sectionTitle,
                modifier = Modifier.weight(1f)
            )
            BentoIconButton(BentoIcons.X, stringResource(StringsR.string.common_action_close), onClose)
        }
        ViewerInfoContent(asset, info, callbacks)
    }
}

/** The viewer-only sheets: info (narrow screens), rename, playback speed and date editing. */
@Composable
internal fun ViewerSheetHost(
    state: ViewerScreenState,
    asset: AssetResponse?,
    info: ViewerInfo?,
    actions: MediaActions?,
    callbacks: InfoCallbacks,
    player: () -> Player?,
    onEditDate: (AssetResponse, EditDateResult) -> Unit
) {
    when (state.viewerSheet) {
        ViewerSheet.Info -> if (!isWide() && asset != null) {
            ViewerInfoSheet(asset, info, callbacks) { state.closeInfo() }
        }

        ViewerSheet.Rename -> if (asset != null && actions != null) {
            RenameSheet(asset.filename, onSave = { name ->
                actions.rename(asset, name)
                state.viewerSheet = null
            }, onDismiss = { state.viewerSheet = null })
        }

        ViewerSheet.Speed -> SpeedSheet(state.speed, onSelect = {
            state.speed = it
            player()?.setPlaybackSpeed(it)
            state.viewerSheet = null
        }, onDismiss = { state.viewerSheet = null })

        ViewerSheet.EditDate -> if (asset != null) {
            val dated = editDateSourceOf(info, asset)
            EditDateSheet(
                mode = EditDateMode.Single(editDateLocalOf(dated), dated.takenOffsetMin?.toInt()),
                onConfirm = { result ->
                    state.viewerSheet = null
                    onEditDate(dated, result)
                },
                onDismiss = { state.viewerSheet = null }
            )
        }

        null -> Unit
    }
}
