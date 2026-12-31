package dev.bento.background

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import dev.bento.designsystem.R as DesignR
import dev.bento.designsystem.format.BentoFormat
import dev.bento.engine.bridge.EngineEvent
import dev.bento.strings.R as StringsR

/** Channels, ids and builders for every Bento notification (product/android.md §8). No marketing, ever. */
object BentoNotifications {
    const val CHANNEL_TRANSFERS = "transfers"
    const val CHANNEL_ATTENTION = "attention"
    const val CHANNEL_DEVICES = "devices"

    /** The single ongoing transfer notification (UIDT / dataSync FGS). */
    const val ID_TRANSFER = 1001
    const val ID_TRANSFER_SUMMARY = 1002
    private const val ID_ATTENTION_BASE = 2000
    private const val ID_DEVICES_BASE = 3000

    /** Set by the app: the intent taps start (the non-exported OpenTargetActivity, which forwards to MainActivity). */
    @Volatile
    var launchIntent: (Context) -> Intent? = { it.packageManager.getLaunchIntentForPackage(it.packageName) }

    fun createChannels(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannels(
            listOf(
                NotificationChannel(
                    CHANNEL_TRANSFERS,
                    context.getString(StringsR.string.bento_channel_transfers),
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = context.getString(StringsR.string.bento_channel_transfers_description)
                    setShowBadge(false)
                    setSound(null, null)
                },
                NotificationChannel(
                    CHANNEL_ATTENTION,
                    context.getString(StringsR.string.bento_channel_attention),
                    NotificationManager.IMPORTANCE_DEFAULT
                ).apply {
                    description = context.getString(StringsR.string.bento_channel_attention_description)
                },
                NotificationChannel(
                    CHANNEL_DEVICES,
                    context.getString(StringsR.string.bento_channel_devices),
                    NotificationManager.IMPORTANCE_HIGH
                ).apply {
                    description = context.getString(StringsR.string.bento_channel_devices_description)
                }
            )
        )
    }

    fun canPost(context: Context): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED &&
            NotificationManagerCompat.from(context).areNotificationsEnabled()

    /**
     * Ongoing progress notification; [progress] null shows "Preparando…" (indeterminate), [waitingFor] why it does not
     * move (see [NotificationContent.transfer]).
     */
    fun transfer(
        context: Context,
        progress: EngineEvent.TransferProgress?,
        etaSeconds: Long? = null,
        waitingFor: String? = null
    ): Notification {
        val content = NotificationContent.transfer(context, progress, etaSeconds, waitingFor)
        val paused = progress?.paused == true
        val builder = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
            .setSmallIcon(DesignR.drawable.ic_stat_bento)
            .setContentTitle(content.title)
            .setContentText(content.text)
            .setSubText(content.subText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(openApp(context, OpenTarget.Activity))
            .addAction(
                0,
                context.getString(
                    if (paused) StringsR.string.common_action_resume else StringsR.string.bento_transfer_pause
                ),
                if (paused) {
                    TransferActionReceiver.resumeIntent(
                        context
                    )
                } else {
                    TransferActionReceiver.pauseIntent(context)
                }
            )
        if (progress == null || progress.bytesTotal <= 0) {
            if (progress != null && progress.total > 0) {
                builder.setProgress(progress.total, progress.done.coerceIn(0, progress.total), false)
            } else {
                builder.setProgress(0, 0, true)
            }
        } else {
            builder.setProgress(
                PROGRESS_MAX,
                (progress.bytesDone * PROGRESS_MAX / progress.bytesTotal).toInt().coerceIn(0, PROGRESS_MAX),
                false
            )
        }
        return builder.build()
    }

    /** "Listo: 18.000 fotos respaldadas", only after an initial (user-initiated) backup. */
    fun backupSummary(
        context: Context,
        count: Int
    ): Notification = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
        .setSmallIcon(DesignR.drawable.ic_stat_bento)
        .setContentTitle(BentoFormat.plural(context.resources, StringsR.plurals.bento_transfer_finished_backup, count))
        .setContentText(context.getString(StringsR.string.activity_notif_summary_text))
        .setAutoCancel(true)
        .setContentIntent(openApp(context, OpenTarget.Backup))
        .build()

    /** One "Necesita tu atención" notification per code (coalesced by [NotificationPolicy]), with one action. */
    fun attention(context: Context, code: String, count: Int): Notification {
        val content = NotificationContent.attention(context, code, count)
        return NotificationCompat.Builder(context, CHANNEL_ATTENTION)
            .setSmallIcon(DesignR.drawable.ic_stat_bento)
            .setContentTitle(content.title)
            .setContentText(content.text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(content.text))
            .setAutoCancel(true)
            .setOnlyAlertOnce(!SpaceAttention.isAbout(code))
            .setCategory(NotificationCompat.CATEGORY_STATUS)
            .setContentIntent(openApp(context, content.target))
            .addAction(0, content.action, openApp(context, content.target))
            .build()
    }

    /** "¿Estás entrando en Bento?" (Sync-channel fallback pairing): opens its review screen. */
    fun pairingRequest(context: Context, requestId: String, deviceName: String): Notification =
        device(context, NotificationContent.pairingRequest(context, deviceName), OpenTarget.PairingRequest(requestId))

    /** "Se añadió «Portátil de Ana»" (new device review). */
    fun deviceAdded(context: Context, deviceId: String, name: String): Notification =
        device(context, NotificationContent.deviceAdded(context, name), OpenTarget.DeviceReview(deviceId))

    private fun device(context: Context, content: NotificationText, target: OpenTarget): Notification =
        NotificationCompat.Builder(context, CHANNEL_DEVICES)
            .setSmallIcon(DesignR.drawable.ic_stat_bento)
            .setContentTitle(content.title)
            .setContentText(content.text)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_RECOMMENDATION)
            .setAutoCancel(true)
            .setContentIntent(openApp(context, target))
            .addAction(0, content.action, openApp(context, target))
            .build()

    /** Takes down the notices of [codes]: what they were about was answered or is gone. */
    fun clearAttention(context: Context, codes: Collection<String>) {
        val manager = NotificationManagerCompat.from(context)
        codes.forEach { manager.cancel(attentionId(it)) }
    }

    fun attentionId(code: String): Int = ID_ATTENTION_BASE + (code.hashCode() and 0x3FF)

    fun deviceId(key: String): Int = ID_DEVICES_BASE + (key.hashCode() and 0x3FF)

    /** The app's launch intent with [target]; one PendingIntent per target so extras never collide. */
    fun openApp(context: Context, target: OpenTarget): PendingIntent? = launchIntent(context)?.let { intent ->
        val encoded = OpenTargets.encode(target)
        PendingIntent.getActivity(
            context,
            encoded.hashCode(),
            intent.putExtra(OpenTargets.EXTRA, encoded),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
    }

    private const val PROGRESS_MAX = 1000
}

/**
 * Renders [NotificationDecision]s; collects the engine's Notifier events for the app's lifetime. As the running
 * transfer's [TransferNotice], it also says when that transfer waits, and forgets it once it ends.
 */
class NotificationDriver(
    private val context: Context,
    private val policy: NotificationPolicy = NotificationPolicy(),
    private val clock: () -> Long = System::currentTimeMillis,
    private val eta: EtaEstimator = EtaEstimator()
) : TransferNotice {
    @Volatile
    var lastProgress: EngineEvent.TransferProgress? = null
        private set

    /** Why the running transfer cannot move (`battery`, `wifi`…), until it moves again or ends. */
    @Volatile
    private var waitingFor: String? = null

    override fun waiting(reason: String) {
        if (waitingFor == reason) return
        waitingFor = reason
        postTransfer(lastProgress)
    }

    override fun moving() {
        if (waitingFor == null) return
        waitingFor = null
        postTransfer(lastProgress)
    }

    override fun ended() {
        waitingFor = null
        lastProgress = null
        eta.reset()
    }

    @android.annotation.SuppressLint("MissingPermission")
    fun handle(event: EngineEvent) {
        feedEta(event)
        val decision = policy.decide(event)
        if (decision is NotificationDecision.Progress) lastProgress = decision.event
        if (decision is NotificationDecision.Finished) lastProgress = null
        if (!BentoNotifications.canPost(context)) return
        post(NotificationManagerCompat.from(context), decision)
    }

    /** Every progress sample feeds the ETA window, including the ones the policy coalesces away. */
    private fun feedEta(event: EngineEvent) {
        if (event is EngineEvent.TransferProgress && !event.paused &&
            event.bytesTotal > 0
        ) {
            eta.record(clock(), event.bytesDone)
        }
        if (event is EngineEvent.TransferFinished) eta.reset()
    }

    @android.annotation.SuppressLint("MissingPermission")
    private fun post(manager: NotificationManagerCompat, decision: NotificationDecision) {
        when (decision) {
            NotificationDecision.Ignore -> Unit

            // The ongoing notification belongs to the running transfer (UIDT / FGS); never one per file.
            is NotificationDecision.Progress -> postTransfer(decision.event)

            // A completion summary only after an initial backup, i.e. one run as a user-initiated transfer.
            is NotificationDecision.Finished -> if (decision.summaryCount > 0 && TransferState.active) {
                manager.notify(
                    BentoNotifications.ID_TRANSFER_SUMMARY,
                    BentoNotifications.backupSummary(context, decision.summaryCount)
                )
            }

            is NotificationDecision.Attention ->
                manager.notify(
                    BentoNotifications.attentionId(decision.code),
                    BentoNotifications.attention(context, decision.code, decision.count)
                )

            is NotificationDecision.DeviceRequest -> manager.notify(
                BentoNotifications.deviceId(decision.requestId),
                BentoNotifications.pairingRequest(context, decision.requestId, decision.deviceName)
            )

            is NotificationDecision.DeviceAdded -> manager.notify(
                BentoNotifications.deviceId(decision.deviceId),
                BentoNotifications.deviceAdded(context, decision.deviceId, decision.name)
            )
        }
    }

    @android.annotation.SuppressLint("MissingPermission")
    private fun postTransfer(progress: EngineEvent.TransferProgress?) {
        if (!BentoNotifications.canPost(context)) return
        val waiting = waitingFor
        TransferState.whileActive {
            NotificationManagerCompat.from(context).notify(
                BentoNotifications.ID_TRANSFER,
                BentoNotifications.transfer(
                    context,
                    progress,
                    progress?.takeIf {
                        waiting == null
                    }?.let(::etaFor),
                    waiting
                )
            )
        }
    }

    private fun etaFor(event: EngineEvent.TransferProgress): Long? =
        if (event.paused || event.bytesTotal <= 0) null else eta.etaSeconds(event.bytesTotal - event.bytesDone, clock())
}
