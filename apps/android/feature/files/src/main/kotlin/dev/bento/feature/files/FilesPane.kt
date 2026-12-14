package dev.bento.feature.files

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.data.upload.UploadsState
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.BentoTopBar
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

/** The content pane: top bar, breadcrumbs, toolbar, offline banner, the listing, then the bottom overlays. */
@Composable
internal fun FilesPane(
    state: FilesState,
    uploads: UploadsState,
    audio: AudioState,
    actions: FilesActions,
    snackbar: BentoSnackbarHostState,
    avatar: @Composable () -> Unit,
    gridColumnsMin: Int
) {
    val listState = rememberLazyListState()
    val gridState = rememberLazyGridState()
    // "Abrir ubicación" from Buscar: bring the selected item into view.
    LaunchedEffect(state.reveal) {
        val id = state.reveal ?: return@LaunchedEffect
        val index = state.items.indexOfFirst { it.id == id }
        if (index >= 0) {
            if (state.layout == FilesLayout.Grid) gridState.scrollToItem(index) else listState.scrollToItem(index)
        }
        actions.onRevealShown()
    }
    val fabExpanded by remember {
        derivedStateOf { isFabExpanded(listState.firstVisibleItemIndex, listState.firstVisibleItemScrollOffset) }
    }
    Column(Modifier.fillMaxSize()) {
        FilesTopBar(state.layout, actions, avatar)
        if (state.breadcrumbs.isNotEmpty()) Breadcrumbs(state.breadcrumbs, actions.onNavigate)
        FilesToolbar(state, actions)
        if (state.offline) {
            Callout(
                Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                tone = CalloutTone.Neutral,
                body = stringResource(StringsR.string.files_offline_banner),
                icon = BentoIcons.CloudOff
            )
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            FilesPaneBody(state, actions, listState, gridState, gridColumnsMin)
        }
    }
    FilesOverlays(state, uploads, audio, actions, snackbar, fabExpanded)
}

@Composable
private fun FilesTopBar(layout: FilesLayout, actions: FilesActions, avatar: @Composable () -> Unit) {
    BentoTopBar(
        searchLabel = stringResource(StringsR.string.common_action_search_bento),
        onSearchClick = actions.onSearch,
        windowInsets = WindowInsets(0),
        avatar = {
            BentoIconButton(layoutToggleIcon(layout), stringResource(layoutToggleLabel(layout)), actions.onToggleLayout)
            avatar()
        }
    )
}

/** Loading, failure, empty folder, or the items as a grid or a list. */
@Composable
private fun FilesPaneBody(
    state: FilesState,
    actions: FilesActions,
    listState: LazyListState,
    gridState: LazyGridState,
    gridColumnsMin: Int
) {
    when {
        state.loading -> LoadingState(Modifier.fillMaxSize())

        state.loadFailed -> ErrorState(
            stringResource(StringsR.string.files_load_failed),
            Modifier.padding(16.dp),
            onRetry = actions.onRetry
        )

        state.empty -> FilesEmpty(root = state.folderId == null, onNew = actions.onNew)

        state.layout == FilesLayout.Grid -> FilesGrid(state, actions, gridColumnsMin, gridState)

        else -> FilesList(state, actions, listState)
    }
}
