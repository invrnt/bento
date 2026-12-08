package dev.bento.app.navigation

import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import dev.bento.feature.onboarding.TelegramSignInScreen
import dev.bento.feature.recovery.RecoveryEntryScreen
import dev.bento.feature.recovery.RecoveryKitScreen
import dev.bento.trust.RecoveryEntrySlot
import dev.bento.trust.RecoveryKitSlot
import dev.bento.trust.TelegramSignInSlot

/*
 * Screens one trust feature embeds from another. Feature modules depend only on core modules, so the app fills the
 * `core:trust` slots with the owning feature's screen (docs/architecture/android-runtime.md §11).
 */

internal val recoveryKitSlot: RecoveryKitSlot = { request, modifier ->
    RecoveryKitScreen(
        code = request.code,
        qr = request.qr,
        occasion = request.occasion,
        onConfirmed = request.onConfirmed,
        modifier = modifier,
        accountName = request.accountName,
        vaultCreatedAt = request.vaultCreatedAt,
        onLater = request.onLater,
        onBack = request.onBack
    )
}

internal val recoveryEntrySlot: RecoveryEntrySlot = { request, modifier ->
    RecoveryEntryScreen(
        onUnlocked = request.onUnlocked,
        modifier = modifier,
        onBack = request.onBack,
        camera = request.camera
    )
}

internal val telegramSignInSlot: TelegramSignInSlot = { request, modifier ->
    TelegramSignInScreen(
        onAuthorized = request.onAuthorized,
        onBack = request.onBack,
        modifier = modifier,
        copy = request.copy,
        startWithPhone = request.startWithPhone,
        viewModel = hiltViewModel(key = request.viewModelKey)
    )
}
