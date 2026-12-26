package dev.bento.engine.bridge

import android.content.Context
import android.os.SystemClock
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.common.api.ApiException
import com.google.android.gms.common.api.CommonStatusCodes
import com.google.android.gms.common.api.UnsupportedApiCallException
import com.google.android.gms.common.moduleinstall.ModuleInstall
import com.google.android.gms.common.moduleinstall.ModuleInstallRequest
import com.google.android.gms.common.moduleinstall.ModuleInstallStatusCodes
import com.google.android.gms.tasks.Task
import com.google.android.gms.tasks.Tasks
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/** Google Play services on this phone. De-Googled ROMs have none (or have it disabled: also [Missing]). */
enum class PlayServicesStatus { Available, Outdated, Missing }

/** An optional module Play services downloads on demand. */
enum class ModuleState {
    Ready,

    /** Play services is there but the module has not been downloaded yet. */
    Pending,

    /** This Play services (a replacement such as microG, or a very old one) cannot provide it. */
    Unsupported
}

/**
 * The only place Bento asks what Google Play services can do (architecture/android-runtime.md §5.2). Text recognition
 * and the document scanner need it; everything else, QR scanning included, works without it.
 */
interface PlayServices {
    /** Cheap: reads the installed package. */
    fun status(): PlayServicesStatus

    /**
     * ML Kit's text recognition module. With [waitMs] > 0 a missing module is requested and waited for up to that
     * long. Blocks: never call it on the main thread.
     */
    fun textRecognition(waitMs: Long = 0): ModuleState
}

val PlayServices.available: Boolean get() = status() == PlayServicesStatus.Available

class GooglePlayServices(private val context: Context) : PlayServices {
    override fun status(): PlayServicesStatus =
        statusOf(GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context))

    override fun textRecognition(waitMs: Long): ModuleState {
        if (!available) return ModuleState.Unsupported
        val recognizer = TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS)
        val client = ModuleInstall.getClient(context)
        fun installed() = await(client.areModulesAvailable(recognizer)).areModulesAvailable()
        return try {
            if (installed()) return ModuleState.Ready
            if (waitMs <= 0) return ModuleState.Pending
            await(client.installModules(ModuleInstallRequest.Builder().addApi(recognizer).build()))
            val deadline = SystemClock.elapsedRealtime() + waitMs
            while (SystemClock.elapsedRealtime() < deadline) {
                if (installed()) return ModuleState.Ready
                Thread.sleep(POLL_MS)
            }
            ModuleState.Pending
        } catch (failure: ExecutionException) {
            stateAfter(failure.cause)
        } catch (_: TimeoutException) {
            ModuleState.Pending
        } finally {
            recognizer.close()
        }
    }

    private fun <T> await(task: Task<T>): T = Tasks.await(task, CALL_TIMEOUT_S, TimeUnit.SECONDS)

    companion object {
        private const val POLL_MS = 1_000L
        private const val CALL_TIMEOUT_S = 10L

        private val UNSUPPORTED_CODES = setOf(
            CommonStatusCodes.API_NOT_CONNECTED,
            ModuleInstallStatusCodes.UNKNOWN_MODULE,
            ModuleInstallStatusCodes.NOT_ALLOWED_MODULE,
            ModuleInstallStatusCodes.MODULE_NOT_FOUND
        )

        /** A `ConnectionResult` code of `isGooglePlayServicesAvailable`. */
        internal fun statusOf(code: Int): PlayServicesStatus = when (code) {
            ConnectionResult.SUCCESS -> PlayServicesStatus.Available

            ConnectionResult.SERVICE_VERSION_UPDATE_REQUIRED,
            ConnectionResult.SERVICE_UPDATING -> PlayServicesStatus.Outdated

            else -> PlayServicesStatus.Missing
        }

        /** A failed module call: permanent when this Play services does not know the API or the module. */
        internal fun stateAfter(cause: Throwable?): ModuleState = when {
            cause is UnsupportedApiCallException -> ModuleState.Unsupported
            cause is ApiException && cause.statusCode in UNSUPPORTED_CODES -> ModuleState.Unsupported
            else -> ModuleState.Pending
        }
    }
}
