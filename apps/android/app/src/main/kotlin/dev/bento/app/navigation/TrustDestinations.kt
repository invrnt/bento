package dev.bento.app.navigation

import androidx.compose.runtime.Composable
import dev.bento.feature.devices.DeviceRemovedScreen
import dev.bento.feature.devices.DevicesScreen
import dev.bento.feature.onboarding.OnboardingScreen
import dev.bento.feature.pairing.JoinScreen

/**
 * Navigation glue for the trust destinations: features expose callbacks and slots, the shell decides where they lead.
 */
@Composable
internal fun OnboardingDestination(navigator: Navigator, reconnect: Boolean, activateBackup: Boolean = false) {
    OnboardingScreen(
        reconnect = reconnect,
        activateBackup = activateBackup,
        onJoin = { navigator.navigate(Route.Join()) },
        // The account already has a cloud: join it (ask other devices or the recovery kit).
        onExistingVault = {
            if (reconnect || activateBackup) {
                navigator.reset(
                    Route.Photos,
                    Route.Join(choose = true)
                )
            } else {
                navigator.reset(Route.Join(choose = true))
            }
        },
        onBackupSetup = { navigator.navigate(Route.BackupSetup) },
        onFinished = { navigator.finishSetup() },
        onExit = { if (!navigator.back()) navigator.reset(Route.Photos) },
        // Removing a device closes its Telegram session first, so the removal is only found after signing in again.
        onRemoved = { navigator.reset(Route.Photos, Route.DeviceRemoved) },
        recoveryKit = recoveryKitSlot
    )
}

@Composable
internal fun JoinDestination(navigator: Navigator, key: Route.Join) {
    JoinScreen(
        code = key.code,
        startAtChoice = key.choose,
        onDone = { navigator.finishSetup() },
        onCreateVault = { navigator.reset(Route.Onboarding) },
        onExit = { if (!navigator.back()) navigator.reset(Route.Onboarding) },
        signIn = telegramSignInSlot,
        recoveryEntry = recoveryEntrySlot
    )
}

@Composable
internal fun DevicesDestination(navigator: Navigator) {
    DevicesScreen(
        onBack = { navigator.back() },
        onAddDevice = { navigator.navigate(Route.AddDevice) },
        onReviewRequest = { navigator.navigate(Route.PairingRequest(it)) },
        onConnectTelegram = { navigator.navigate(Route.Reconnect) },
        recoveryKit = recoveryKitSlot
    )
}

@Composable
internal fun DeviceRemovedDestination(navigator: Navigator) {
    DeviceRemovedScreen(
        onRejoin = { navigator.navigate(Route.Join()) },
        onUseRecovery = { navigator.navigate(Route.Join(choose = true)) },
        onLater = { navigator.back() }
    )
}
