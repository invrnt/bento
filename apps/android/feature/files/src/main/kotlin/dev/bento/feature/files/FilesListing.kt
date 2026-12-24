package dev.bento.feature.files

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoChip
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.LocalSharedSpace
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Sort chip, `Buscar aquí` inside a folder, and the truncated-listing notice. */
@Composable
internal fun FilesToolbar(state: FilesState, actions: FilesActions) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        BentoChip(
            stringResource(
                StringsR.string.files_sort_current,
                stringResource(sortLabel(state.sort.field)).lowercaseFirst()
            ),
            onClick = actions.onSort,
            leadingIcon = BentoIcons.ArrowUpDown
        )
        Spacer(Modifier.weight(1f))
        if (state.folderId != null) {
            BentoIconButton(
                BentoIcons.Search,
                stringResource(StringsR.string.files_search_here),
                actions.onSearchHere,
                dense = true
            )
        }
    }
    if (state.truncated) {
        Text(
            stringResource(StringsR.string.files_truncated, FilesRepository.MAX_LISTING),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.metadata,
            modifier = Modifier.padding(horizontal = 16.dp)
        )
    }
}

@Composable
internal fun FilesEmpty(root: Boolean, onNew: () -> Unit) {
    val space = LocalSharedSpace.current
    EmptyState(
        title = if (space != null && root) {
            stringResource(StringsR.string.spaces_empty_files, space.name)
        } else {
            stringResource(emptyTitleRes(root))
        },
        body = if (space != null) {
            stringResource(StringsR.string.spaces_empty_body, space.name)
        } else {
            stringResource(emptyBodyRes(root))
        },
        icon = BentoIcons.FolderClosed,
        modifier = Modifier.fillMaxSize().padding(24.dp),
        action = {
            BentoButton(
                stringResource(StringsR.string.files_new),
                onNew,
                variant = BentoButtonVariant.Primary,
                leadingIcon = BentoIcons.Plus
            )
        }
    )
}

private fun callbacks(actions: FilesActions) = ItemCallbacks(
    onOpen = actions.onOpen,
    onSelect = actions.onSelect,
    onMenu = actions.onMenu,
    onShare = { actions.onShare(listOf(it)) },
    onFavorite = actions.onFavorite,
    onTrash = { actions.onTrash(listOf(it)) }
)

@Composable
internal fun FilesList(state: FilesState, actions: FilesActions, listState: LazyListState) {
    val callbacks = remember(actions) { callbacks(actions) }
    LazyColumn(
        Modifier.fillMaxSize().testTag("files-list"),
        state = listState,
        contentPadding = PaddingValues(bottom = 160.dp)
    ) {
        items(state.items, key = { it.id }) { item ->
            FileRow(
                item,
                selected = item.id in state.selection,
                selecting = state.selecting,
                pinned = state.pinned,
                callbacks = callbacks
            )
        }
    }
}

@Composable
internal fun FilesGrid(state: FilesState, actions: FilesActions, minDp: Int, gridState: LazyGridState) {
    val callbacks = remember(actions) { callbacks(actions) }
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minDp.dp),
        modifier = Modifier.fillMaxSize().testTag("files-grid"),
        state = gridState,
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 4.dp, bottom = 160.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        items(state.items, key = { it.id }) { item ->
            FileTile(
                item,
                selected = item.id in state.selection,
                selecting = state.selecting,
                pinned = state.pinned,
                callbacks = callbacks
            )
        }
    }
}
