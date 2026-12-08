package dev.bento.feature.viewer

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.pager.PagerState
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** Arrow keys page (a slide, or a cut with reduced motion); Escape closes the viewer. */
internal fun Modifier.pagerKeys(
    pager: PagerState,
    count: Int,
    reducedMotion: Boolean,
    scope: CoroutineScope,
    onBack: () -> Unit
): Modifier = onKeyEvent { event ->
    if (event.type != KeyEventType.KeyDown) return@onKeyEvent false
    when (event.key) {
        Key.DirectionRight -> scope.launch {
            pager.goTo(nextPage(pager.currentPage, count), reducedMotion)
        }.let { true }

        Key.DirectionLeft -> scope.launch {
            pager.goTo(previousPage(pager.currentPage), reducedMotion)
        }.let { true }

        Key.Escape -> onBack().let { true }

        else -> false
    }
}

/** Swipe down drags the photo toward dismissal; swipe up opens the info. */
internal fun Modifier.dismissSwipe(
    state: ViewerScreenState,
    dragY: Animatable<Float, AnimationVector1D>,
    heightPx: Float,
    scope: CoroutineScope
): Modifier = verticalSwipe(
    enabled = state.chrome.verticalGesturesEnabled,
    onDrag = { delta ->
        scope.launch { dragY.snapTo(dragY.value + delta) }
        if (dragY.value + delta > 0) state.dispatch(ViewerIntent.DismissDrag((dragY.value + delta) / heightPx))
    },
    onEnd = { velocity ->
        when (swipeReleaseOf(dragY.value, heightPx, velocity)) {
            SwipeRelease.OpenInfo -> {
                state.openInfo()
                scope.launch { dragY.animateTo(0f) }
            }

            SwipeRelease.CommitDismiss -> state.dispatch(ViewerIntent.DismissRelease(commit = true))

            SwipeRelease.Cancel -> {
                state.dispatch(ViewerIntent.DismissRelease(commit = false))
                scope.launch { dragY.animateTo(0f) }
            }
        }
    }
)

/**
 * Shrink with the finger through layout (not a draw transform) so the shared element returns from exactly where the
 * photo is.
 */
internal fun Modifier.dismissShrink(dragY: Animatable<Float, AnimationVector1D>, heightPx: Float): Modifier =
    layout { measurable, constraints ->
        val scale = dismissScale(dragY.value, heightPx)
        val w = (constraints.maxWidth * scale).toInt().coerceAtLeast(1)
        val h = (constraints.maxHeight * scale).toInt().coerceAtLeast(1)
        val placeable = measurable.measure(Constraints.fixed(w, h))
        layout(constraints.maxWidth, constraints.maxHeight) {
            placeable.place(
                (constraints.maxWidth - w) / 2,
                (constraints.maxHeight - h) / 2 + dragY.value.toInt().coerceAtLeast(0)
            )
        }
    }

/**
 * Swipe down (dismiss) / up (info) at fit zoom. Runs in the Initial pass and claims the gesture only once it is clearly
 * vertical, so Telephoto (which handles pans in the Main pass) and the pager keep horizontal and zoomed gestures.
 */
private fun Modifier.verticalSwipe(
    enabled: Boolean,
    onDrag: (Float) -> Unit,
    onEnd: (velocityY: Float) -> Unit
): Modifier =
    if (!enabled) {
        this
    } else {
        pointerInput(Unit) {
            awaitEachGesture { trackVerticalSwipe(onDrag, onEnd) }
        }
    }

/** One gesture: a second finger, a horizontal move or the finger lifting ends it. */
private suspend fun AwaitPointerEventScope.trackVerticalSwipe(
    onDrag: (Float) -> Unit,
    onEnd: (velocityY: Float) -> Unit
) {
    val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
    val slop = viewConfiguration.touchSlop
    val tracker = VelocityTracker()
    tracker.addPosition(down.uptimeMillis, down.position)
    var claimed = false
    var done = false
    while (!done) {
        val event = awaitPointerEvent(PointerEventPass.Initial)
        // Single-finger only: a second pointer (or losing the first) leaves the gesture to pinch-zoom.
        val change = event.changes.singleOrNull()?.takeIf { it.id == down.id }
        if (change == null) {
            done = true
        } else {
            tracker.addPosition(change.uptimeMillis, change.position)
            val total = change.position - down.position
            when (swipeStepOf(claimed, change.pressed, total.x, total.y, slop)) {
                SwipeStep.End -> {
                    if (claimed) onEnd(tracker.calculateVelocity().y)
                    done = true
                }

                SwipeStep.Abort -> done = true

                SwipeStep.Wait -> Unit

                SwipeStep.Drag -> {
                    claimed = true
                    val delta = change.position.y - change.previousPosition.y
                    change.consume()
                    onDrag(delta)
                }
            }
        }
    }
}

/** Keyboard paging: a slide, or a cut with reduced motion. */
private suspend fun PagerState.goTo(page: Int, reducedMotion: Boolean) {
    if (reducedMotion) scrollToPage(page) else animateScrollToPage(page)
}
