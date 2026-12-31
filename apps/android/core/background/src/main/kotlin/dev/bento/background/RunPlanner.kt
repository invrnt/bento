package dev.bento.background

import dev.bento.engine.WorkerRunResult

/** What a background run does next with a `run_worker_until` result (pure; JVM tested). */
sealed interface NextRun {
    /** Nothing eligible left; the trigger/periodic constraints bring the next run. */
    data object Done : NextRun

    /** Enqueue again after [delayMs] (0 = immediately, more work is eligible now). */
    data class Again(val delayMs: Long) : NextRun

    /** The run failed; let WorkManager retry with its backoff. */
    data object Retry : NextRun
}

object RunPlanner {
    const val MIN_DELAY_MS = 15_000L
    const val MAX_DELAY_MS = 6 * 60 * 60_000L

    fun next(result: WorkerRunResult, nowEpochMs: Long): NextRun = when (result.stoppedReason) {
        WorkerRunResult.StopReason.ERROR -> NextRun.Retry

        WorkerRunResult.StopReason.DEADLINE -> if (result.remaining > 0) NextRun.Again(0) else NextRun.Done

        WorkerRunResult.StopReason.CONDITIONS -> NextRun.Done

        WorkerRunResult.StopReason.IDLE -> {
            val next = result.nextEligibleAtEpochMs
            if (result.remaining > 0 && next != null) {
                NextRun.Again((next - nowEpochMs).coerceIn(MIN_DELAY_MS, MAX_DELAY_MS))
            } else {
                NextRun.Done
            }
        }
    }

    /** Pause between checks while a transfer waits for a retry, Wi-Fi, charging or a cooler phone. */
    const val TRANSFER_RETRY_MS = 30_000L
    const val TRANSFER_CONDITIONS_MS = 60_000L
    const val TRANSFER_MAX_WAIT_MS = 5 * 60_000L

    /** Waiting this long without finishing a job ends the run; JobScheduler brings the transfer back later. */
    const val TRANSFER_MAX_STALL_MS = 30 * 60_000L

    /**
     * What a user-initiated transfer does after a slice. It never ends just because the queue is momentarily
     * idle (a failed part in backoff, uploads waiting on ingestion): it waits inside the job, which keeps running
     * with the screen off, in Doze and under Battery Saver, where WorkManager would not run until morning.
     */
    fun transferStep(result: WorkerRunResult, nowEpochMs: Long, stalledMs: Long): TransferStep = when {
        result.remaining == 0 && result.stoppedReason != WorkerRunResult.StopReason.ERROR -> TransferStep.Drained

        result.stoppedReason == WorkerRunResult.StopReason.DEADLINE -> TransferStep.Continue

        onlyWaitsForACharger(result) -> TransferStep.Drained

        stalledMs >= TRANSFER_MAX_STALL_MS -> TransferStep.Reschedule

        result.stoppedReason == WorkerRunResult.StopReason.IDLE -> TransferStep.Wait(
            result.nextEligibleAtEpochMs?.let { (it - nowEpochMs).coerceIn(MIN_DELAY_MS, TRANSFER_MAX_WAIT_MS) }
                ?: TRANSFER_RETRY_MS
        )

        result.stoppedReason == WorkerRunResult.StopReason.CONDITIONS ->
            TransferStep.Wait(TRANSFER_CONDITIONS_MS, reason = result.waiting.maxByOrNull { it.value }?.key)

        else -> TransferStep.Wait(TRANSFER_RETRY_MS)
    }

    /**
     * Everything left waits for a charger: playback copies and charging-only indexing, which have charging-constrained
     * workers of their own ([BackgroundScheduler.enqueueTranscode] runs when the transfer drains). A transfer cannot
     * plug the phone in; holding on would keep its notification up, frozen on the last numbers, long after the
     * backup finished.
     */
    private fun onlyWaitsForACharger(result: WorkerRunResult): Boolean =
        result.stoppedReason == WorkerRunResult.StopReason.CONDITIONS &&
            result.waiting.keys == setOf(WAIT_CHARGING) &&
            result.waiting.getValue(WAIT_CHARGING) >= result.remaining

    private const val WAIT_CHARGING = "charging"
}

/** The next move of a user-initiated transfer (see [RunPlanner.transferStep]). */
sealed interface TransferStep {
    /** Sliced by the deadline with work left: run the next slice now. */
    data object Continue : TransferStep

    /**
     * Nothing runnable right now but work remains: wait inside the job, then run again. [reason] is what holds most of
     * it back (`battery`, `wifi`…) when the device conditions do; null while it only waits for a retry.
     */
    data class Wait(val delayMs: Long, val reason: String? = null) : TransferStep

    /** The backlog is empty. */
    data object Drained : TransferStep

    /** No job finished for [RunPlanner.TRANSFER_MAX_STALL_MS]: end the job and ask JobScheduler to reschedule it. */
    data object Reschedule : TransferStep
}
