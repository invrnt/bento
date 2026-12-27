package dev.bento.feature.settings

import android.app.Activity
import android.os.Build
import android.view.WindowManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * App lock timing (product/android.md §9-§10; pure, JVM tested). The lock gates the UI only: the engine and background
 * sync keep running while locked (keys are not bound to biometrics, architecture/android-runtime.md §5).
 *
 * - Cold start with the lock on → locked.
 * - Leaving the screen records the time; coming back locks when [LockTimeout] has passed (`Inmediatamente` = always).
 */
class AppLockState(initiallyLocked: Boolean = false, private val clock: () -> Long = System::currentTimeMillis) {
    // Locked before the first frame on a cold start, so library content never flashes before the prompt.
    private val _locked = MutableStateFlow(initiallyLocked)
    val locked: StateFlow<Boolean> = _locked.asStateFlow()
    private var leftAt: Long? = null
    private var started = false

    @Synchronized
    fun onForeground(prefs: LocalPrefs) {
        val away = leftAt
        val shouldLock = prefs.lockEnabled && (!started || (away != null && clock() - away >= prefs.lockTimeout.millis))
        started = true
        leftAt = null
        if (shouldLock) _locked.value = true
        if (!prefs.lockEnabled) _locked.value = false
    }

    @Synchronized
    fun onBackground() {
        leftAt = clock()
    }

    fun unlock() {
        _locked.value = false
    }

    /** Turning the lock on from Ajustes does not lock the person out of the screen they are on. */
    fun enabledNow() {
        started = true
    }
}

/**
 * Hides the app's content in recents (product/android.md §9 "Ocultar contenido en apps recientes", on with the lock).
 * Android 13+: `setRecentsScreenshotEnabled(false)`; older versions have no such API, so `FLAG_SECURE` is used
 * (which also blocks screenshots while it is on).
 */
object RecentsPrivacy {
    fun apply(activity: Activity, hide: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            activity.setRecentsScreenshotEnabled(!hide)
        } else if (hide) {
            activity.window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        }
    }

    fun shouldHide(prefs: LocalPrefs): Boolean = prefs.lockEnabled && prefs.hideInRecents
}
