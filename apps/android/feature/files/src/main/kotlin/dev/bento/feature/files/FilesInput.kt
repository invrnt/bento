package dev.bento.feature.files

import android.app.Activity
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draganddrop.DragAndDropEvent
import androidx.compose.ui.draganddrop.DragAndDropTarget
import androidx.compose.ui.draganddrop.toAndroidDragEvent
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.data.upload.PickedContent
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Drag and drop in: content URIs dropped on Archivos become uploads; [setDropping] drives the drop overlay. */
internal fun filesDropTarget(
    activity: Activity?,
    onDrop: (List<PickedContent>) -> Unit,
    setDropping: (Boolean) -> Unit
) =
    object : DragAndDropTarget {
        override fun onEntered(event: DragAndDropEvent) {
            setDropping(true)
        }

        override fun onExited(event: DragAndDropEvent) {
            setDropping(false)
        }

        override fun onEnded(event: DragAndDropEvent) {
            setDropping(false)
        }

        override fun onDrop(event: DragAndDropEvent): Boolean {
            setDropping(false)
            val drag = event.toAndroidDragEvent()
            activity?.requestDragAndDropPermissions(drag)
            val clip = drag.clipData ?: return false
            val items = (0 until clip.itemCount).mapNotNull {
                clip.getItemAt(it).uri?.toString()
            }.map { PickedContent(it) }
            onDrop(items)
            return items.isNotEmpty()
        }
    }

/** The "drop here" highlight over the whole screen while a drag hovers it. */
@Composable
internal fun FilesDropOverlay() {
    Box(
        Modifier.fillMaxSize().padding(8.dp).border(2.dp, BentoTheme.colors.accent, BentoShapes.lg)
            .background(BentoTheme.colors.accentSoft.copy(alpha = 0.4f), BentoShapes.lg),
        contentAlignment = Alignment.Center
    ) {
        Text(
            stringResource(StringsR.string.files_drop_here),
            color = BentoTheme.colors.accentInk,
            style = BentoTheme.typography.sectionTitle
        )
    }
}

/** Keyboard shortcuts: Ctrl+A select all, Ctrl+F search here, Delete trashes and Escape clears the selection. */
internal fun handleKey(event: KeyEvent, state: FilesState, actions: FilesActions): Boolean = when {
    event.isCtrlPressed && event.key == Key.A -> {
        actions.onSelectAll()
        true
    }

    event.isCtrlPressed && event.key == Key.F -> {
        actions.onSearchHere()
        true
    }

    event.key == Key.Delete && state.selecting -> {
        actions.onTrash(state.selectedItems)
        true
    }

    event.key == Key.Escape && state.selecting -> {
        actions.onClearSelection()
        true
    }

    else -> false
}
