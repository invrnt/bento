package dev.bento.feature.files

import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.draganddrop.dragAndDropTarget
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draganddrop.mimeTypes
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import dev.bento.api.generated.DriveItemResponse
import dev.bento.data.upload.PickedContent
import dev.bento.data.upload.UploadsState
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.trace.InteractionTrace
import dev.bento.feature.files.di.FilesEntryPoint
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.delay

/** Everything Archivos can ask for; defaults make previews and tests terse. */
data class FilesActions(
    val onOpen: (DriveItemResponse) -> Unit = {},
    val onSelect: (DriveItemResponse) -> Unit = {},
    val onMenu: (DriveItemResponse) -> Unit = {},
    val onShare: (List<DriveItemResponse>) -> Unit = {},
    val onFavorite: (DriveItemResponse) -> Unit = {},
    val onTrash: (List<DriveItemResponse>) -> Unit = {},
    val onMove: (List<DriveItemResponse>) -> Unit = {},
    val onDownload: (List<DriveItemResponse>) -> Unit = {},
    val onPin: (List<DriveItemResponse>, Boolean) -> Unit = { _, _ -> },
    val onNavigate: (String?) -> Unit = {},
    val onRetry: () -> Unit = {},
    val onNew: () -> Unit = {},
    val onSort: () -> Unit = {},
    val onToggleLayout: () -> Unit = {},
    val onSearch: () -> Unit = {},
    val onSearchHere: () -> Unit = {},
    val onSelectAll: () -> Unit = {},
    val onClearSelection: () -> Unit = {},
    val onToggleTree: (String) -> Unit = {},
    val onDrop: (List<PickedContent>) -> Unit = {},
    val onPauseUploads: () -> Unit = {},
    val onResumeUploads: () -> Unit = {},
    val onDismissUploads: () -> Unit = {},
    val onToggleAudio: () -> Unit = {},
    val onCloseAudio: () -> Unit = {},
    val onCancelPreparing: () -> Unit = {},
    /** The list scrolled to the item "Abrir ubicación" selected. */
    val onRevealShown: () -> Unit = {}
)

/**
 * Archivos (product/android.md §4.5, §4.6): list by default (grid toggle), folders first, sort remembered per folder,
 * breadcrumbs, `+ Nuevo`, item menu, selection with a floating action bar, move sheet, offline pins, upload card,
 * list-detail (folder tree) at ≥ 840 dp, keyboard/mouse shortcuts and drag and drop in.
 */
@Composable
fun FilesScreen(
    folderId: String?,
    onOpenViewer: (String) -> Unit,
    onOpenDocument: (String) -> Unit,
    onSearch: (folderId: String?, folderName: String?) -> Unit,
    onAccount: () -> Unit,
    modifier: Modifier = Modifier,
    /** An item of [folderId] to select and scroll to ("Abrir ubicación" from Buscar). */
    revealId: String? = null,
    // The shell passes the status avatar (agent 41's `AccountAvatar`); the plain icon is only a fallback.
    avatar: (@Composable () -> Unit)? = null,
    viewModel: FilesViewModel = hiltViewModel()
) {
    val context = LocalContext.current
    val state by viewModel.state.collectAsStateWithLifecycle()
    if (!state.loading && state.items.isNotEmpty()) SideEffect { InteractionTrace.end(InteractionTrace.FILES_OPEN) }
    val uploads by viewModel.uploads.state.collectAsStateWithLifecycle()
    val audio by viewModel.audio.state.collectAsStateWithLifecycle()
    val snackbar = remember { BentoSnackbarHostState() }
    val entry = remember(context) { runCatching { FilesEntryPoint.get(context) }.getOrNull() }
    val launchers = rememberFilesLaunchers(viewModel, entry?.contentFiles())

    LaunchedEffect(folderId) { viewModel.start(folderId, revealId) }
    BackHandler(enabled = state.selecting || state.canGoUp) {
        if (state.selecting) viewModel.clearSelection() else viewModel.up()
    }
    FilesEffects(viewModel, snackbar, launchers, FilesNavigation(onOpenViewer, onOpenDocument, onSearch))
    LaunchedEffect(audio.playing) {
        while (audio.playing) {
            viewModel.audio.tick()
            delay(AUDIO_TICK_MS)
        }
    }
    val scanAvailable = remember(context) {
        GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS
    }
    CompositionLocalProvider(LocalBentoImageLoader provides entry?.imageLoader()) {
        FilesContent(
            state = state,
            uploads = uploads,
            audio = audio,
            actions = filesActions(viewModel) { onSearch(null, null) },
            snackbar = snackbar,
            modifier = modifier,
            onLoadTree = viewModel::loadTree,
            avatar =
                avatar ?: { BentoIconButton(BentoIcons.User, stringResource(StringsR.string.files_account), onAccount) }
        )
        FilesSheetHost(state, viewModel, scanAvailable, launchers)
    }
}

private const val AUDIO_TICK_MS = 500L

/** Stateless Archivos (previews, screenshots and Compose tests). */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun FilesContent(
    state: FilesState,
    uploads: UploadsState,
    audio: AudioState,
    actions: FilesActions,
    modifier: Modifier = Modifier,
    snackbar: BentoSnackbarHostState = remember { BentoSnackbarHostState() },
    onLoadTree: (String?) -> Unit = {},
    avatar: @Composable () -> Unit = {}
) {
    val activity = LocalActivity.current
    var dropping by remember { mutableStateOf(false) }
    val dropTarget = remember(actions, activity) { filesDropTarget(activity, actions.onDrop) { dropping = it } }
    // With a hardware keyboard (tablets, ChromeOS) the pane takes focus so shortcuts work before any row is focused.
    val keyboard = LocalConfiguration.current.keyboard != android.content.res.Configuration.KEYBOARD_NOKEYS
    val focus = remember { FocusRequester() }
    LaunchedEffect(keyboard) { if (keyboard) runCatching { focus.requestFocus() } }
    BoxWithConstraints(
        modifier
            .fillMaxSize()
            .background(BentoTheme.colors.tray)
            .testTag("files-root")
            .focusRequester(focus)
            .focusable()
            .onPreviewKeyEvent { event -> event.type == KeyEventType.KeyDown && handleKey(event, state, actions) }
            .dragAndDropTarget(shouldStartDragAndDrop = { it.mimeTypes().isNotEmpty() }, target = dropTarget)
    ) {
        val expanded = isExpandedWidth(maxWidth)
        Row(Modifier.fillMaxSize()) {
            if (expanded) {
                FolderTreePane(state, actions, onLoadTree, Modifier.width(280.dp).fillMaxHeight())
            }
            Box(Modifier.weight(1f).fillMaxHeight()) {
                FilesPane(state, uploads, audio, actions, snackbar, avatar, gridColumnsMin = gridColumnsMin(expanded))
            }
        }
        if (dropping) FilesDropOverlay()
    }
}
