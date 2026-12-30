package dev.bento.feature.viewer

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.pager.PagerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.MediaActions
import kotlinx.coroutines.CoroutineScope

/** What the top and bottom bars show and do besides the screen state. */
internal class ViewerBars(
    val snackbar: BentoSnackbarHostState,
    val actions: MediaActions?,
    val busy: Boolean,
    val onBack: () -> Unit,
    /** The current page is a playable Motion Photo: the top bar offers the `Movimiento` toggle. */
    val hasMotion: Boolean,
    val onOffline: (AssetResponse, Boolean) -> Unit,
    val onRotate: (AssetResponse) -> Unit,
    /** Opens the photo editor (docs/design/photo-editor.md); null hides `Editar`. */
    val onEdit: ((AssetResponse) -> Unit)? = null,
    /** Likes and comments of the page on screen (shared spaces); null hides them. */
    val social: ViewerSocial? = null
)

/** The viewer's layout: backdrop, the gesture-driven pager, the wide-screen info pane and the fading bars. */
@Composable
internal fun ViewerFrame(
    state: ViewerScreenState,
    pager: PagerState,
    scope: CoroutineScope,
    pages: ViewerPages,
    info: ViewerInfo?,
    infoCallbacks: InfoCallbacks,
    bars: ViewerBars,
    modifier: Modifier = Modifier
) {
    val c = BentoTheme.colors
    val current = pages.assetAt(pager.currentPage)
    BoxWithConstraints(modifier.fillMaxSize().semantics { testTagsAsResourceId = true }) {
        val wide = maxWidth >= 600.dp
        val heightPx = constraints.maxHeight.toFloat().coerceAtLeast(1f)
        val dragY = remember { Animatable(0f) }
        val focus = remember { FocusRequester() }
        LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }

        Box(
            Modifier
                .fillMaxSize()
                .background(c.black.copy(alpha = backdropAlpha(state.chrome.dismissProgress)))
        )
        val reducedMotion = BentoTheme.motion.reduced
        val paneAsset = current?.takeIf { wide && state.viewerSheet == ViewerSheet.Info }
        Row(Modifier.fillMaxSize()) {
            Box(
                Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .focusRequester(focus)
                    .focusable()
                    .pagerKeys(pager, pages.count, reducedMotion, scope, bars.onBack)
                    .dismissSwipe(state, dragY, heightPx, scope)
                    .dismissShrink(dragY, heightPx)
            ) {
                ViewerPager(pager, pages, state)
            }
            if (paneAsset !=
                null
            ) {
                ViewerInfoPane(paneAsset, info, infoCallbacks, onClose = { state.viewerSheet = null })
            }
        }

        val showChrome = state.chrome.chromeVisible && state.chrome.dismissProgress == 0f
        // With the side pane open, the chrome stays over the photo column.
        val paneWidth = if (paneAsset != null) 360.dp else 0.dp
        ViewerTopBar(
            showChrome,
            current,
            onBack = bars.onBack,
            motion = if (bars.hasMotion) state.motionOn else null,
            onMotion = { state.motionOn = it },
            modifier = Modifier.align(Alignment.TopStart).padding(end = paneWidth)
        )
        ViewerBottomBar(
            showChrome,
            current,
            info,
            state,
            bars,
            Modifier.align(Alignment.BottomStart).padding(end = paneWidth)
        )
    }
}
