package dev.bento.feature.files

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.DriveItemResponse
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.FileKind
import dev.bento.designsystem.component.KindIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** ≥ 840 dp: folder tree pane (list-detail with the content pane). */
@Composable
internal fun FolderTreePane(
    state: FilesState,
    actions: FilesActions,
    onLoadTree: (String?) -> Unit,
    modifier: Modifier
) {
    val c = BentoTheme.colors
    LaunchedEffect(Unit) { if (null !in state.tree) onLoadTree(null) }
    val rows = remember(state.tree, state.expanded) { flattenTree(state.tree, state.expanded) }
    Column(modifier.background(c.surface)) {
        Text(
            stringResource(StringsR.string.files_tree_title),
            color = c.inkMuted,
            style = BentoTheme.typography.labelStrong,
            modifier = Modifier.padding(start = 20.dp, top = 20.dp, bottom = 8.dp)
        )
        LazyColumn(Modifier.fillMaxSize()) {
            item(key = "root") {
                ListRow(
                    headline = stringResource(StringsR.string.files_title),
                    leading = { KindIcon(FileKind.Folder) },
                    onClick = { actions.onNavigate(null) },
                    selected = state.folderId == null
                )
            }
            items(rows, key = { it.first.id }) { (folder, depth) ->
                FolderTreeRow(
                    folder,
                    depth,
                    open = folder.id in state.expanded,
                    selected = state.folderId == folder.id,
                    actions = actions
                )
            }
        }
    }
}

@Composable
private fun FolderTreeRow(
    folder: DriveItemResponse,
    depth: Int,
    open: Boolean,
    selected: Boolean,
    actions: FilesActions
) {
    Row(Modifier.padding(start = (depth * 16).dp), verticalAlignment = Alignment.CenterVertically) {
        BentoIconButton(
            if (open) BentoIcons.ChevronDown else BentoIcons.ChevronRight,
            stringResource(treeToggleLabel(open), folder.name),
            { actions.onToggleTree(folder.id) },
            dense = true
        )
        ListRow(
            headline = folder.name,
            modifier = Modifier.weight(1f),
            leading = { BentoIcon(BentoIcons.Folder, null, tint = BentoTheme.colors.kindFolder) },
            onClick = { actions.onNavigate(folder.id) },
            selected = selected
        )
    }
}
