package dev.bento.background

import android.app.Service
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import dagger.hilt.android.AndroidEntryPoint
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineHolder
import javax.inject.Inject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Whether a user-initiated transfer is running (the ongoing notification exists only then). */
object TransferState {
    private val lock = Any()

    @Volatile
    var active: Boolean = false
        private set

    internal fun begin() = synchronized(lock) { active = true }

    internal fun end() = synchronized(lock) { active = false }

    /**
     * Runs [post] only while a transfer runs, atomically with its end: a progress sample that arrives late (the engine
     * flushes them on its own timer) can never put the ongoing notification back after the transfer took it down,
     * where nothing would remove it again.
     */
    internal fun <T> whileActive(post: () -> T): T? = synchronized(lock) { if (active) post() else null }
}

/** What the ongoing notification says about a transfer between its slices ([NotificationDriver] in the app). */
interface TransferNotice {
    /** Nothing can run until [reason] (`battery`, `wifi`, `thermal`…) clears. */
    fun waiting(reason: String)

    /** Files move again. */
    fun moving()

    /** The transfer is over: what it last showed must not reappear in the next one. */
    fun ended()

    object None : TransferNotice {
        override fun waiting(reason: String) = Unit

        override fun moving() = Unit

        override fun ended() = Unit
    }
}

/** How a transfer run ended. */
internal enum class TransferOutcome {
    /** Nothing left to transfer. */
    DRAINED,

    /** Work remains (stalled, or the run's time cap): the transfer must come back later. */
    MORE
}

/**
 * The transfer itself: hold `transfer` and drain in 5-minute slices until the backlog is empty. Idle gaps and
 * conditions (Wi-Fi, charging, heat) are waited out inside the job instead of ending it ([RunPlanner.transferStep]).
 */
internal suspend fun runTransfer(
    engine: BentoEngine,
    notice: TransferNotice = TransferNotice.None,
    maxRunMs: Long = MAX_RUN_MS,
    now: () -> Long = System::currentTimeMillis,
    sleep: suspend (Long) -> Unit = { delay(it) }
): TransferOutcome {
    TransferState.begin()
    try {
        val endAt = now() + maxRunMs
        var stalledMs = 0L
        return engine.withHolder(EngineHolder.Transfer) {
            while (now() < endAt) {
                val result = engine.runWorkerUntil(minOf(now() + SLICE_MS, endAt))
                if (result.ran > 0) {
                    stalledMs = 0
                    notice.moving()
                }
                when (val step = RunPlanner.transferStep(result, now(), stalledMs)) {
                    TransferStep.Drained -> return@withHolder TransferOutcome.DRAINED

                    TransferStep.Reschedule -> return@withHolder TransferOutcome.MORE

                    TransferStep.Continue -> Unit

                    is TransferStep.Wait -> {
                        step.reason?.let(notice::waiting)
                        sleep(step.delayMs)
                        stalledMs += step.delayMs
                    }
                }
            }
            TransferOutcome.MORE
        }
    } finally {
        TransferState.end()
        notice.ended()
    }
}

private const val SLICE_MS = 5 * 60_000L
private const val MAX_RUN_MS = 6 * 60 * 60_000L // then the job is rescheduled (Android 15 dataSync limit on ≤ 13)

/**
 * Starts user-initiated transfers (initial backup, share-to-Bento copies, transfers > 50 MB, "Respaldar ahora").
 * Android 14+: a user-initiated data transfer job (must be called while the app is visible).
 * Android 13 and older: the `dataSync` foreground service.
 */
object TransferScheduler {
    const val JOB_ID = 7001
    private const val TRANSFER_BACKOFF_MS = 60_000L

    fun start(context: Context, estimatedBytes: Long = JobInfo.NETWORK_BYTES_UNKNOWN.toLong()) {
        BackupPrefsMirror.setTransferPending(context, true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val job = JobInfo.Builder(JOB_ID, ComponentName(context, TransferJobService::class.java))
                .setUserInitiated(true)
                .setPersisted(true) // survives reboots (RECEIVE_BOOT_COMPLETED)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setEstimatedNetworkBytes(estimatedBytes, JobInfo.NETWORK_BYTES_UNKNOWN.toLong())
                // An unfinished transfer reschedules itself (jobFinished(…, true)); keep the gaps short and steady.
                .setBackoffCriteria(TRANSFER_BACKOFF_MS, JobInfo.BACKOFF_POLICY_LINEAR)
                .build()
            context.getSystemService(JobScheduler::class.java).schedule(job)
        } else {
            ContextCompat.startForegroundService(context, Intent(context, TransferForegroundService::class.java))
        }
    }

    /** `Pausar`: stop the running transfer (the backlog stays queued for the next run). */
    fun stop(context: Context) {
        BackupPrefsMirror.setTransferPending(context, false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            context.getSystemService(JobScheduler::class.java).cancel(JOB_ID)
        } else {
            context.stopService(Intent(context, TransferForegroundService::class.java))
        }
    }

    /**
     * App back on screen: restart an unfinished transfer that is neither running nor scheduled (it ended on an
     * older build, or the system dropped it). `Pausar` clears the pending flag, so a paused backup stays paused.
     */
    fun resumeIfPending(context: Context) {
        if (!BackupPrefsMirror.isTransferPending(context) || TransferState.active || isScheduled(context)) return
        val snapshot = BackupPrefsMirror.read(context)
        if (!snapshot.known || !BackupGate.shouldRun(snapshot)) return
        start(context)
    }

    fun isScheduled(context: Context): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            context.getSystemService(JobScheduler::class.java).getPendingJob(JOB_ID) != null
}

/** Android 14+ user-initiated data transfer job with its required notification. */
@AndroidEntryPoint
class TransferJobService : JobService() {
    @Inject lateinit var engine: BentoEngine

    @Inject lateinit var notifications: NotificationDriver

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var running: Job? = null

    override fun onStartJob(params: JobParameters): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            setNotification(
                params,
                BentoNotifications.ID_TRANSFER,
                BentoNotifications.transfer(this, notifications.lastProgress),
                JOB_END_NOTIFICATION_POLICY_REMOVE
            )
        }
        running = scope.launch {
            val outcome = runCatching { runTransfer(engine, notifications) }
            if (outcome.exceptionOrNull() is kotlinx.coroutines.CancellationException) return@launch
            val drained = outcome.getOrNull() == TransferOutcome.DRAINED
            if (drained) {
                BackupPrefsMirror.setTransferPending(this@TransferJobService, false)
                // Playback copies of the new videos, the next time the phone charges.
                runCatching { BackgroundEntryPoint.get(this@TransferJobService).scheduler().enqueueTranscode() }
            }
            // Not drained (stalled, time cap, failure): JobScheduler runs the same user-initiated job again,
            // screen off included. Finishing without a reschedule left the rest to WorkManager, which Doze and
            // Battery Saver hold back for hours.
            jobFinished(params, !drained)
        }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        running?.cancel()
        // Rescheduled unless the user paused it (cancel() does not call onStopJob with a reschedule request).
        return Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
            params.stopReason != JobParameters.STOP_REASON_CANCELLED_BY_APP
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }
}

/** Android 13 and older: the same transfer as a `dataSync` foreground service. */
@AndroidEntryPoint
class TransferForegroundService : Service() {
    @Inject lateinit var engine: BentoEngine

    @Inject lateinit var notifications: NotificationDriver

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var running: Job? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val type = if (Build.VERSION.SDK_INT >=
            Build.VERSION_CODES.Q
        ) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        } else {
            0
        }
        ServiceCompat.startForeground(
            this,
            BentoNotifications.ID_TRANSFER,
            BentoNotifications.transfer(this, notifications.lastProgress),
            type
        )
        if (running?.isActive != true) {
            running = scope.launch {
                val outcome = runCatching { runTransfer(engine, notifications) }
                if (outcome.getOrNull() == TransferOutcome.DRAINED) {
                    BackupPrefsMirror.setTransferPending(this@TransferForegroundService, false)
                    runCatching {
                        BackgroundEntryPoint.get(this@TransferForegroundService).scheduler().enqueueTranscode()
                    }
                } else if (outcome.exceptionOrNull() !is kotlinx.coroutines.CancellationException) {
                    // A foreground service cannot restart itself from the background: continue as WorkManager runs.
                    runCatching {
                        BackgroundEntryPoint.get(this@TransferForegroundService).scheduler().enqueueBackupRun(0)
                    }
                }
                ServiceCompat.stopForeground(this@TransferForegroundService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
        }
        return START_NOT_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        running?.cancel()
        stopSelf()
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }
}

/** Notification actions: `Pausar` stops the transfer and pauses the backup; `Reanudar` resumes it in background. */
class TransferActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val paused = when (intent.action) {
            ACTION_PAUSE -> true
            ACTION_RESUME -> false
            else -> return
        }
        if (paused) TransferScheduler.stop(context)
        val pending = goAsync()
        CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
            try {
                val entry = BackgroundEntryPoint.get(context)
                runCatching { entry.backupControl().setPaused(paused) }
                // A background receiver may not start a user-initiated job: resuming continues as a WorkManager run.
                if (!paused) entry.scheduler().enqueueBackupRun(0)
            } finally {
                pending.finish()
            }
        }
    }

    companion object {
        const val ACTION_PAUSE = "dev.bento.background.action.PAUSE_TRANSFER"
        const val ACTION_RESUME = "dev.bento.background.action.RESUME_TRANSFER"

        fun pauseIntent(context: Context): android.app.PendingIntent = broadcast(context, ACTION_PAUSE, 0)

        fun resumeIntent(context: Context): android.app.PendingIntent = broadcast(context, ACTION_RESUME, 1)

        private fun broadcast(context: Context, action: String, code: Int) = android.app.PendingIntent.getBroadcast(
            context,
            code,
            Intent(context, TransferActionReceiver::class.java).setAction(action),
            android.app.PendingIntent.FLAG_IMMUTABLE
        )
    }
}
