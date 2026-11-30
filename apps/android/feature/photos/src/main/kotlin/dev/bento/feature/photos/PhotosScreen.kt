package dev.bento.feature.photos

import androidx.activity.compose.BackHandler
import androidx.activity.compose.ReportDrawnWhen
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.paging.LoadState
import androidx.paging.compose.collectAsLazyPagingItems
import dev.bento.api.generated.PhotoMemoryResponse
import dev.bento.data.TimelineLayout
import dev.bento.designsystem.component.AttentionCard
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.BentoTopBar
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.FloatingActionBar
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.StatusAvatar
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.launch

/** Navigation out of Fotos (wired by the app's nav graph). */
class PhotosNavigation(
    /** Opens the viewer on the timeline at photo [position] (the shared element flies from the tile). */
    val openViewer: (assetId: String, position: Int) -> Unit,
    val openSearch: () -> Unit,
    val openAccount: () -> Unit,
    val openBackupSettings: () -> Unit,
    val openRecoveryKit: () -> Unit,
    val reconnect: () -> Unit
)

/** What the grid area shows (product/android.md §1.1: cached first, never a spinner when something is cached). */
enum class PhotosLoad { Live, Cached, FirstRun, Empty, Error }

// State wiring for the screen (cached vs live vs empty); the decisions are in PhotosContent and PhotosCards.
@Suppress("CyclomaticComplexMethod", "LongMethod")
@Composable
fun PhotosRoute(navigation: PhotosNavigation, animatedScope: AnimatedVisibilityScope? = null) {
    val vm: PhotosViewModel = hiltViewModel()
    val items = vm.cells.collectAsLazyPagingItems()
    val monthItems = vm.monthCells.collectAsLazyPagingItems()
    val yearItems = vm.yearCells.collectAsLazyPagingItems()
    val cached by vm.cached.collectAsStateWithLifecycle()
    val layout by vm.layout.collectAsStateWithLifecycle()
    val density by vm.density.collectAsStateWithLifecycle()
    val card by vm.card.collectAsStateWithLifecycle()
    val account by vm.account.collectAsStateWithLifecycle()
    val busy by vm.actions.busy.collectAsStateWithLifecycle()
    val message by vm.messages.collectAsStateWithLifecycle()
    val memory by vm.memory.collectAsStateWithLifecycle()
    val pendingPosition by vm.pendingPosition.collectAsStateWithLifecycle()

    val live = remember(items) { PagingMediaCells(items) }
    val liveMonth = remember(monthItems) { PagingMediaCells(monthItems) }
    val liveYear = remember(yearItems) { PagingMediaCells(yearItems) }
    val cachedCells = remember(cached) {
        cached?.let { assets -> HeaderLevel.entries.associateWith { ListMediaCells(cellsOf(assets, level = it)) } }
    }
    val refresh = items.loadState.refresh
    val load = when {
        items.itemCount > 0 -> PhotosLoad.Live
        cached == null -> PhotosLoad.FirstRun.takeIf { refresh is LoadState.Loading } ?: PhotosLoad.Cached
        cached!!.isNotEmpty() -> PhotosLoad.Cached
        refresh is LoadState.NotLoading -> PhotosLoad.Empty
        refresh is LoadState.Error -> PhotosLoad.Error
        else -> PhotosLoad.FirstRun
    }
    val gridState = remember { MediaGridState(density) }
    val hasTop = card != null || memory != null
    val cellsFor: (GridDensity) -> MediaCells = { d ->
        if (load == PhotosLoad.Live) {
            when (d.headers) {
                HeaderLevel.Day -> live
                HeaderLevel.Month -> liveMonth
                HeaderLevel.Year -> liveYear
            }
        } else {
            cachedCells?.get(d.headers) ?: ListMediaCells(emptyList())
        }
    }
    // Back from the viewer: make sure the tile of the last viewed photo is on screen before the shared element lands.
    val returned = remember { arrayOf(vm.sessions.consumeReturn()) }
    androidx.compose.runtime.SideEffect {
        val back = returned[0] ?: return@SideEffect
        if (load != PhotosLoad.Live) return@SideEffect
        returned[0] = null
        val grid = gridState.current
        val index = live.positions().indexOf(back.position)
        val visible = grid.layoutInfo.visibleItemsInfo.any { (it.key as? String) == "asset:${back.assetId}" }
        if (!visible && index >= 0) grid.requestScrollToItem(index + (if (hasTop) 1 else 0))
    }
    // Recuerdos tap: the timeline reloads exactly at the day's first photo; scroll there (and to its day header) once in.
    LaunchedEffect(pendingPosition, load == PhotosLoad.Live) {
        val position = pendingPosition ?: return@LaunchedEffect
        if (load != PhotosLoad.Live) return@LaunchedEffect
        repeat(DAY_SEARCH_TRIES) {
            val cells = cellsFor(gridState.density)
            if (cells.positions().isLoaded(position)) {
                gridState.current.scrollToItem(dayStartIndex(cells, position) + if (hasTop) 1 else 0)
                vm.positionShown()
                return@LaunchedEffect
            }
            kotlinx.coroutines.delay(DAY_SEARCH_STEP_MS)
        }
        vm.positionShown()
    }
    LaunchedEffect(density) { if (gridState.density != density) gridState.changeDensity(density, null) }
    LaunchedEffect(gridState.density) { vm.setDensity(gridState.density) }

    androidx.lifecycle.compose.LifecycleResumeEffect(vm) {
        vm.refreshStatus()
        onPauseOrDispose { }
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia()) { vm.upload(it) }
    val snackbar = remember { BentoSnackbarHostState() }
    val context = LocalContext.current
    LaunchedEffect(message) {
        message?.let {
            vm.messageShown()
            snackbar.show(it.resolve(context))
        }
    }

    CompositionLocalProvider(LocalBentoImageLoader provides vm.imageLoader) {
        PhotosContent(
            load = load,
            cellsFor = cellsFor,
            layout = layout.takeIf { load == PhotosLoad.Live && it.total > 0 },
            gridState = gridState,
            card = card,
            account = account,
            actions = vm.actions,
            snackbar = snackbar,
            busy = busy,
            navigation = PhotosNavigation(
                openViewer = { id, position ->
                    live.peekAsset(id)?.let(vm.sessions::open)
                    navigation.openViewer(id, position)
                },
                openSearch = navigation.openSearch,
                openAccount = navigation.openAccount,
                openBackupSettings = navigation.openBackupSettings,
                openRecoveryKit = navigation.openRecoveryKit,
                reconnect = navigation.reconnect
            ),
            onJump = vm::jumpTo,
            onRetry = { items.retry() },
            onUpload = { picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo)) },
            onDismissBackupCard = vm::dismissBackupCard,
            memory = memory,
            onOpenMemory = vm::openMemory,
            onDismissMemory = vm::dismissMemory,
            resolver = vm.resolver.takeIf { load == PhotosLoad.Live },
            animatedScope = animatedScope
        )
    }
}

@Suppress("LongMethod", "LongParameterList", "CyclomaticComplexMethod")
@Composable
fun PhotosContent(
    load: PhotosLoad,
    cellsFor: (GridDensity) -> MediaCells,
    layout: TimelineLayout?,
    gridState: MediaGridState,
    card: PhotosCard?,
    account: AccountSummary,
    actions: MediaActions?,
    snackbar: BentoSnackbarHostState,
    busy: Boolean,
    navigation: PhotosNavigation,
    onJump: (Int) -> Unit,
    onRetry: () -> Unit,
    onUpload: () -> Unit,
    onDismissBackupCard: () -> Unit,
    modifier: Modifier = Modifier,
    selection: SelectionState = remember { SelectionState() },
    memory: PhotoMemoryResponse? = null,
    onOpenMemory: (PhotoMemoryResponse) -> Unit = {},
    onDismissMemory: () -> Unit = {},
    /** Live Fotos: day / month / all selections over unloaded photos become server tokens. */
    resolver: SelectionResolver? = null,
    animatedScope: AnimatedVisibilityScope? = null
) {
    val c = BentoTheme.colors
    var sheet by rememberSheetState()
    val scope = rememberCoroutineScope()
    if (actions != null) {
        MediaEventsEffect(actions, snackbar, onSheet = { sheet = it }, onTrashed = { ids ->
            selection.set(
                selection.selected.values.filter {
                    it.id in
                        ids
                },
                false
            )
        })
    }
    BackHandler(enabled = selection.active) { selection.clear() }
    TrackJank("Fotos", gridState.current.isScrollInProgress)
    ReportDrawnWhen { load == PhotosLoad.Empty || load == PhotosLoad.Error || FirstThumbnail.shown.value }
    // A card that arrives while the grid sits at the top is inserted above the first visible item (lazy lists keep
    // the visible item in place), so it would never be seen: reveal it.
    val hasTop = card != null || memory != null
    LaunchedEffect(hasTop) {
        val grid = gridState.current
        if (hasTop && grid.firstVisibleItemIndex == 1 && grid.firstVisibleItemScrollOffset == 0) grid.scrollToItem(0)
    }
    val top: (@Composable () -> Unit)? = if (hasTop) {
        {
            Column(Modifier.fillMaxWidth()) {
                card?.let { PhotosCardView(it, navigation, onDismissBackupCard) }
                memory?.let { m -> MemoryCard(m, onOpen = { onOpenMemory(m) }, onDismiss = onDismissMemory) }
            }
        }
    } else {
        null
    }

    Box(modifier.fillMaxSize().background(c.surface).semantics { testTagsAsResourceId = true }) {
        Column(Modifier.fillMaxSize()) {
            if (selection.active) {
                SelectionTopBar(
                    count = selection.count,
                    onClose = selection::clear,
                    onSelectAll = { scope.launch { selection.selectAll(cellsFor(gridState.density), resolver) } }
                )
            } else {
                BentoTopBar(
                    searchLabel = stringResource(StringsR.string.common_action_search_bento),
                    onSearchClick = navigation.openSearch,
                    avatar = {
                        StatusAvatar(
                            name = account.name ?: stringResource(StringsR.string.photos_avatar_fallback),
                            status = account.status,
                            onClick = navigation.openAccount
                        )
                    }
                )
            }
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when (load) {
                    PhotosLoad.FirstRun -> LoadingState(Modifier.align(Alignment.Center))

                    PhotosLoad.Error -> ErrorState(
                        body = stringResource(StringsR.string.photos_error_load),
                        onRetry = onRetry,
                        modifier = Modifier.align(Alignment.Center).padding(24.dp)
                    )

                    PhotosLoad.Empty -> Column(Modifier.fillMaxSize()) {
                        card?.let { PhotosCardView(it, navigation, onDismissBackupCard) }
                        EmptyState(
                            title = stringResource(StringsR.string.photos_empty_title),
                            body = stringResource(StringsR.string.photos_empty_body),
                            icon = BentoIcons.Images,
                            modifier = Modifier.fillMaxWidth().weight(1f).padding(24.dp)
                        ) {
                            Column {
                                BentoButton(
                                    stringResource(StringsR.string.photos_empty_backup),
                                    navigation.openBackupSettings,
                                    variant = BentoButtonVariant.Primary,
                                    leadingIcon = BentoIcons.Smartphone,
                                    modifier = Modifier.fillMaxWidth()
                                )
                                BentoButton(
                                    stringResource(StringsR.string.photos_empty_upload),
                                    onUpload,
                                    variant = BentoButtonVariant.Secondary,
                                    leadingIcon = BentoIcons.Upload,
                                    modifier = Modifier.fillMaxWidth().padding(top = 8.dp)
                                )
                            }
                        }
                    }

                    PhotosLoad.Live, PhotosLoad.Cached -> MediaGrid(
                        cellsFor = cellsFor,
                        state = gridState,
                        selection = selection,
                        layout = layout,
                        animatedScope = animatedScope,
                        contentPadding = PaddingValues(bottom = if (selection.active) 96.dp else 16.dp),
                        resolver = resolver,
                        top = top,
                        callbacks = MediaGridCallbacks(
                            onOpen = { cell, position ->
                                ViewerOpenTrace.begin()
                                navigation.openViewer(cell.asset.id, position)
                            },
                            onFavorite = actions?.let { a -> { asset -> a.favorite(listOf(asset), !asset.favorite) } },
                            onShare = actions?.let { a -> { asset -> a.export(Disclosure.Share) { a.share(listOf(asset)) } } },
                            onDelete = actions?.let { a -> { asset -> a.trash(listOf(asset.id)) } },
                            onJump = onJump.takeIf { load == PhotosLoad.Live },
                            onDeleteSelection = actions?.let { a ->
                                {
                                    a.trash(selection.snapshot())
                                    selection.clear()
                                }
                            }
                        )
                    )
                }
            }
        }

        Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {
            BentoSnackbarHost(snackbar, Modifier.fillMaxWidth())
            if (busy) {
                dev.bento.designsystem.component.ProgressBar(
                    progress = null,
                    label = stringResource(StringsR.string.photos_preparing_copy),
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp)
                )
            }
            if (actions != null) {
                val snapshot = selection.snapshot()
                val selected = snapshot.explicit
                val (primary, overflow) = selectionActions(
                    selected,
                    SelectionHandlers(
                        share = { actions.export(Disclosure.Share) { actions.share(selected) } },
                        addToAlbum = {
                            sheet = if (snapshot.hasUnloaded) {
                                MediaSheet.AddSelectionToAlbum(snapshot)
                            } else {
                                MediaSheet.AddToAlbum(snapshot.explicitIds)
                            }
                        },
                        favorite = {
                            if (snapshot.hasUnloaded) {
                                actions.favorite(snapshot, true)
                            } else {
                                val all = selected.all { it.favorite }
                                actions.favorite(selected, !all)
                                selection.set(selected.map { it.copy(favorite = !all) }, true)
                            }
                        },
                        delete = {
                            actions.trash(snapshot)
                            selection.clear()
                        },
                        move = { sheet = if (snapshot.hasUnloaded) MediaSheet.MoveSelection(snapshot) else MediaSheet.Move(selected) },
                        saveToPhone = { actions.export(Disclosure.SaveToPhone) { actions.saveToPhone(selected) } },
                        sendTelegram = { sheet = MediaSheet.Telegram(selected) },
                        editDate = { sheet = MediaSheet.EditDates(snapshot) }
                    ),
                    hasUnloaded = snapshot.hasUnloaded
                )
                FloatingActionBar(
                    visible = selection.active,
                    actions = primary,
                    overflow = overflow,
                    onClose = selection::clear
                )
            }
        }
    }
    if (actions != null) {
        MediaSheetHost(sheet, actions, onClose = { sheet = null }, onDone = { scope.launch { selection.clear() } })
    }
}

private const val DAY_SEARCH_STEP_MS = 150L
private const val DAY_SEARCH_TRIES = 40

/** Grid index of photo [position], backed up over the header cells right above it (its day / month header). */
internal fun dayStartIndex(cells: MediaCells, position: Int): Int {
    var index = cells.positions().indexOf(position)
    while (index > 0 && cells.peek(index - 1).let { it != null && it !is GridCell.Media }) index--
    return index
}

/** Where a local day is in the loaded cells: found, still ahead of the loaded block, or nothing loaded yet. */
internal sealed interface DaySearch {
    data class Found(val index: Int) : DaySearch

    data class Further(val lastLoaded: Int) : DaySearch

    data object NotLoaded : DaySearch
}

/**
 * The first loaded cell of [day] or older (the timeline is newest first), backed up to the headers right above it;
 * [DaySearch.Further] when every loaded cell is newer (scrolling to the last one makes Paging load the next page).
 */
internal fun findDay(cells: MediaCells, day: String): DaySearch {
    var lastLoaded = -1
    for (i in 0 until cells.count) {
        val cell = cells.peek(i) ?: continue
        val date = when (cell) {
            is GridCell.Day -> cell.date
            is GridCell.Media -> cell.date
            else -> null
        }
        if (date != null && date.take(10) <= day) {
            var index = i
            while (index > 0 && cells.peek(index - 1).let { it != null && it !is GridCell.Media }) index--
            return DaySearch.Found(index)
        }
        lastLoaded = i
    }
    return if (lastLoaded >= 0) DaySearch.Further(lastLoaded) else DaySearch.NotLoaded
}

/** The one card at the top of the grid (product/android.md §4.3): one action and a dismiss where it can wait. */
@Composable
fun PhotosCardView(card: PhotosCard, navigation: PhotosNavigation, onDismissBackup: () -> Unit) {
    val modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)
    when (card) {
        PhotosCard.SignInNeeded -> AttentionCard(
            title = stringResource(StringsR.string.common_error_session_revoked),
            body = stringResource(StringsR.string.photos_card_signin_body),
            actionLabel = stringResource(StringsR.string.common_action_reconnect),
            onAction = navigation.reconnect,
            tone = CalloutTone.Warning,
            icon = BentoIcons.CloudOff,
            modifier = modifier
        )

        PhotosCard.KitPending -> AttentionCard(
            title = stringResource(StringsR.string.photos_card_kit_title),
            body = stringResource(StringsR.string.photos_card_kit_body),
            actionLabel = stringResource(StringsR.string.photos_card_kit_action),
            onAction = navigation.openRecoveryKit,
            tone = CalloutTone.Warning,
            icon = BentoIcons.Lock,
            modifier = modifier
        )

        is PhotosCard.PartialAccess -> AttentionCard(
            title = pluralCountResource(StringsR.plurals.photos_card_partial_title, card.visible),
            body = stringResource(StringsR.string.photos_card_partial_body),
            actionLabel = stringResource(StringsR.string.photos_card_partial_action),
            onAction = navigation.openBackupSettings,
            icon = BentoIcons.Images,
            modifier = modifier
        )

        PhotosCard.BackupOff -> AttentionCard(
            title = stringResource(StringsR.string.photos_card_backup_title),
            body = stringResource(StringsR.string.photos_card_backup_body),
            actionLabel = stringResource(StringsR.string.photos_card_backup_action),
            onAction = navigation.openBackupSettings,
            icon = BentoIcons.CloudUpload,
            onDismiss = onDismissBackup,
            modifier = modifier
        )
    }
}
