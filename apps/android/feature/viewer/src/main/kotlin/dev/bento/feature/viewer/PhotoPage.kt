package dev.bento.feature.viewer

import androidx.annotation.OptIn
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import androidx.media3.ui.compose.state.rememberPresentationState
import coil3.ImageLoader
import coil3.compose.AsyncImagePainter
import coil3.compose.rememberAsyncImagePainter
import coil3.network.HttpException
import coil3.request.ImageRequest
import coil3.request.crossfade
import dev.bento.api.BentoImage
import dev.bento.api.ThumbnailSize
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.bentoMediaKey
import dev.bento.designsystem.component.bentoSharedMedia
import dev.bento.feature.photos.LocalBentoImageLoader
import java.io.IOException
import me.saket.telephoto.zoomable.ZoomSpec
import me.saket.telephoto.zoomable.coil3.ZoomableAsyncImage
import me.saket.telephoto.zoomable.rememberZoomableImageState
import me.saket.telephoto.zoomable.rememberZoomableState

/** Fitted aspect ratio of an asset (square until the backend knows its size). */
fun aspectOf(asset: AssetResponse): Float {
    val w = asset.width ?: return 1f
    val h = asset.height ?: return 1f
    return if (w > 0 && h > 0) w.toFloat() / h else 1f
}

/** The tile's thumbnail at the grid's bucket (memory hit → the viewer's first frame is instant). */
@Composable
fun rememberPosterPainter(asset: AssetResponse): androidx.compose.ui.graphics.painter.Painter? {
    val loader = LocalBentoImageLoader.current ?: return null
    val context = LocalContext.current
    val request = remember(asset.id, asset.thumbnailEtag) {
        ImageRequest.Builder(
            context
        ).data(BentoImage.thumbnail(asset.id, asset.thumbnailEtag)).size(ThumbnailSize.MEDIUM.px).build()
    }
    val painter = rememberAsyncImagePainter(request, loader)
    val state by painter.state.collectAsState()
    return painter.takeIf { state is AsyncImagePainter.State.Success }
}

/**
 * Draws the content turned by [degrees] (90° steps): for a quarter turn it is measured with the axes swapped and then
 * rotated about its centre, so it exactly fills the incoming bounds. A draw transform: no pixels are re-encoded.
 */
fun Modifier.rotated(degrees: Int): Modifier {
    val turn = Rotation.normalize(degrees.toLong())
    if (turn == 0) return this
    val swap = Rotation.swapsAxes(turn)
    return layout { measurable, constraints ->
        val inner = if (swap && constraints.hasBoundedWidth && constraints.hasBoundedHeight) {
            Constraints(constraints.minHeight, constraints.maxHeight, constraints.minWidth, constraints.maxWidth)
        } else {
            constraints
        }
        val placeable = measurable.measure(inner)
        val w = if (swap) placeable.height else placeable.width
        val h = if (swap) placeable.width else placeable.height
        val width = w.coerceIn(constraints.minWidth, constraints.maxWidth)
        val height = h.coerceIn(constraints.minHeight, constraints.maxHeight)
        layout(width, height) { placeable.place((width - placeable.width) / 2, (height - placeable.height) / 2) }
    }.graphicsLayer { rotationZ = turn.toFloat() }
}

/**
 * The shared element: a box with the photo's displayed aspect ratio (after [rotation]), cropped like the tile, so the
 * transform from the square tile "uncrops" into the full photo and shrinks back into the same tile on dismiss.
 */
@Composable
fun SharedPoster(
    asset: AssetResponse,
    animatedScope: AnimatedVisibilityScope?,
    shared: Boolean,
    modifier: Modifier = Modifier,
    rotation: Int = 0
) {
    val poster = rememberPosterPainter(asset)
    if (poster != null && shared) androidx.compose.runtime.SideEffect { dev.bento.feature.photos.ViewerOpenTrace.end() }
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Box(
            Modifier
                .aspectRatio(displayAspect(asset, rotation))
                .bentoSharedMedia(bentoMediaKey(asset.id), animatedScope, visible = shared)
        ) {
            if (poster != null) {
                Image(
                    poster,
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.rotated(rotation).fillMaxSize()
                )
            }
        }
    }
}

/**
 * Motion Photo state of a page: [player] streams the embedded MP4 (muted, looped) while [playing]; [onHold] reports a
 * long-press (true) and the finger lifting (false).
 */
class PhotoMotion(val player: Player?, val playing: Boolean, val onHold: (Boolean) -> Unit)

/** Per-page load signals for [ProgressiveQuality] and the offline notice. */
class PhotoLoadSignals(val stage: ImageStage, val offline: Boolean)

/**
 * A photo page: shared poster (thumbnail) → preview → original (≤ 40 MP, subsampled by Telephoto), crossfaded without
 * flicker. Telephoto handles pinch, double-tap and one-finger (double-tap-and-drag) zoom; it is hidden while the
 * shared transform runs so only one image is ever visible.
 */
// Three stacked layers with their load flags; splitting them would scatter the progressive-quality state.
@Suppress("LongParameterList", "CyclomaticComplexMethod")
@Composable
fun PhotoPage(
    asset: AssetResponse,
    animatedScope: AnimatedVisibilityScope?,
    sharedActive: Boolean,
    contentDescription: String,
    controlsVisible: Boolean,
    onTap: () -> Unit,
    onZoomChanged: (Boolean) -> Unit,
    onSignals: (PhotoLoadSignals) -> Unit,
    modifier: Modifier = Modifier,
    rotation: Int = 0,
    motion: PhotoMotion? = null
) {
    val loader = LocalBentoImageLoader.current
    val context = LocalContext.current
    val transitioning = animatedScope?.transition?.let { it.isRunning || it.currentState != it.targetState } ?: false
    val wantsOriginal = ProgressiveQuality.wantsOriginal(asset.width, asset.height, asset.mimeType)
    var previewLoaded by remember(asset.id) { mutableStateOf(false) }
    var originalLoaded by remember(asset.id) { mutableStateOf(false) }
    var originalFailed by remember(asset.id) { mutableStateOf(false) }
    var networkError by remember(asset.id) { mutableStateOf(false) }
    val signals by rememberUpdatedState(onSignals)
    val tap by rememberUpdatedState(onTap)
    val toggleLabel = controlsToggleLabel(controlsVisible)
    val hold by rememberUpdatedState(motion?.onHold)

    Box(
        modifier
            .fillMaxSize()
            .testTag(ViewerTestTags.page(asset.id))
            .then(if (motion == null) Modifier else Modifier.onHoldReleased(asset.id) { hold?.invoke(false) })
    ) {
        SharedPoster(asset, animatedScope, sharedActive, rotation = rotation)

        if (loader != null) {
            PreviewLayer(
                asset,
                loader,
                shown = previewLoaded && !originalLoaded,
                transitioning = transitioning,
                rotation = rotation,
                onLoaded = { previewLoaded = true }
            )

            // Zoomable top layer: the original (or the preview for > 40 MP / formats the decoder cannot tile).
            val zoomable = rememberZoomableImageState(rememberZoomableState(zoomSpec = ZoomSpec(maxZoomFactor = 8f)))
            LaunchedEffect(zoomable) {
                snapshotFlow { (zoomable.zoomableState.zoomFraction ?: 0f) > 0.01f }.collect { onZoomChanged(it) }
            }
            val request = remember(asset.id, wantsOriginal) {
                ImageRequest.Builder(context)
                    .data(
                        if (wantsOriginal) {
                            BentoImage.original(
                                asset.id,
                                asset.thumbnailEtag
                            )
                        } else {
                            BentoImage.preview(asset.id)
                        }
                    )
                    .crossfade(180)
                    .listener(
                        onSuccess = { _, _ -> originalLoaded = true },
                        onError = { _, result ->
                            originalFailed = true
                            val error = result.throwable
                            networkError =
                                error is IOException || (error is HttpException && error.response.code in 500..504)
                        }
                    )
                    .build()
            }
            ZoomableAsyncImage(
                model = request,
                contentDescription = contentDescription,
                imageLoader = loader,
                state = zoomable,
                contentScale = ContentScale.Fit,
                onClick = { tap() },
                onLongClick = if (motion != null) { _: Offset -> motion.onHold(true) } else null,
                modifier = Modifier
                    .graphicsLayer { alpha = if (transitioning) 0f else 1f }
                    .rotated(rotation)
                    .fillMaxSize()
                    .semantics {
                        customActions = listOf(
                            CustomAccessibilityAction(toggleLabel) {
                                tap()
                                true
                            }
                        )
                    }
            )
        }

        val motionPlayer = motion?.player?.takeIf { motion.playing }
        if (motionPlayer != null && !transitioning) MotionLayer(motionPlayer, aspectOf(asset), rotation)
    }
    val stage = ProgressiveQuality.stage(previewLoaded, originalLoaded)
    LaunchedEffect(stage, originalFailed, networkError) {
        signals(PhotoLoadSignals(stage, ProgressiveQuality.offline(originalFailed, networkError, stage)))
    }
}

/** Observes (never consumes) the finger lifting after a long-press: the motion plays only while held. */
private fun Modifier.onHoldReleased(key: Any, onRelease: () -> Unit): Modifier = pointerInput(key) {
    awaitEachGesture {
        awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
        do {
            val event = awaitPointerEvent(PointerEventPass.Initial)
        } while (event.changes.any { it.pressed })
        onRelease()
    }
}

/** Preview layer (the step between the thumbnail and the original), faded while [shown]. */
@Composable
private fun PreviewLayer(
    asset: AssetResponse,
    loader: ImageLoader,
    shown: Boolean,
    transitioning: Boolean,
    rotation: Int,
    onLoaded: () -> Unit
) {
    val context = LocalContext.current
    val loaded by rememberUpdatedState(onLoaded)
    val previewRequest = remember(asset.id) { ImageRequest.Builder(context).data(BentoImage.preview(asset.id)).build() }
    val preview = rememberAsyncImagePainter(previewRequest, loader)
    val previewState by preview.state.collectAsState()
    LaunchedEffect(previewState) { if (previewState is AsyncImagePainter.State.Success) loaded() }
    val previewAlpha by animateFloatAsState(if (shown) 1f else 0f, label = "preview")
    if (!transitioning && shown) {
        Box(
            Modifier.graphicsLayer { alpha = previewAlpha }.rotated(rotation).fillMaxSize(),
            contentAlignment = Alignment.Center
        ) {
            Image(
                preview,
                contentDescription = null,
                contentScale = ContentScale.Fit,
                modifier = Modifier.aspectRatio(aspectOf(asset))
            )
        }
    }
}

/**
 * The Motion Photo's clip over the still, at the still's fitted bounds. A TextureView so the rotation override applies
 * (a SurfaceView ignores draw transforms); invisible until the first frame so the still never flashes black.
 */
@OptIn(UnstableApi::class)
@Composable
private fun MotionLayer(player: Player, aspect: Float, rotation: Int) {
    val presentation = rememberPresentationState(player)
    Box(
        Modifier.rotated(rotation).fillMaxSize().testTag(ViewerTestTags.Motion),
        contentAlignment = Alignment.Center
    ) {
        Box(
            Modifier.aspectRatio(aspect.coerceAtLeast(0.1f)).graphicsLayer {
                alpha =
                    if (presentation.coverSurface) 0f else 1f
            }
        ) {
            PlayerSurface(player, Modifier.fillMaxSize(), SURFACE_TYPE_TEXTURE_VIEW)
        }
    }
}
