package dev.bento.feature.viewer

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.Player
import androidx.paging.compose.LazyPagingItems
import androidx.paging.compose.collectAsLazyPagingItems
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.theme.BentoMediaTheme
import dev.bento.feature.photos.LocalBentoImageLoader
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.MediaEventsEffect
import dev.bento.feature.photos.MediaFormat
import dev.bento.feature.photos.MediaSheetHost
import dev.bento.feature.photos.TrackJank
import dev.bento.feature.photos.date.EditDateResult
import dev.bento.feature.viewer.editor.PhotoEditorHooks
import dev.bento.feature.viewer.editor.PhotoEditorScreen
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.launch

class ViewerNavigation(
    val back: () -> Unit,
    val openFolder: (String) -> Unit,
    val openActivity: () -> Unit,
    val openPerson: (String) -> Unit = {}
)

@Composable
fun ViewerRoute(args: ViewerArgs, navigation: ViewerNavigation, animatedScope: AnimatedVisibilityScope? = null) {
    val vm =
        hiltViewModel<ViewerViewModel, ViewerViewModel.Factory>(key = "viewer:${args.assetId}:${args.session}") {
            it.create(args)
        }
    val items = vm.pages.collectAsLazyPagingItems()
    val info by vm.info.collectAsStateWithLifecycle()
    val busy by vm.actions.busy.collectAsStateWithLifecycle()
    val message by vm.message.collectAsStateWithLifecycle()
    val undo by vm.undo.collectAsStateWithLifecycle()
    val rotations by vm.rotations.collectAsStateWithLifecycle()
    val social by vm.social.collectAsStateWithLifecycle()
    val locale = LocalConfiguration.current.locales[0]
    val snackbar = remember { BentoSnackbarHostState() }
    val context = LocalContext.current
    // Shown from a scope that outlives the effect: clearing the message restarts it and would cancel the snackbar.
    val messageScope = rememberCoroutineScope()
    LaunchedEffect(message) {
        message?.let {
            vm.messageShown()
            messageScope.launch { snackbar.show(it.resolve(context)) }
        }
    }
    val undoLabel = stringResource(StringsR.string.common_action_undo)
    val undoScope = rememberCoroutineScope()
    LaunchedEffect(undo) {
        undo?.let { pending ->
            vm.undoShown()
            // Its own scope: a newer snackbar must not cancel this one's undo.
            undoScope.launch { if (snackbar.showUndo(pending.message.resolve(context), undoLabel)) pending.undo.undo() }
        }
    }
    BentoMediaTheme {
        CompositionLocalProvider(LocalBentoImageLoader provides vm.imageLoader) {
            ViewerContent(
                items = ViewerItems.Paging(items),
                opening = vm.opening,
                initialPage = vm.initialPage,
                expectedCount = vm.expectedCount,
                info = info,
                actions = vm.actions,
                busy = busy,
                snackbar = snackbar,
                navigation = navigation,
                animatedScope = animatedScope,
                player = { vm.player },
                video = VideoHooks(
                    prepare = { asset -> vm.prepareVideo(asset, autoplay = true) },
                    stop = vm::stopVideo
                ),
                onCurrent = vm::onCurrent,
                onLoadInfo = { vm.loadInfo(it, locale) },
                onOffline = vm::setOffline,
                edits = ViewerEdits(
                    rotations = rotations,
                    onEditDate = { asset, result -> vm.editDate(asset, result, locale) },
                    onRotate = vm::rotate,
                    editor = PhotoEditorHooks(load = vm::loadForEditing, save = vm::saveEditedCopy)
                ),
                motion = MotionHooks(player = { vm.motionPlayer }, play = vm::playMotion, stop = vm::stopMotion),
                social = ViewerSocial(
                    ui = social,
                    onLike = vm::toggleLike,
                    onAdd = vm::addComment,
                    onEdit = vm::editComment,
                    onDelete = vm::deleteComment
                )
            )
        }
    }
}

/** What the pager shows: live paging, or a fixed list (previews/tests). */
sealed interface ViewerItems {
    val count: Int

    fun get(index: Int): AssetResponse?

    class Paging(val items: LazyPagingItems<AssetResponse>) : ViewerItems {
        override val count: Int get() = items.itemCount

        override fun get(index: Int): AssetResponse? = if (index in 0 until items.itemCount) items[index] else null
    }

    class Fixed(val items: List<AssetResponse>) : ViewerItems {
        override val count: Int get() = items.size

        override fun get(index: Int): AssetResponse? = items.getOrNull(index)
    }
}

class VideoHooks(val prepare: (AssetResponse) -> Unit, val stop: () -> Unit)

/** Motion Photo playback: one silent looped player for the current page's clip. */
class MotionHooks(val player: () -> Player?, val play: (AssetResponse) -> Unit, val stop: () -> Unit)

/** Viewer-only edits: `Editar fecha y hora` and `Girar` (overrides shown at once, by asset id). */
class ViewerEdits(
    val rotations: Map<String, Int> = emptyMap(),
    val onEditDate: (AssetResponse, EditDateResult) -> Unit = { _, _ -> },
    val onRotate: (AssetResponse) -> Unit = {},
    /** The photo editor's load and save; null hides `Editar`. */
    val editor: PhotoEditorHooks? = null
) {
    fun rotationOf(asset: AssetResponse): Int = if (MediaFormat.isVideo(asset)) {
        0
    } else {
        rotations[asset.id]
            ?: Rotation.normalize(asset.rotation)
    }
}

// Public entry point with named arguments: the nav graph route, the JVM UI tests and the screenshot tests call it.
@Suppress("LongParameterList")
@Composable
fun ViewerContent(
    items: ViewerItems,
    opening: AssetResponse?,
    initialPage: Int,
    expectedCount: Int,
    info: ViewerInfo?,
    actions: MediaActions?,
    busy: Boolean,
    snackbar: BentoSnackbarHostState,
    navigation: ViewerNavigation,
    animatedScope: AnimatedVisibilityScope?,
    player: () -> Player?,
    video: VideoHooks,
    onCurrent: (AssetResponse, Int) -> Unit,
    onLoadInfo: (AssetResponse) -> Unit,
    onOffline: (AssetResponse, Boolean) -> Unit,
    modifier: Modifier = Modifier,
    initialChrome: ViewerChrome = ViewerChrome(),
    edits: ViewerEdits = ViewerEdits(),
    motion: MotionHooks? = null,
    social: ViewerSocial? = null
) {
    val state = remember { ViewerScreenState(initialChrome) }
    val scope = rememberCoroutineScope()
    val count = viewerPageCount(items.count, expectedCount, hasOpening = opening != null, initialPage = initialPage)
    val pager = rememberPagerState(initialPage = initialPage.coerceAtLeast(0)) { count }
    fun assetAt(page: Int): AssetResponse? = items.get(page) ?: opening?.takeIf { page == initialPage }
    val current = assetAt(pager.currentPage)
    val motionAsset = motionAssetOf(current, hasMotionHooks = motion != null)
    val motionPlaying =
        motionShouldPlay(
            motionAsset != null,
            state.motionOn,
            state.motionHeld,
            state.chrome,
            animatedScope.isTransitioning()
        )
    LaunchedEffect(motionAsset?.id, motionPlaying) {
        if (motionPlaying && motionAsset != null) motion?.play(motionAsset) else motion?.stop()
    }

    if (actions != null) {
        MediaEventsEffect(actions, snackbar, onSheet = { state.mediaSheet = it }, onTrashed = {
            if (items.count <=
                1
            ) {
                navigation.back()
            }
        })
    }
    LaunchedEffect(pager) {
        snapshotFlow { pager.settledPage }.collect { page ->
            state.onPageSettled()
            assetAt(page)?.let { asset ->
                onCurrent(asset, page)
                video.follow(asset)
            }
        }
    }
    LaunchedEffect(state.chrome.dismissed) { if (state.chrome.dismissed) navigation.back() }
    LaunchedEffect(state.viewerSheet, current?.id) {
        if (state.viewerSheet == ViewerSheet.Info &&
            current != null
        ) {
            onLoadInfo(current)
        }
    }
    SystemBarsForViewer(visible = state.chrome.chromeVisible)
    TrackJank("Visor", pager.isScrollInProgress)

    val callbacks = infoCallbacks(navigation, { state.viewerSheet = ViewerSheet.Rename }, {
        state.viewerSheet =
            ViewerSheet.EditDate
    })
    Box(modifier.fillMaxSize()) {
        ViewerFrame(
            state = state,
            pager = pager,
            scope = scope,
            pages = ViewerPages(
                count = count,
                assetAt = { assetAt(it) },
                player = player,
                animatedScope = animatedScope,
                edits = edits,
                motion = motion,
                playingMotionId = motionAsset?.id?.takeIf { motionPlaying }
            ),
            info = info,
            infoCallbacks = callbacks,
            bars = ViewerBars(
                snackbar,
                actions,
                busy,
                navigation.back,
                motionAsset != null,
                onOffline,
                edits.onRotate,
                onEdit = edits.editor?.let { { asset: AssetResponse -> state.editing = asset } },
                social = social
            )
        )
        EditorOverlay(state, edits.editor)
    }

    BackHandler(enabled = state.viewerSheet != null) { state.viewerSheet = null }
    ViewerSheetHost(state, current, info, actions, callbacks, player, edits.onEditDate)
    if (actions != null) MediaSheetHost(state.mediaSheet, actions, onClose = { state.mediaSheet = null })
}

/** The photo editor over the viewer while a photo is being edited. */
@Composable
private fun EditorOverlay(state: ViewerScreenState, editor: PhotoEditorHooks?) {
    val editing = state.editing ?: return
    if (editor == null) return
    PhotoEditorScreen(
        asset = editing,
        hooks = editor,
        onClose = { state.editing = null },
        onSaved = { state.editing = null }
    )
}

/** The shared-element transition into or out of the viewer is still running. */
private fun AnimatedVisibilityScope?.isTransitioning(): Boolean =
    this?.transition?.let { it.isRunning || it.currentState != it.targetState } ?: false

/** Videos prepare their player when their page settles; any other page stops it. */
private fun VideoHooks.follow(asset: AssetResponse) {
    if (MediaFormat.isVideo(asset)) prepare(asset) else stop()
}
