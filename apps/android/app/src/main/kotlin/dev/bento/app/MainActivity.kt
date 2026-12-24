package dev.bento.app

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.annotation.StringRes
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
import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.Route
import dev.bento.app.navigation.StartRouter
import dev.bento.app.navigation.launchLinkOf
import dev.bento.app.navigation.linkOf
import dev.bento.app.navigation.routeFor
import dev.bento.app.navigation.spacesNavigation
import dev.bento.background.OpenTarget
import dev.bento.background.OpenTargets
import dev.bento.data.SpacesRepository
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
import dev.bento.strings.R as StringsR
import dev.bento.trust.AppGateResolver
import dev.bento.update.UpdateChecker
import dev.bento.update.ui.UpdatePrompt
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

@AndroidEntryPoint
class MainActivity : ComponentActivity() {
    @Inject lateinit var engine: BentoEngine

    @Inject lateinit var gate: AppGateResolver

    @Inject lateinit var deviceReset: DeviceReset

    @Inject lateinit var localSettings: LocalSettings

    @Inject lateinit var appLock: AppLockState

    @Inject lateinit var updates: UpdateChecker

    @Inject lateinit var spaces: SpacesRepository

    private var resetFailed by mutableStateOf(false)

    private lateinit var navigator: Navigator
    private lateinit var startRouter: StartRouter

    /** An invitation waiting to know whether shared spaces are on; it is not in [navigator] yet. */
    private var opening: Route.SpaceInvitation? = null
    private var openingJob: Job? = null

    /** The manifest's App Link host (release builds check it matches -PbentoSiteUrl, SEC-10). */
    private val siteHost: String? = BuildConfig.SITE_HOST.ifEmpty { null }

    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        lifecycle.addObserver(EngineUiHolder(engine))
        // First frame from the cached gate (never a spinner); the engine's answer corrects it below.
        navigator = Navigator(StartRouter.initialStack(gate.cached()))
        navigator.onInvitationAnswered = ::forgetLink
        startRouter = StartRouter(navigator)
        if (savedInstanceState == null) {
            openLink(launchLinkOf(intent, siteHost))
            handleOpenTarget(intent)
            // A new version found now gets the one-tap prompt (core/update UpdatePrompt).
            updates.checkOnLaunch()
        } else if (savedInstanceState.containsKey(STATE_INVITATION)) {
            restoreInvitation(savedInstanceState.getInt(STATE_INVITATION))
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
        val link = linkOf(intent, siteHost)
        // The intent of an invitation is kept as long as it is open: it is what brings it back (restoreInvitation).
        if (link is Route.SpaceInvitation || pendingInvitation == null) setIntent(intent)
        openLink(link)
        handleOpenTarget(intent)
    }

    /** Only a mark that tells which invitation was open: its link carries keys, so it is never written to the state. */
    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        pendingInvitation?.link?.let { outState.putInt(STATE_INVITATION, it.hashCode()) }
    }

    private val pendingInvitation: Route.SpaceInvitation? get() = opening ?: navigator.pendingInvitation

    /** The process or the activity ended with an invitation open: reads it again from the intent that brought it. */
    private fun restoreInvitation(mark: Int) {
        val invitation = (linkOf(intent, siteHost) as? Route.SpaceInvitation)?.takeIf { it.link.hashCode() == mark }
        // After the process ends the system only keeps the first intent, not one that came while the app was running.
        if (invitation == null) toast(StringsR.string.spaces_join_open_again) else openLink(invitation)
    }

    private fun forgetLink() {
        if (linkOf(intent, siteHost) is Route.SpaceInvitation) setIntent(Intent(this, MainActivity::class.java))
    }

    private fun toast(@StringRes message: Int) = Toast.makeText(this, message, Toast.LENGTH_LONG).show()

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
        val target = OpenTargets.from(intent) ?: return
        if (target is OpenTarget.SpaceNews) openSpace(target.spaceId, target) else navigator.navigate(routeFor(target))
    }

    /** News of a space open in that space, whichever is on screen; if it ended the app says so and stays put. */
    private fun openSpace(spaceId: String, target: OpenTarget) {
        lifecycleScope.launch {
            if (navigator.inSetup || !spaces.offered() || !spaces.select(spaceId)) return@launch
            navigator.showSpace(spaceId)
            navigator.navigate(routeFor(target))
        }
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

    /** With shared spaces off an invitation opens nothing but a short message, so its screen never shows and goes. */
    private fun openLink(route: Route?) {
        when (route) {
            null -> Unit

            is Route.SpaceInvitation -> {
                openingJob?.cancel()
                opening = route
                openingJob = lifecycleScope.launch {
                    val offered = spaces.offered()
                    opening = null
                    if (offered) {
                        navigator.navigate(route)
                    } else {
                        forgetLink()
                        toast(StringsR.string.spaces_join_not_offered)
                    }
                }
            }

            else -> navigator.navigate(route)
        }
    }

    private companion object {
        const val STATE_INVITATION = "invitation_mark"
    }
}
