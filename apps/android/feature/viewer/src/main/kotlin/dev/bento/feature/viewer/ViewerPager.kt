package dev.bento.feature.viewer

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.media3.common.Player
import dev.bento.api.generated.AssetResponse
import dev.bento.feature.photos.MediaFormat
import dev.bento.feature.photos.tileDescription

/** What the pager's pages draw: the assets by page, and the players, shared-element scope and edits they use. */
internal class ViewerPages(
    val count: Int,
    val assetAt: (Int) -> AssetResponse?,
    val player: () -> Player?,
    val animatedScope: AnimatedVisibilityScope?,
    val edits: ViewerEdits,
    val motion: MotionHooks?,
    /** The Motion Photo whose clip is playing now, if any. */
    val playingMotionId: String?
)

@Composable
internal fun ViewerPager(pager: PagerState, pages: ViewerPages, state: ViewerScreenState) {
    HorizontalPager(
        state = pager,
        key = { page -> pages.assetAt(page)?.id ?: "placeholder:$page" },
        beyondViewportPageCount = 1,
        pageSpacing = 16.dp,
        userScrollEnabled = state.chrome.pagingEnabled,
        modifier = Modifier.fillMaxSize().testTag(ViewerTestTags.Pager)
    ) { page ->
        val asset = pages.assetAt(page)
        when {
            asset == null -> Box(Modifier.fillMaxSize())

            MediaFormat.isVideo(asset) -> VideoPage(
                player = pages.player(),
                active = page == pager.settledPage,
                aspect = aspectOf(asset),
                controlsVisible = state.chrome.chromeVisible,
                contentDescription = tileDescription(asset, MediaFormat.dayOf(asset), selected = false),
                onTap = { state.dispatch(ViewerIntent.Tap) },
                poster = { SharedPoster(asset, pages.animatedScope, shared = page == pager.currentPage) },
                modifier = Modifier.testTag(ViewerTestTags.page(asset.id))
            )

            else -> ViewerPhotoPage(page, asset, pager, pages, state)
        }
    }
}

@Composable
private fun ViewerPhotoPage(
    page: Int,
    asset: AssetResponse,
    pager: PagerState,
    pages: ViewerPages,
    state: ViewerScreenState
) {
    val motion = pages.motion
    PhotoPage(
        asset = asset,
        rotation = pages.edits.rotationOf(asset),
        motion = if (asset.motion && motion != null) {
            PhotoMotion(
                player = if (asset.id == pages.playingMotionId) motion.player() else null,
                playing = asset.id == pages.playingMotionId,
                onHold = { held -> if (page == pager.currentPage) state.motionHeld = held }
            )
        } else {
            null
        },
        animatedScope = pages.animatedScope,
        sharedActive = page == pager.currentPage,
        contentDescription = tileDescription(asset, MediaFormat.dayOf(asset), selected = false),
        controlsVisible = state.chrome.chromeVisible,
        onTap = { state.dispatch(ViewerIntent.Tap) },
        onZoomChanged = { zoomed -> if (page == pager.currentPage) state.dispatch(ViewerIntent.Zoom(zoomed)) },
        onSignals = { signals -> if (page == pager.settledPage) state.offlineNotice = signals.offline }
    )
}
