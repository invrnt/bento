package dev.bento.trust

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import dev.bento.api.generated.TelegramAccountResponse
import dev.bento.designsystem.component.QrMatrix
import dev.bento.strings.R as StringsR

/*
 * Screens one trust flow embeds from another feature (onboarding and devices end in a new recovery kit; joining can
 * fall back to the recovery code or a Telegram sign-in). Feature modules depend only on core modules, so they take
 * these slots as parameters and the app module fills them with the owning feature's screen
 * (docs/architecture/android-runtime.md §11).
 */

/** Why the kit is shown: first run (with `Más tarde`), after removing a device or rotating (mandatory). */
enum class KitOccasion { FirstRun, NewAfterRemoval, Rotated }

/** Arguments of the recovery-kit screen (feature:recovery `RecoveryKitScreen`). */
data class RecoveryKitRequest(
    val code: String,
    val qr: QrMatrix?,
    val occasion: KitOccasion,
    val onConfirmed: () -> Unit,
    val accountName: String? = null,
    val vaultCreatedAt: String? = null,
    val onLater: (() -> Unit)? = null,
    val onBack: (() -> Unit)? = null
)

typealias RecoveryKitSlot = @Composable (request: RecoveryKitRequest, modifier: Modifier) -> Unit

/** Arguments of the recovery-code entry (feature:recovery `RecoveryEntryScreen`). */
data class RecoveryEntryRequest(
    val onUnlocked: () -> Unit,
    val onBack: (() -> Unit)? = null,
    val camera: CameraSlot = CameraXSlot
)

typealias RecoveryEntrySlot = @Composable (request: RecoveryEntryRequest, modifier: Modifier) -> Unit

/** Copy that changes with where the sign-in is used (first run, join without the other device, reconnect). */
data class SignInCopy(
    val title: Int = StringsR.string.onboarding_signin_title,
    val body: Int = StringsR.string.onboarding_signin_body
)

/**
 * Arguments of the Telegram sign-in (feature:onboarding `TelegramSignInScreen`). [viewModelKey] separates two sign-ins
 * shown by the same destination.
 */
data class TelegramSignInRequest(
    val onAuthorized: (TelegramAccountResponse) -> Unit,
    val onBack: () -> Unit,
    val copy: SignInCopy = SignInCopy(),
    val startWithPhone: Boolean = false,
    val viewModelKey: String? = null
)

typealias TelegramSignInSlot = @Composable (request: TelegramSignInRequest, modifier: Modifier) -> Unit
