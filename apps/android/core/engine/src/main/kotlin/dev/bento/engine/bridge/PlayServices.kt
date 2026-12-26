package dev.bento.engine.bridge

import android.content.Context
import android.os.SystemClock
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.common.api.ApiException
import com.google.android.gms.common.api.CommonStatusCodes
import com.google.android.gms.common.api.OptionalModuleApi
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

    /** ML Kit's text recognition module as it is now. Blocks for a moment: never call it on the main thread. */
    fun textRecognition(): ModuleState

    /** Like [textRecognition], but a missing module is requested and waited for up to [waitMs] (0: not at all). */
    fun requestTextRecognition(waitMs: Long): ModuleState
}

val PlayServices.available: Boolean get() = status() == PlayServicesStatus.Available

class GooglePlayServices(private val context: Context) : PlayServices {
    override fun status(): PlayServicesStatus =
        statusOf(GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context))

    override fun textRecognition(): ModuleState = moduleState(::installed)

    override fun requestTextRecognition(waitMs: Long): ModuleState =
        moduleState { installed(it) || install(it, waitMs) }

    private fun moduleState(ready: (OptionalModuleApi) -> Boolean): ModuleState {
        if (!available) return ModuleState.Unsupported
        val recognizer = TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS)
        return try {
            if (ready(recognizer)) ModuleState.Ready else ModuleState.Pending
        } catch (failure: ExecutionException) {
            stateAfter(failure.cause)
        } catch (_: TimeoutException) {
            ModuleState.Pending
        } finally {
            recognizer.close()
        }
    }

    private fun installed(module: OptionalModuleApi): Boolean =
        await(ModuleInstall.getClient(context).areModulesAvailable(module)).areModulesAvailable()

    /** Requests [module] and waits up to [waitMs] for it; the download goes on by itself after that. */
    private fun install(module: OptionalModuleApi, waitMs: Long): Boolean {
        val request = ModuleInstallRequest.Builder().addApi(module).build()
        await(ModuleInstall.getClient(context).installModules(request))
        val deadline = SystemClock.elapsedRealtime() + waitMs
        while (SystemClock.elapsedRealtime() < deadline) {
            if (installed(module)) return true
            Thread.sleep(POLL_MS)
        }
        return false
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
