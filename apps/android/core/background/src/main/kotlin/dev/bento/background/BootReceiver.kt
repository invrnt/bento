package dev.bento.background

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build

/** What to do after a reboot (pure; JVM tested). */
sealed interface BootAction {
    /** Mirror never written: only the periodic sync (it reconciles everything else). */
    data object SyncOnly : BootAction

    /** Backup off or without sources: periodic sync, trigger armed only if enabled (via [BackgroundScheduler]). */
    data object Normal : BootAction

    /** Unfinished initial backup on Android 13 and older: restart the dataSync transfer (boot is FGS-exempt). */
    data object StartTransfer : BootAction

    /** Unfinished initial backup without a pending persisted job: continue as an expedited backup run. */
    data object EnqueueBackupRun : BootAction
}

object BootPlanner {
    fun decide(
        snapshot: BackupPrefsMirror.Snapshot,
        transferPending: Boolean,
        sdkInt: Int,
        persistedJobPending: Boolean
    ): BootAction = when {
        !snapshot.known -> BootAction.SyncOnly

        !BackupGate.shouldRun(snapshot) || !transferPending -> BootAction.Normal

        sdkInt < Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> BootAction.StartTransfer

        persistedJobPending -> BootAction.Normal

        // the persisted user-initiated job comes back by itself
        else -> BootAction.EnqueueBackupRun
    }
}

/** Re-arms background work after a reboot and resumes an unfinished initial backup. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        val snapshot = BackupPrefsMirror.read(context)
        val action = BootPlanner.decide(
            snapshot,
            BackupPrefsMirror.isTransferPending(context),
            Build.VERSION.SDK_INT,
            TransferScheduler.isScheduled(context)
        )
        val scheduler = BackgroundEntryPoint.get(context).scheduler()
        when (action) {
            BootAction.SyncOnly -> scheduler.ensurePeriodicSync()

            BootAction.Normal -> scheduler.ensureScheduled(snapshot)

            BootAction.StartTransfer -> {
                scheduler.ensureScheduled(snapshot)
                runCatching { TransferScheduler.start(context) }.onFailure { scheduler.enqueueBackupRun(0) }
            }

            BootAction.EnqueueBackupRun -> {
                scheduler.ensureScheduled(snapshot)
                scheduler.enqueueBackupRun(0)
            }
        }
    }
}
