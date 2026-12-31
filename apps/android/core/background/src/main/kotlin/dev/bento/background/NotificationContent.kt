package dev.bento.background

import android.content.Context
import dev.bento.designsystem.format.BentoFormat
import dev.bento.engine.bridge.EngineEvent
import dev.bento.strings.R as StringsR

/** Text of one notification: [action] is its single action button, [target] where a tap leads. */
data class NotificationText(
    val title: String,
    val text: String,
    val action: String = "",
    val target: OpenTarget = OpenTarget.Activity,
    val subText: String? = null
)

/**
 * What an `attention {code}` event is about (api/android-endpoints.md §7: codes are the Activity item kinds, plus the
 * phone-only ones of product/android.md §8). Pure; each topic has one action and one destination.
 */
enum class AttentionTopic(val target: OpenTarget) {
    SignIn(OpenTarget.Reconnect),
    RecoveryKit(OpenTarget.Recovery),
    DeviceRemoved(OpenTarget.DeviceRemoved),
    StorageFull(OpenTarget.Storage),
    UploadFailed(OpenTarget.Activity),
    NewDevice(OpenTarget.Devices),
    Space(OpenTarget.Spaces),
    Generic(OpenTarget.Activity)
    ;

    companion object {
        fun of(code: String): AttentionTopic = when (code) {
            "session_revoked", "signed_out", "telegram_signed_out", "reconnect" -> SignIn
            "recovery_kit" -> RecoveryKit
            "device_removed" -> DeviceRemoved
            "storage_full", "phone_storage_low", "storage_low" -> StorageFull
            "upload_failed", "backup_failed" -> UploadFailed
            "new_device" -> NewDevice
            else -> if (SpaceAttention.isAbout(code)) Space else Generic
        }
    }
}

/**
 * Notification copy per Notifier event (strings in core/strings `strings_activity.xml`); no user strings cross the
 * bridge.
 */
object NotificationContent {
    /**
     * [etaSeconds] (from [EtaEstimator]) turns a running backup's text into
     * "Respaldando 1.240 de 18.000 · faltan unos 3 min". [waitingFor] (`battery`, `wifi`…) says why nothing moves,
     * the same words the app's backup header uses.
     */
    fun transfer(
        context: Context,
        progress: EngineEvent.TransferProgress?,
        etaSeconds: Long? = null,
        waitingFor: String? = null
    ): NotificationText {
        val kind = progress?.kind ?: EngineEvent.TransferKind.UNKNOWN
        val title = context.getString(transferTitleRes(kind))
        val text = when {
            progress?.paused == true -> context.getString(StringsR.string.bento_transfer_paused)

            waitingFor != null -> context.getString(waitingTextRes(waitingFor))

            progress == null || progress.total <= 0 -> context.getString(StringsR.string.bento_transfer_preparing)

            kind == EngineEvent.TransferKind.BACKUP && etaSeconds != null -> context.getString(
                StringsR.string.backup_eta,
                BentoFormat.count(context.resources, progress.done),
                BentoFormat.count(context.resources, progress.total),
                EtaEstimator.format(etaSeconds)
            )

            else -> context.resources.getQuantityString(
                StringsR.plurals.activity_notif_progress,
                progress.total,
                BentoFormat.count(context.resources, progress.done),
                BentoFormat.count(context.resources, progress.total)
            )
        }
        val bytes = progress?.takeIf { it.bytesTotal > 0 && !it.paused && waitingFor == null }?.let {
            context.getString(
                StringsR.string.activity_notif_bytes,
                BentoFormat.bytes(context.resources, it.bytesDone),
                BentoFormat.bytes(context.resources, it.bytesTotal)
            )
        }
        return NotificationText(title, text, target = OpenTarget.Activity, subText = bytes)
    }

    /** The engine's `WaitReason` values; one it does not know yet reads as a plain pause. */
    private fun waitingTextRes(reason: String): Int = when (reason) {
        "battery" -> StringsR.string.photos_backup_waiting_battery_title
        "thermal" -> StringsR.string.photos_backup_waiting_thermal_title
        "charging" -> StringsR.string.photos_backup_waiting_charging_title
        "wifi" -> StringsR.string.photos_backup_waiting_wifi_title
        "offline" -> StringsR.string.photos_backup_waiting_offline_title
        else -> StringsR.string.bento_transfer_paused
    }

    private fun transferTitleRes(kind: EngineEvent.TransferKind): Int = when (kind) {
        EngineEvent.TransferKind.BACKUP -> StringsR.string.bento_transfer_title_backup
        EngineEvent.TransferKind.UPLOAD -> StringsR.string.bento_transfer_title_upload
        EngineEvent.TransferKind.DOWNLOAD -> StringsR.string.bento_transfer_title_download
        EngineEvent.TransferKind.IMPORT -> StringsR.string.bento_transfer_title_import
        EngineEvent.TransferKind.UNKNOWN -> StringsR.string.bento_transfer_title_generic
    }

    fun attention(context: Context, code: String, count: Int): NotificationText {
        val topic = AttentionTopic.of(code)
        val res = context.resources
        return when (topic) {
            AttentionTopic.SignIn -> NotificationText(
                context.getString(StringsR.string.activity_notif_signin_title),
                context.getString(StringsR.string.activity_notif_signin_text),
                context.getString(StringsR.string.common_action_reconnect),
                topic.target
            )

            AttentionTopic.RecoveryKit -> NotificationText(
                context.getString(StringsR.string.activity_notif_kit_title),
                context.getString(StringsR.string.activity_notif_kit_text),
                context.getString(StringsR.string.activity_action_save_kit),
                topic.target
            )

            AttentionTopic.DeviceRemoved -> NotificationText(
                context.getString(StringsR.string.activity_notif_removed_title),
                context.getString(StringsR.string.activity_notif_removed_text),
                context.getString(StringsR.string.common_action_review),
                topic.target
            )

            AttentionTopic.StorageFull -> NotificationText(
                context.getString(StringsR.string.activity_notif_storage_title),
                context.getString(StringsR.string.activity_notif_storage_text),
                context.getString(StringsR.string.common_action_free_space),
                topic.target
            )

            AttentionTopic.UploadFailed -> NotificationText(
                res.getQuantityString(StringsR.plurals.activity_notif_failed_title, count, count),
                context.getString(StringsR.string.activity_notif_failed_text),
                context.getString(StringsR.string.common_action_review),
                topic.target
            )

            AttentionTopic.NewDevice -> NotificationText(
                context.getString(StringsR.string.activity_notif_new_device_title),
                context.getString(StringsR.string.bento_device_review_text),
                context.getString(StringsR.string.common_action_review),
                topic.target
            )

            AttentionTopic.Space -> SpaceAttention.text(context, code)

            AttentionTopic.Generic -> NotificationText(
                context.getString(StringsR.string.bento_attention_title),
                context.getString(StringsR.string.bento_attention_text),
                context.getString(StringsR.string.common_action_review),
                topic.target
            )
        }
    }

    fun pairingRequest(context: Context, deviceName: String): NotificationText = NotificationText(
        context.getString(StringsR.string.bento_device_request_title),
        context.getString(StringsR.string.activity_notif_request_text, deviceName),
        context.getString(StringsR.string.common_action_review)
    )

    fun deviceAdded(context: Context, name: String): NotificationText = NotificationText(
        context.getString(StringsR.string.bento_device_added_title, name),
        context.getString(StringsR.string.bento_device_review_text),
        context.getString(StringsR.string.common_action_review)
    )
}
