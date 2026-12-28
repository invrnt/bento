package dev.bento.background

import android.content.Context
import androidx.hilt.work.HiltWorker
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.OutOfQuotaPolicy
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import dagger.assisted.Assisted
import dagger.assisted.AssistedInject
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineHolder
import dev.bento.engine.bridge.PlayServices
import dev.bento.engine.bridge.PlayServicesStatus
import java.util.concurrent.TimeUnit
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage
import org.unifiedpush.android.connector.data.ResolvedDistributor

/**
 * Where the relay sends this phone's wake-ups ("sign in with my phone", architecture/telegram-first.md § Phone
 * sign-in). Wake-ups carry nothing but `{"t":"bento_mailbox"}`: the request itself is read from the mailbox.
 */
sealed interface PushAddress {
    data class Fcm(val token: String) : PushAddress

    /** A UnifiedPush endpoint with its RFC 8291 keys (base64url): the relay encrypts every wake-up for it. */
    data class WebPush(val endpoint: String, val p256dh: String, val auth: String) : PushAddress
}

/** The engine's phone mailbox, filled in by `core/data` (`/api/pairing/phone/...`). */
interface PhoneMailbox {
    suspend fun register(address: PushAddress)

    /** Reads the mailbox now; a new request is announced through the engine's `pairing_request` event. */
    suspend fun wake()
}

/** This build's push settings, provided by the app module. */
data class PushSettings(val firebase: FirebaseSettings?)

/** Firebase settings of this build; [of] gives null without them (FCM is then never used). */
data class FirebaseSettings(
    val projectId: String,
    val applicationId: String,
    val apiKey: String,
    val senderId: String
) {
    companion object {
        fun of(projectId: String, applicationId: String, apiKey: String, senderId: String): FirebaseSettings? =
            if (listOf(projectId, applicationId, apiKey, senderId).any { it.isBlank() }) {
                null
            } else {
                FirebaseSettings(projectId, applicationId, apiKey, senderId)
            }
    }
}

/**
 * Picks how this phone is woken up, at every app start: the person's UnifiedPush distributor when there is one,
 * else Firebase Cloud Messaging when the build carries its settings and Play services is there, else none (the
 * hourly sync and opening the app still read the mailbox).
 */
class PhonePush(
    private val context: Context,
    private val settings: PushSettings,
    private val playServices: PlayServices
) {
    fun start() {
        if (!enabled) return
        if (useUnifiedPush()) return
        val firebase = settings.firebase ?: return
        if (playServices.status() != PlayServicesStatus.Available) return
        runCatching {
            if (FirebaseApp.getApps(context).isEmpty()) {
                val options = FirebaseOptions.Builder()
                    .setProjectId(firebase.projectId)
                    .setApplicationId(firebase.applicationId)
                    .setApiKey(firebase.apiKey)
                    .setGcmSenderId(firebase.senderId)
                    .build()
                FirebaseApp.initializeApp(context, options)
            }
            FirebaseMessaging.getInstance().token.addOnSuccessListener { token ->
                if (!token.isNullOrBlank()) PhonePushWork.register(context, PushAddress.Fcm(token))
            }
        }
    }

    companion object {
        /** Off while sign-in through relay mailboxes is off in the engine: nothing to be woken up for. */
        internal val enabled = false
    }

    /** Only a distributor that needs no choice: a picker would interrupt whatever the person opened the app for. */
    private fun useUnifiedPush(): Boolean {
        if (UnifiedPush.getAckDistributor(context) == null) {
            val resolved = UnifiedPush.resolveDefaultDistributor(context)
            if (resolved !is ResolvedDistributor.Found) return false
            UnifiedPush.saveDistributor(context, resolved.packageName)
        }
        // The distributor answers with the endpoint in BentoUnifiedPushService.onNewEndpoint.
        UnifiedPush.register(context)
        return true
    }
}

/** The work a push starts: registering its address with the engine, or reading the mailbox. */
object PhonePushWork {
    const val WAKE = "bento-phone-wake"
    const val REGISTER = "bento-phone-register"
    const val WAKE_PAYLOAD = "bento_mailbox"

    internal const val KEY_TYPE = "type"
    internal const val KEY_TOKEN = "token"
    internal const val KEY_ENDPOINT = "endpoint"
    internal const val KEY_P256DH = "p256dh"
    internal const val KEY_AUTH = "auth"

    fun wake(context: Context) {
        val request = OneTimeWorkRequestBuilder<PhoneWakeWorker>()
            .setConstraints(online())
            // The person is waiting on the other screen: run now, even past the expedited quota.
            .setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
            .build()
        WorkManager.getInstance(context).enqueueUniqueWork(WAKE, ExistingWorkPolicy.REPLACE, request)
    }

    fun register(context: Context, address: PushAddress) {
        val data = when (address) {
            is PushAddress.Fcm -> workDataOf(KEY_TYPE to "fcm", KEY_TOKEN to address.token)

            is PushAddress.WebPush -> workDataOf(
                KEY_TYPE to "webpush",
                KEY_ENDPOINT to address.endpoint,
                KEY_P256DH to address.p256dh,
                KEY_AUTH to address.auth
            )
        }
        val request = OneTimeWorkRequestBuilder<PhoneRegisterWorker>()
            .setConstraints(online())
            .setInputData(data)
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 1, TimeUnit.MINUTES)
            .build()
        WorkManager.getInstance(context).enqueueUniqueWork(REGISTER, ExistingWorkPolicy.REPLACE, request)
    }

    /** True for the relay's wake-up payload (`{"t":"bento_mailbox"}`), whatever else it may carry. */
    fun isWake(payload: String): Boolean = payload.contains("\"t\"") && payload.contains(WAKE_PAYLOAD)

    internal fun address(type: String?, values: (String) -> String?): PushAddress? = when (type) {
        "fcm" -> values(KEY_TOKEN)?.takeIf { it.isNotBlank() }?.let(PushAddress::Fcm)

        "webpush" -> {
            val endpoint = values(KEY_ENDPOINT)
            val p256dh = values(KEY_P256DH)
            val auth = values(KEY_AUTH)
            if (endpoint.isNullOrBlank() || p256dh.isNullOrBlank() || auth.isNullOrBlank()) {
                null
            } else {
                PushAddress.WebPush(endpoint, p256dh, auth)
            }
        }

        else -> null
    }

    private fun online() = Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
}

/** A wake-up arrived: the engine reads the mailbox and posts "¿Estás entrando en Bento?" for a new request. */
@HiltWorker
class PhoneWakeWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val mailbox: PhoneMailbox
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result = try {
        engine.withHolder(EngineHolder.Work("phone")) { mailbox.wake() }
        Result.success()
    } catch (error: Exception) {
        if (error is kotlinx.coroutines.CancellationException) throw error
        // A request lives 10 minutes: one more try soon, never a backlog.
        if (runAttemptCount < 1) Result.retry() else Result.failure()
    }

    override suspend fun getForegroundInfo() = transferForegroundInfo(applicationContext)
}

/** A new push address: the engine keeps it in its mailbox registration (refused while signed out). */
@HiltWorker
class PhoneRegisterWorker @AssistedInject constructor(
    @Assisted context: Context,
    @Assisted params: WorkerParameters,
    private val engine: BentoEngine,
    private val mailbox: PhoneMailbox
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val address = PhonePushWork.address(inputData.getString(PhonePushWork.KEY_TYPE), inputData::getString)
            ?: return Result.failure()
        return try {
            engine.withHolder(EngineHolder.Work("phone")) { mailbox.register(address) }
            Result.success()
        } catch (error: Exception) {
            if (error is kotlinx.coroutines.CancellationException) throw error
            // Signed out or without a relay: the next app start registers again.
            if (runAttemptCount < 2) Result.retry() else Result.failure()
        }
    }
}

/** UnifiedPush: the connector decrypts each message (RFC 8291) before it gets here. */
class BentoUnifiedPushService : PushService() {
    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        val keys = endpoint.pubKeySet ?: return
        PhonePushWork.register(applicationContext, PushAddress.WebPush(endpoint.url, keys.pubKey, keys.auth))
    }

    override fun onMessage(message: PushMessage, instance: String) {
        if (message.decrypted && PhonePushWork.isWake(message.content.decodeToString())) {
            PhonePushWork.wake(applicationContext)
        }
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) = Unit

    override fun onUnregistered(instance: String) = Unit
}

/** Firebase Cloud Messaging, for phones without a UnifiedPush distributor. */
class BentoFirebaseMessagingService : FirebaseMessagingService() {
    override fun onNewToken(token: String) {
        PhonePushWork.register(applicationContext, PushAddress.Fcm(token))
    }

    override fun onMessageReceived(message: RemoteMessage) {
        if (message.data["t"] == PhonePushWork.WAKE_PAYLOAD) PhonePushWork.wake(applicationContext)
    }
}
