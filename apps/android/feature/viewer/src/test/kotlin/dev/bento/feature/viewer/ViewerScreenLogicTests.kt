package dev.bento.feature.viewer

import dev.bento.feature.photos.MediaSamples
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class ViewerScreenLogicTest {
    private val photo = MediaSamples.asset("p1", "2024-03-12")
    private val motionPhoto = photo.copy(motion = true)
    private val video = MediaSamples.asset("v1", "2024-03-12", kind = "video")

    @Test
    fun `the pager offers the loaded, the expected and at least the opening page`() {
        assertEquals(10, viewerPageCount(loaded = 10, expected = 3, hasOpening = false, initialPage = 0))
        assertEquals(40, viewerPageCount(loaded = 10, expected = 40, hasOpening = true, initialPage = 5))
        assertEquals(8, viewerPageCount(loaded = 0, expected = 0, hasOpening = true, initialPage = 7))
        assertEquals(0, viewerPageCount(loaded = 0, expected = 0, hasOpening = false, initialPage = 7))
    }

    @Test
    fun `only a still Motion Photo with playback hooks has a clip to play`() {
        assertSame(motionPhoto, motionAssetOf(motionPhoto, hasMotionHooks = true))
        assertNull(motionAssetOf(motionPhoto, hasMotionHooks = false))
        assertNull(motionAssetOf(photo, hasMotionHooks = true))
        assertNull(motionAssetOf(video.copy(motion = true), hasMotionHooks = true))
        assertNull(motionAssetOf(null, hasMotionHooks = true))
    }

    @Test
    fun `the clip plays when toggled or held, at fit zoom, outside transitions and while not dismissing`() {
        val fit = ViewerChrome()
        assertTrue(motionShouldPlay(true, on = true, held = false, chrome = fit, transitioning = false))
        assertTrue(motionShouldPlay(true, on = false, held = true, chrome = fit, transitioning = false))
        assertFalse(motionShouldPlay(true, on = false, held = false, chrome = fit, transitioning = false))
        assertFalse(motionShouldPlay(false, on = true, held = true, chrome = fit, transitioning = false))
        assertFalse(
            motionShouldPlay(true, on = true, held = false, chrome = fit.copy(zoomed = true), transitioning = false)
        )
        assertFalse(motionShouldPlay(true, on = true, held = false, chrome = fit, transitioning = true))
        assertFalse(
            motionShouldPlay(
                true,
                on = true,
                held = false,
                chrome = fit.copy(dismissProgress = 0.1f),
                transitioning = false
            )
        )
    }

    @Test
    fun `keyboard paging stops at both ends`() {
        assertEquals(4, nextPage(3, count = 10))
        assertEquals(9, nextPage(9, count = 10))
        assertEquals(2, previousPage(3))
        assertEquals(0, previousPage(0))
    }

    @Test
    fun `the backdrop fades faster than the photo shrinks`() {
        assertEquals(1f, backdropAlpha(0f), 0.0001f)
        assertEquals(0.3f, backdropAlpha(0.5f), 0.0001f)
        assertEquals(0f, backdropAlpha(1f), 0.0001f)
        assertEquals(1f, dismissScale(dragY = -200f, heightPx = 1000f), 0.0001f)
        assertEquals(0.85f, dismissScale(dragY = 500f, heightPx = 1000f), 0.0001f)
        assertEquals(0.7f, dismissScale(dragY = 2000f, heightPx = 1000f), 0.0001f)
    }

    @Test
    fun `a released swipe opens the info upward, dismisses downward past the threshold, else springs back`() {
        assertEquals(SwipeRelease.OpenInfo, swipeReleaseOf(dragY = -100f, heightPx = 1000f, velocityY = 0f))
        assertEquals(SwipeRelease.OpenInfo, swipeReleaseOf(dragY = -10f, heightPx = 1000f, velocityY = -1_500f))
        assertEquals(SwipeRelease.CommitDismiss, swipeReleaseOf(dragY = 200f, heightPx = 1000f, velocityY = 0f))
        assertEquals(SwipeRelease.CommitDismiss, swipeReleaseOf(dragY = 10f, heightPx = 1000f, velocityY = 1_500f))
        assertEquals(SwipeRelease.Cancel, swipeReleaseOf(dragY = 0f, heightPx = 1000f, velocityY = 1_500f))
        assertEquals(SwipeRelease.Cancel, swipeReleaseOf(dragY = 50f, heightPx = 1000f, velocityY = 0f))
        assertEquals(SwipeRelease.Cancel, swipeReleaseOf(dragY = -50f, heightPx = 1000f, velocityY = 0f))
    }

    @Test
    fun `a swipe is claimed only once clearly vertical, and a horizontal move leaves it to the pager`() {
        val slop = 8f
        assertEquals(
            SwipeStep.End,
            swipeStepOf(claimed = true, pressed = false, totalX = 0f, totalY = 40f, slop = slop)
        )
        assertEquals(
            SwipeStep.End,
            swipeStepOf(claimed = false, pressed = false, totalX = 0f, totalY = 0f, slop = slop)
        )
        assertEquals(
            SwipeStep.Drag,
            swipeStepOf(claimed = true, pressed = true, totalX = 30f, totalY = 0f, slop = slop)
        )
        assertEquals(
            SwipeStep.Abort,
            swipeStepOf(claimed = false, pressed = true, totalX = 9f, totalY = 40f, slop = slop)
        )
        assertEquals(
            SwipeStep.Drag,
            swipeStepOf(claimed = false, pressed = true, totalX = 4f, totalY = -20f, slop = slop)
        )
        assertEquals(
            SwipeStep.Wait,
            swipeStepOf(claimed = false, pressed = true, totalX = 6f, totalY = 10f, slop = slop)
        )
        assertEquals(
            SwipeStep.Wait,
            swipeStepOf(claimed = false, pressed = true, totalX = 1f, totalY = 5f, slop = slop)
        )
    }

    @Test
    fun `the offline pin comes from this asset's loaded info, else from the asset`() {
        val pinned = photo.copy(offlinePinned = true)
        assertTrue(offlinePinnedOf(null, pinned))
        assertFalse(offlinePinnedOf(ViewerInfo(assetId = "p1", pinned = false), pinned))
        assertTrue(offlinePinnedOf(ViewerInfo(assetId = "other", pinned = false), pinned))
        assertTrue(offlinePinnedOf(ViewerInfo(assetId = "p1", pinned = null), pinned))
    }

    @Test
    fun `the date editor starts from the newer detail of the same asset`() {
        val newer = photo.copy(updatedAt = "2024-03-13T10:00:00Z", takenLocal = "2024-03-13T08:00:00.000000")
        assertSame(newer, editDateSourceOf(ViewerInfo(assetId = "p1", detail = newer), photo))
        assertSame(photo, editDateSourceOf(ViewerInfo(assetId = "p1", detail = photo.copy()), photo))
        assertSame(photo, editDateSourceOf(ViewerInfo(assetId = "p1", detail = newer.copy(id = "p2")), photo))
        assertSame(photo, editDateSourceOf(null, photo))
    }

    @Test
    fun `the date editor opens at the lived wall time, else the instant's first 19 characters`() {
        assertEquals("2024-03-12T05:00:00.000000", editDateLocalOf(photo))
        assertEquals("2024-03-12T10:00:00", editDateLocalOf(photo.copy(takenLocal = null)))
        assertEquals(
            "2024-03-11T09:30:00",
            editDateLocalOf(photo.copy(takenLocal = null, takenAt = null, createdAt = "2024-03-11T09:30:00Z"))
        )
    }
}

class ViewerScreenStateTest {
    @Test
    fun `an initially open info opens the info sheet`() {
        assertEquals(ViewerSheet.Info, ViewerScreenState(ViewerChrome(infoOpen = true)).viewerSheet)
        assertNull(ViewerScreenState(ViewerChrome()).viewerSheet)
    }

    @Test
    fun `opening and closing the info keeps the sheet and the chrome in step`() {
        val state = ViewerScreenState(ViewerChrome(chromeVisible = false))
        state.openInfo()
        assertEquals(ViewerSheet.Info, state.viewerSheet)
        assertTrue(state.chrome.infoOpen)
        assertTrue(state.chrome.chromeVisible)
        state.closeInfo()
        assertNull(state.viewerSheet)
        assertFalse(state.chrome.infoOpen)
    }

    @Test
    fun `a settled page drops the old page's zoom, offline notice and motion playback`() {
        val state = ViewerScreenState(ViewerChrome())
        state.dispatch(ViewerIntent.Zoom(true))
        state.offlineNotice = true
        state.motionOn = true
        state.motionHeld = true
        state.onPageSettled()
        assertFalse(state.chrome.zoomed)
        assertFalse(state.offlineNotice)
        assertFalse(state.motionOn)
        assertFalse(state.motionHeld)
    }
}
