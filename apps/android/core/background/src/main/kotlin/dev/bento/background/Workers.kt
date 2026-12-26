package dev.bento.background

import android.content.Context
import android.content.pm.ServiceInfo
import android.os.Build
import android.provider.MediaStore
import androidx.hilt.work.HiltWorker
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.OutOfQuotaPolicy
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import dagger.assisted.Assisted
import dagger.assisted.AssistedInject
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineHolder
import dev.bento.engine.WorkerRunResult
import dev.bento.engine.bridge.Ocr
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runInterruptible

/** One background run: hold `work:<name>`, drain until the budget, decide what comes next. */
internal suspend fun BentoEngine.heldRun(
    name: String,
    budgetMs: Long,
    kinds: List<String>?,
    now: () -> Long = System::currentTimeMillis
): NextRun = heldRunResult(name, budgetMs, kinds, now)?.let { RunPlanner.next(it, now()) } ?: NextRun.Retry

/** Like [heldRun] but returns the raw result (null when the run failed). */
internal suspend fun BentoEngine.heldRunResult(
    name: String,
    budgetMs: Long,
    kinds: List<String>?,
    now: () -> Long = System::currentTimeMillis
): WorkerRunResult? =
    try {
        withHolder(EngineHolder.Work(name)) { runWorkerUntil(now() + budgetMs, kinds) }
    } catch (error: Exception) {
        if (error is kotlinx.coroutines.CancellationException) throw error
        null
    }

/** The news need the engine too; without it they wait for the next run. */
internal suspend fun BentoEngine.heldCheck(news: SpaceNewsCheck) {
    try {
        withHolder(EngineHolder.Work("news")) { news.check() }
    } catch (error: Exception) {
        if (error is kotlinx.coroutines.CancellationException) throw error
    }
}

/** Content-URI triggered backup run (new media in the camera roll), re-armed after each run. */
@HiltWorker
class BackupWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val scheduler: BackgroundScheduler
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val snapshot = BackupPrefsMirror.read(applicationContext)
        if (!BackupGate.shouldRun(snapshot)) {
            // Backup off or without sources: never start the engine for it.
            if (BackupGate.shouldRearm(snapshot)) scheduler.armBackupTrigger()
            return Result.success()
        }
        val result = engine.heldRunResult("backup", BUDGET_MS, kinds = null)
        scheduler.armBackupTrigger()
        // New backups may be videos that need a playback copy: made the next time the phone charges.
        if (result != null && result.ran > 0) scheduler.enqueueTranscode()
        val next = result?.let { RunPlanner.next(it, System.currentTimeMillis()) } ?: NextRun.Retry
        return scheduler.apply(next, BackgroundScheduler.BACKUP_RUN) { delay -> scheduler.enqueueBackupRun(delay) }
    }

    override suspend fun getForegroundInfo(): ForegroundInfo = transferForegroundInfo(applicationContext)
}

/** Periodic sync pull/flush, inbox import, small uploads, reconcile; then what others added to shared spaces. */
@HiltWorker
class SyncWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val scheduler: BackgroundScheduler,
    private val news: SpaceNewsCheck
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val next = engine.heldRun("sync", BUDGET_MS, kinds = null)
        if (news.wanted) engine.heldCheck(news)
        return scheduler.apply(next, BackgroundScheduler.SYNC_FOLLOW_UP) { delay -> scheduler.enqueueFlush(delay) }
    }

    override suspend fun getForegroundInfo(): ForegroundInfo = transferForegroundInfo(applicationContext)
}

/** OCR backlog while charging and idle, in batches. */
@HiltWorker
class OcrWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val scheduler: BackgroundScheduler,
    private val ocr: Ocr
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        runInterruptible(Dispatchers.IO) { ocr.prepare() }
        val next = engine.heldRun("ocr", BUDGET_MS, kinds = listOf("ocr"))
        return scheduler.apply(next, BackgroundScheduler.OCR) { delay -> scheduler.enqueueOcr(delay) }
    }
}

/**
 * Video playback copies (architecture/video-playback-copies.md §4) and their uploads while charging. Not tied to
 * device idle: copies are made whenever the phone charges. The engine enforces the `transcode` job class (charging,
 * not hot, battery not low) on its own; these constraints only avoid starting it for nothing.
 */
@HiltWorker
class TranscodeWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val scheduler: BackgroundScheduler
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val next = engine.heldRun("transcode", BUDGET_MS, kinds = TRANSCODE_KINDS)
        return scheduler.apply(next, BackgroundScheduler.TRANSCODE) { delay ->
            scheduler.enqueueTranscode(delay, ExistingWorkPolicy.APPEND_OR_REPLACE)
        }
    }
}

/** Job types a [TranscodeWorker] run drains: the copies and the uploads that carry them. */
internal val TRANSCODE_KINDS = listOf("video_playback", "remote_upload")

/** WorkManager budget is ~10 min per run; stop draining a minute early. */
internal const val BUDGET_MS = 9 * 60_000L

internal fun transferForegroundInfo(context: Context): ForegroundInfo {
    val notification = BentoNotifications.transfer(context, null)
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        ForegroundInfo(BentoNotifications.ID_TRANSFER, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    } else {
        ForegroundInfo(BentoNotifications.ID_TRANSFER, notification)
    }
}

/** All WorkManager scheduling (architecture/android-runtime.md §6). Never asks for battery exemptions. */
class BackgroundScheduler(private val workManager: () -> WorkManager) {
    /**
     * App start: periodic sync, the media trigger, the OCR backlog and the periodic playback-copy run are always armed
     * (idempotent).
     */
    fun ensureScheduled() {
        ensurePeriodicSync()
        armBackupTrigger()
        enqueueOcr(0)
        ensurePeriodicTranscode()
    }

    /** After a reboot: like [ensureScheduled], the media trigger only while the backup is enabled. */
    fun ensureScheduled(snapshot: BackupPrefsMirror.Snapshot) {
        ensurePeriodicSync()
        if (BackupGate.shouldRearm(snapshot)) armBackupTrigger()
        enqueueOcr(0)
        ensurePeriodicTranscode()
    }

    fun ensurePeriodicSync() {
        val request = PeriodicWorkRequestBuilder<SyncWorker>(1, TimeUnit.HOURS, 15, TimeUnit.MINUTES)
            .setConstraints(
                Constraints.Builder().setRequiredNetworkType(
                    NetworkType.CONNECTED
                ).setRequiresBatteryNotLow(true).build()
            )
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 1, TimeUnit.MINUTES)
            .build()
        workManager().enqueueUniquePeriodicWork(SYNC, ExistingPeriodicWorkPolicy.KEEP, request)
    }

    /** Content-URI trigger on images and videos; appended so a running backup is never cancelled. */
    fun armBackupTrigger() {
        val constraints = Constraints.Builder()
            .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
            .addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
            .setTriggerContentUpdateDelay(5, TimeUnit.SECONDS)
            .setTriggerContentMaxDelay(1, TimeUnit.MINUTES)
            .build()
        val request = OneTimeWorkRequestBuilder<BackupWorker>().setConstraints(constraints).build()
        workManager().enqueueUniqueWork(BACKUP_TRIGGER, ExistingWorkPolicy.KEEP, request)
    }

    fun enqueueBackupRun(delayMs: Long) = enqueue<BackupWorker>(BACKUP_RUN, delayMs, expedited = delayMs == 0L)

    /** After a local change in the UI: an expedited flush within seconds. */
    fun enqueueFlush(delayMs: Long = 0) = enqueue<SyncWorker>(SYNC_FOLLOW_UP, delayMs, expedited = delayMs == 0L)

    fun enqueueOcr(delayMs: Long) {
        val constraints = Constraints.Builder().setRequiresCharging(true).setRequiresDeviceIdle(true).build()
        val request = OneTimeWorkRequestBuilder<OcrWorker>()
            .setConstraints(constraints)
            .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
            .build()
        workManager().enqueueUniqueWork(OCR, ExistingWorkPolicy.KEEP, request)
    }

    /**
     * Playback copies every 6 h while charging: WorkManager cannot start work when charging begins, so the
     * periodic run is the backstop and [enqueueTranscode] the prompt path after a backup.
     */
    fun ensurePeriodicTranscode() {
        val request = PeriodicWorkRequestBuilder<TranscodeWorker>(6, TimeUnit.HOURS, 1, TimeUnit.HOURS)
            .setConstraints(transcodeConstraints())
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 5, TimeUnit.MINUTES)
            .build()
        workManager().enqueueUniquePeriodicWork(TRANSCODE_PERIODIC, ExistingPeriodicWorkPolicy.KEEP, request)
    }

    /** One playback-copy run the next time the phone charges; [policy] APPEND_OR_REPLACE for follow-ups. */
    fun enqueueTranscode(delayMs: Long = 0, policy: ExistingWorkPolicy = ExistingWorkPolicy.KEEP) {
        val request = OneTimeWorkRequestBuilder<TranscodeWorker>()
            .setConstraints(transcodeConstraints())
            .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 5, TimeUnit.MINUTES)
            .build()
        workManager().enqueueUniqueWork(TRANSCODE, policy, request)
    }

    private fun transcodeConstraints(): Constraints = Constraints.Builder()
        .setRequiresCharging(true)
        .setRequiresBatteryNotLow(true)
        .setRequiresStorageNotLow(true)
        .build()

    /** Maps a [NextRun] to the worker result, enqueuing a follow-up with [enqueue] when needed. */
    fun apply(
        next: NextRun,
        @Suppress("UNUSED_PARAMETER") name: String,
        enqueue: (Long) -> Unit
    ): androidx.work.ListenableWorker.Result =
        when (next) {
            NextRun.Done -> androidx.work.ListenableWorker.Result.success()

            is NextRun.Again -> {
                enqueue(next.delayMs)
                androidx.work.ListenableWorker.Result.success()
            }

            NextRun.Retry -> androidx.work.ListenableWorker.Result.retry()
        }

    private inline fun <reified W : CoroutineWorker> enqueue(name: String, delayMs: Long, expedited: Boolean) {
        val builder = OneTimeWorkRequestBuilder<W>()
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
        if (expedited) {
            builder.setExpedited(
                OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST
            )
        } else {
            builder.setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
        }
        workManager().enqueueUniqueWork(name, ExistingWorkPolicy.APPEND_OR_REPLACE, builder.build())
    }

    companion object {
        const val SYNC = "bento-sync"
        const val SYNC_FOLLOW_UP = "bento-sync-follow-up"
        const val BACKUP_TRIGGER = "bento-backup-trigger"
        const val BACKUP_RUN = "bento-backup-run"
        const val OCR = "bento-ocr"
        const val TRANSCODE = "bento-transcode"
        const val TRANSCODE_PERIODIC = "bento-transcode-periodic"
    }
}
