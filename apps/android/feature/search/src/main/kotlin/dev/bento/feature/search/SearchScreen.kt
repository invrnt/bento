package dev.bento.feature.search

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.api.generated.SearchItemResponse
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.trace.InteractionTrace
import dev.bento.feature.files.Destination
import dev.bento.feature.files.FolderPickerBody
import dev.bento.feature.files.LocalBentoImageLoader
import dev.bento.feature.files.di.FilesEntryPoint
import dev.bento.strings.R as StringsR

data class SearchActions(
    val onBack: () -> Unit = {},
    val onQuery: (String) -> Unit = {},
    val onSubmit: () -> Unit = {},
    val onRecent: (String) -> Unit = {},
    val onRemoveRecent: (String) -> Unit = {},
    val onClearRecents: () -> Unit = {},
    val onKind: (SearchKind?) -> Unit = {},
    val onThisMonth: () -> Unit = {},
    val onLastYear: () -> Unit = {},
    val onYear: (Int) -> Unit = {},
    val onDate: (DateFilter?) -> Unit = {},
    val onFolder: (Destination?) -> Unit = {},
    val onOrigin: (OriginFilter?) -> Unit = {},
    val onDevice: (SearchDevice?) -> Unit = {},
    val onSheet: (FilterSheet?) -> Unit = {},
    val onOpen: (SearchItemResponse) -> Unit = {},
    val onOpenAlbum: (String) -> Unit = {},
    /** Long press on a result: "Abrir ubicación" opens its folder in Archivos with it selected. */
    val onOpenLocation: (FileLocation) -> Unit = {},
    val onClearFilters: () -> Unit = {},
    val onEverywhere: () -> Unit = {},
    val onRetry: () -> Unit = {},
    val onLoadMore: () -> Unit = {},
    val onAllSpaces: (Boolean) -> Unit = {}
)

/**
 * Buscar (product/android.md §4.7): full screen, field focused and keyboard open; recents and suggestions before
 * typing; grouped results with match reasons and highlights; filter chips with sheets (side pane at ≥ 840 dp);
 * scoped search and calm no-results states.
 */
@Composable
fun SearchScreen(
    query: String,
    scopeFolderId: String?,
    scopeFolderName: String?,
    onBack: () -> Unit,
    onOpenViewer: (String) -> Unit,
    onOpenDocument: (String) -> Unit,
    onOpenFolder: (String?) -> Unit,
    onOpenAlbum: (String) -> Unit,
    modifier: Modifier = Modifier,
    onOpenLocation: (FileLocation) -> Unit = {},
    /** Switches to a hit's space; false when it could not (it says so itself) and the hit stays closed. */
    onSwitchSpace: (String) -> Boolean = { true },
    viewModel: SearchViewModel = hiltViewModel()
) {
    val context = LocalContext.current
    val root = stringResource(StringsR.string.files_title)
    LaunchedEffect(Unit) {
        val scope = if (scopeFolderId != null) Destination(scopeFolderId, scopeFolderName ?: root) else null
        viewModel.start(query, scope)
    }
    LaunchedEffect(viewModel) {
        viewModel.effect.collect { effect ->
            if (!onSwitchSpace(effect.spaceId)) return@collect
            when (effect) {
                is SearchEffect.OpenViewer -> onOpenViewer(effect.assetId)
                is SearchEffect.OpenDocument -> onOpenDocument(effect.assetId)
                is SearchEffect.OpenFolder -> onOpenFolder(effect.folderId)
                is SearchEffect.OpenAlbum -> onOpenAlbum(effect.albumId)
            }
        }
    }
    val state by viewModel.state.collectAsStateWithLifecycle()
    if (state.results.isNotEmpty()) SideEffect { InteractionTrace.end(InteractionTrace.SEARCH_RESULTS) }
    val loader = remember(context) { runCatching { FilesEntryPoint.get(context).imageLoader() }.getOrNull() }
    val actions = SearchActions(
        onBack = onBack,
        onQuery = viewModel::setQuery,
        onSubmit = viewModel::submit,
        onRecent = viewModel::pickRecent,
        onRemoveRecent = viewModel::removeRecent,
        onClearRecents = viewModel::clearRecents,
        onKind = viewModel::setKind,
        onThisMonth = viewModel::thisMonth,
        onLastYear = viewModel::lastYear,
        onYear = viewModel::year,
        onDate = viewModel::setDate,
        onFolder = viewModel::setFolder,
        onOrigin = viewModel::setOrigin,
        onDevice = viewModel::setDevice,
        onSheet = viewModel::showSheet,
        onOpen = viewModel::open,
        onOpenAlbum = onOpenAlbum,
        onOpenLocation = onOpenLocation,
        onClearFilters = viewModel::clearFilters,
        onEverywhere = viewModel::searchEverywhere,
        onRetry = viewModel::retry,
        onLoadMore = viewModel::loadMore,
        onAllSpaces = viewModel::setAllSpaces
    )
    CompositionLocalProvider(LocalBentoImageLoader provides loader) {
        SearchContent(state, actions, modifier)
        state.sheet?.let { sheet -> SearchSheet(sheet, state, actions, viewModel) }
    }
}

@Composable
private fun SearchSheet(sheet: FilterSheet, state: SearchState, actions: SearchActions, viewModel: SearchViewModel) {
    BentoSheet(onDismissRequest = { viewModel.showSheet(null) }) {
        when (sheet) {
            FilterSheet.Kind -> KindSheetBody(state.filters.kind, viewModel::setKind)

            FilterSheet.Date -> DateSheetBody(state, actions)

            FilterSheet.Origin -> OriginSheetBody(state.filters.origin, viewModel::setOrigin)

            FilterSheet.Device -> DeviceSheetBody(state.devices, state.filters.device, viewModel::setDevice)

            FilterSheet.Folder -> {
                val browser by viewModel.folderBrowser.state.collectAsStateWithLifecycle()
                FolderPickerBody(
                    title = stringResource(StringsR.string.search_filter_folder),
                    confirmLabel = stringResource(StringsR.string.search_folder_pick),
                    state = browser,
                    onOpen = viewModel.folderBrowser::open,
                    onUp = viewModel.folderBrowser::up,
                    onSearch = viewModel.folderBrowser::search,
                    onCreate = viewModel.folderBrowser::create,
                    onConfirm = { viewModel.setFolder(it) }
                )
            }
        }
    }
}

@Composable
fun SearchContent(
    state: SearchState,
    actions: SearchActions,
    modifier: Modifier = Modifier,
    autoFocus: Boolean = true
) {
    BoxWithConstraints(modifier.fillMaxSize().background(BentoTheme.colors.tray)) {
        val expanded = maxWidth >= 840.dp
        Column(Modifier.fillMaxSize()) {
            SearchField(state, actions, autoFocus)
            if (!expanded) FilterRow(state, actions)
            Row(Modifier.fillMaxSize()) {
                if (expanded) FilterPane(state, actions, Modifier.width(300.dp).fillMaxHeight())
                Box(Modifier.weight(1f).fillMaxHeight()) { SearchBody(state, actions) }
            }
        }
    }
}

@Composable
private fun SearchBody(state: SearchState, actions: SearchActions) {
    when {
        state.idle -> IdleBody(state, actions)

        state.loading && state.results.isEmpty() -> LoadingState(
            Modifier.fillMaxSize(),
            label = stringResource(StringsR.string.search_searching)
        )

        state.failed -> ErrorState(
            stringResource(StringsR.string.search_failed),
            Modifier.padding(16.dp),
            onRetry = actions.onRetry
        )

        state.noResults -> NoResults(state, actions)

        else -> Results(state, actions)
    }
}
