package dev.bento.feature.viewer

import dev.bento.api.generated.AssetResponse
import dev.bento.feature.photos.MediaFormat
import kotlin.math.abs

/** Pages the pager offers: the loaded ones, the expected total, and at least the page being opened. */
internal fun viewerPageCount(loaded: Int, expected: Int, hasOpening: Boolean, initialPage: Int): Int =
    maxOf(loaded, expected, if (hasOpening) initialPage + 1 else 0)

/** The current page's Motion Photo, when it has a clip the viewer can play. */
internal fun motionAssetOf(current: AssetResponse?, hasMotionHooks: Boolean): AssetResponse? =
    current?.takeIf { it.motion && hasMotionHooks && !MediaFormat.isVideo(it) }

/** The clip plays (toggle or long-press) only at fit zoom, outside transitions and while not dismissing. */
internal fun motionShouldPlay(
    hasMotionAsset: Boolean,
    on: Boolean,
    held: Boolean,
    chrome: ViewerChrome,
    transitioning: Boolean
): Boolean = hasMotionAsset && (on || held) && !chrome.zoomed && !transitioning && chrome.dismissProgress == 0f

/** Keyboard paging: one page forward, never past the last one. */
internal fun nextPage(current: Int, count: Int): Int = (current + 1).coerceAtMost(count - 1)

/** Keyboard paging: one page back, never before the first one. */
internal fun previousPage(current: Int): Int = (current - 1).coerceAtLeast(0)

/** The black backdrop fades out faster than the photo shrinks while dismissing. */
internal fun backdropAlpha(dismissProgress: Float): Float = (1f - dismissProgress * 1.4f).coerceIn(0f, 1f)

/** The photo shrinks with the finger down to 70 % of the screen. */
internal fun dismissScale(dragY: Float, heightPx: Float): Float {
    val progress = (dragY / heightPx).coerceIn(0f, 1f)
    return 1f - 0.3f * progress
}

/** What a released vertical swipe does. */
internal enum class SwipeRelease { OpenInfo, CommitDismiss, Cancel }

/** Up past 8 % of the height (or flung up) opens the info; down past the dismiss threshold (or flung down) closes. */
internal fun swipeReleaseOf(dragY: Float, heightPx: Float, velocityY: Float): SwipeRelease = when {
    dragY < -heightPx * 0.08f || velocityY < -1_400f -> SwipeRelease.OpenInfo
    ViewerReducer.shouldCommitDismiss(dragY / heightPx, velocityY) && dragY > 0 -> SwipeRelease.CommitDismiss
    else -> SwipeRelease.Cancel
}

/** One pointer move of a single-finger vertical swipe. */
internal enum class SwipeStep {
    /** Not clearly vertical yet: keep watching without consuming. */
    Wait,

    /** Vertical (now or already): consume and drag. */
    Drag,

    /** Clearly horizontal: leave the gesture to the pager and Telephoto. */
    Abort,

    /** The finger lifted. */
    End
}

/** Claims the gesture only once it moved past the slop and is at least twice as vertical as horizontal. */
internal fun swipeStepOf(
    claimed: Boolean,
    pressed: Boolean,
    totalX: Float,
    totalY: Float,
    slop: Float
): SwipeStep = when {
    !pressed -> SwipeStep.End
    claimed -> SwipeStep.Drag
    abs(totalX) > slop -> SwipeStep.Abort
    abs(totalY) > slop && abs(totalY) > 2 * abs(totalX) -> SwipeStep.Drag
    else -> SwipeStep.Wait
}

/** The offline pin: the loaded info's state when it is this asset's, else the asset's own flag. */
internal fun offlinePinnedOf(info: ViewerInfo?, asset: AssetResponse): Boolean =
    info?.takeIf { it.assetId == asset.id }?.pinned ?: asset.offlinePinned

/** The date editor starts from the freshest copy: the loaded detail when it is newer than the page's asset. */
internal fun editDateSourceOf(info: ViewerInfo?, asset: AssetResponse): AssetResponse =
    info?.detail?.takeIf { it.id == asset.id && it.updatedAt > asset.updatedAt } ?: asset

/** The wall time the date editor opens at: the lived local time, else the first 19 chars of the UTC instant. */
internal fun editDateLocalOf(asset: AssetResponse): String =
    asset.takenLocal ?: (asset.takenAt ?: asset.createdAt).take(19)
