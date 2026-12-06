package dev.bento.background

/**
 * Remaining-time estimate from a rolling [windowMs] window of `(timestampMs, bytesDone)` samples (pure; JVM tested).
 * No estimate until the window holds [windowMs] of data, or while throughput is zero.
 */
class EtaEstimator(private val windowMs: Long = WINDOW_MS) {
    private data class Sample(val atMs: Long, val bytes: Long)

    private val samples = ArrayDeque<Sample>()
    private var firstAtMs: Long? = null

    @Synchronized
    fun record(nowMs: Long, bytesDone: Long) {
        val last = samples.lastOrNull()
        // A clock jump backwards or a new transfer (counter fell far back) starts over; a small dip (bytes in flight
        // handed over to the confirmed count) is not progress lost, so that sample is just skipped.
        if (last != null && (nowMs < last.atMs || bytesDone < last.bytes * (1 - DIP_TOLERANCE))) {
            reset()
        } else if (last != null && bytesDone < last.bytes) {
            return
        }
        if (firstAtMs == null) firstAtMs = nowMs
        samples.addLast(Sample(nowMs, bytesDone))
        prune(nowMs)
    }

    @Synchronized
    fun etaSeconds(remainingBytes: Long, nowMs: Long): Long? {
        val first = firstAtMs ?: return null
        if (nowMs - first < windowMs || samples.size < 2) return null
        prune(nowMs)
        val oldest = samples.first()
        val newest = samples.last()
        return estimate(remainingBytes, spanMs = nowMs - oldest.atMs, moved = newest.bytes - oldest.bytes)
    }

    private fun estimate(remainingBytes: Long, spanMs: Long, moved: Long): Long? {
        if (spanMs <= 0 || moved <= 0) return null
        if (remainingBytes <= 0) return 0
        // ceil(remaining / (moved / spanMs) / 1000) without overflow for realistic sizes.
        val ms = (remainingBytes.toDouble() * spanMs / moved)
        return kotlin.math.ceil(ms / 1000.0).toLong()
    }

    @Synchronized
    fun reset() {
        samples.clear()
        firstAtMs = null
    }

    /** Keeps one sample at or before the window start so the window always spans [windowMs]. */
    private fun prune(nowMs: Long) {
        val cutoff = nowMs - windowMs
        while (samples.size >= 2 && samples[1].atMs <= cutoff) samples.removeFirst()
    }

    companion object {
        const val WINDOW_MS = 2 * 60_000L
        const val DIP_TOLERANCE = 0.25

        /** Compact duration: "3 min", "1 h 20 min", "2 h" (minutes rounded up, at least 1 min). */
        fun format(seconds: Long): String {
            val minutes = ((seconds.coerceAtLeast(0) + 59) / 60).coerceAtLeast(1)
            val hours = minutes / 60
            val rest = minutes % 60
            return when {
                hours == 0L -> "$rest min"
                rest == 0L -> "$hours h"
                else -> "$hours h $rest min"
            }
        }
    }
}
