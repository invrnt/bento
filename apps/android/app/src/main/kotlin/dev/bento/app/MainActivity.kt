package dev.bento.app

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.tracing.trace
import dagger.hilt.android.AndroidEntryPoint
import dev.bento.app.navigation.BentoApp
import dev.bento.app.navigation.DeepLinks
import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.StartRouter
import dev.bento.app.navigation.routeFor
import dev.bento.app.navigation.spacesNavigation
import dev.bento.background.OpenTargets
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.engine.BentoEngine
import dev.bento.engine.DeviceReset
import dev.bento.feature.settings.AppLanguage
import dev.bento.feature.settings.AppLockGate
import dev.bento.feature.settings.AppLockState
import dev.bento.feature.settings.LocalSettings
import dev.bento.feature.settings.darkThemeFor
import dev.bento.feature.settings.di.SettingsEntryPoint
import dev.bento.feature.spaces.SpacesHost
import dev.bento.trust.AppGateResolver
import dev.bento.update.UpdateChecker
import dev.bento.update.ui.UpdatePrompt
import javax.inject.Inject
import kotlinx.coroutines.launch

@AndroidEntryPoint
class MainActivity : ComponentActivity() {
    @Inject lateinit var engine: BentoEngine

    @Inject lateinit var gate: AppGateResolver

    @Inject lateinit var deviceReset: DeviceReset

    @Inject lateinit var localSettings: LocalSettings

    @Inject lateinit var appLock: AppLockState

    @Inject lateinit var updates: UpdateChecker

    private var resetFailed by mutableStateOf(false)

    private lateinit var navigator: Navigator
    private lateinit var startRouter: StartRouter

    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        lifecycle.addObserver(EngineUiHolder(engine))
        // First frame from the cached gate (never a spinner); the engine's answer corrects it below.
        navigator = Navigator(StartRouter.initialStack(gate.cached()))
        startRouter = StartRouter(navigator)
        if (savedInstanceState == null) {
            handleLink(intent)
            handleOpenTarget(intent)
            // A new version found now gets the one-tap prompt (core/update UpdatePrompt).
            updates.checkOnLaunch()
        }
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) { gate.updates().collect(startRouter::apply) }
        }
        trace("bento.app.setContent") {
            setContent {
                val state by engine.state.collectAsStateWithLifecycle()
                val nav = remember { navigator }
                val prefs by localSettings.prefs.collectAsStateWithLifecycle(localSettings.current())
                // Tema (Automático/Claro/Oscuro) and the app lock gate (feature/settings).
                BentoTheme(darkTheme = darkThemeFor(prefs.theme)) {
                    AppLockGate(localSettings, appLock) {
                        SpacesHost(spacesNavigation(nav)) { spaceId ->
                            BentoApp(
                                navigator = nav,
                                engineState = state,
                                onExit = ::finish,
                                onResetDevice = ::resetDevice,
                                resetFailed = resetFailed,
                                spaceId = spaceId
                            )
                        }
                        UpdatePrompt()
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleLink(intent)
        handleOpenTarget(intent)
    }

    /** In-app language on Android 12 and older (13+ uses the system per-app language). */
    override fun attachBaseContext(newBase: Context) {
        val language = runCatching {
            SettingsEntryPoint.get(newBase).localSettings().current().language
        }.getOrDefault("")
        super.attachBaseContext(AppLanguage.wrap(newBase, language))
    }

    /**
     * Notification taps, launcher shortcuts (Buscar, Añadir dispositivo) and the Quick Settings tile's long-press. This
     * activity is exported: screen targets only count when OpenTargetActivity vouched for them (OpenTargets.from).
     */
    private fun handleOpenTarget(intent: Intent?) {
        OpenTargets.from(intent)?.let { navigator.navigate(routeFor(it)) }
    }

    /** SEC-11: wipe the unreadable local state, then start over in a fresh process (onboarding: link or recover). */
    private fun resetDevice() {
        engine.resetAfterKeyLoss(wipe = deviceReset::wipe) { result ->
            runOnUiThread {
                if (result.isFailure) {
                    resetFailed = true
                } else {
                    startActivity(Intent.makeRestartActivityTask(ComponentName(this, MainActivity::class.java)))
                    Runtime.getRuntime().exit(0)
                }
            }
        }
    }

    /** Links come from any app or page: a bad one is ignored, never a crash (SEC-05). */
    private fun handleLink(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        // The manifest's App Link host (release builds check it matches -PbentoSiteUrl, SEC-10).
        val route =
            runCatching { DeepLinks.parse(intent.dataString, BuildConfig.SITE_HOST.ifEmpty { null }) }.getOrNull()
                ?: return
        navigator.navigate(route)
    }
}
