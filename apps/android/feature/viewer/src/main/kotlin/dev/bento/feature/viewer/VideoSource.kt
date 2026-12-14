package dev.bento.feature.viewer

/** Which file the viewer streams for a video (architecture/video-playback-copies.md §5). */
internal enum class VideoSource {
    /** `/content`: the original. */
    ORIGINAL,

    /** `/playback`: the 720p copy, light enough to stream from Telegram without stalls. */
    PLAYBACK
}

/** Pure source choice (JVM tested). */
internal object VideoSources {
    /**
     * The original when it is on this phone, else the playback copy when there is one and it has not failed to
     * load in this viewer, else the original. There is no quality switch, as in Google Photos.
     */
    fun choose(locallyAvailable: Boolean, playbackUrl: String?, playbackFailed: Boolean): VideoSource = when {
        locallyAvailable -> VideoSource.ORIGINAL
        !playbackUrl.isNullOrEmpty() && !playbackFailed -> VideoSource.PLAYBACK
        else -> VideoSource.ORIGINAL
    }

    /** After a player error: retry once with the original when the copy was playing, otherwise give up (null). */
    fun fallback(current: VideoSource?): VideoSource? =
        if (current == VideoSource.PLAYBACK) VideoSource.ORIGINAL else null
}
