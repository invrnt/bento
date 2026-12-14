package dev.bento.feature.viewer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class VideoSourceTest {
    private val copy = "/api/assets/a1/playback"

    @Test
    fun `an original on this phone always plays, even with a copy`() {
        assertEquals(VideoSource.ORIGINAL, VideoSources.choose(true, copy, playbackFailed = false))
        assertEquals(VideoSource.ORIGINAL, VideoSources.choose(true, null, playbackFailed = false))
    }

    @Test
    fun `a remote original streams the copy when there is one`() {
        assertEquals(VideoSource.PLAYBACK, VideoSources.choose(false, copy, playbackFailed = false))
    }

    @Test
    fun `without a copy, or once it failed, the original streams`() {
        assertEquals(VideoSource.ORIGINAL, VideoSources.choose(false, null, playbackFailed = false))
        assertEquals(VideoSource.ORIGINAL, VideoSources.choose(false, "", playbackFailed = false))
        assertEquals(VideoSource.ORIGINAL, VideoSources.choose(false, copy, playbackFailed = true))
    }

    @Test
    fun `a failing copy falls back to the original once`() {
        assertEquals(VideoSource.ORIGINAL, VideoSources.fallback(VideoSource.PLAYBACK))
        assertNull(VideoSources.fallback(VideoSource.ORIGINAL))
        assertNull(VideoSources.fallback(null))
    }
}
