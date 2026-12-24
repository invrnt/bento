package dev.bento.feature.settings

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

// Cuenta y nube ------------------------------------------------------------------------------------------------

@Composable
fun AccountPage(
    state: SettingsUiState,
    actions: SettingsActions,
    navigation: SettingsNavigation,
    onBack: (() -> Unit)?
) {
    SettingsPage(stringResource(StringsR.string.settings_section_account), onBack) {
        SettingsGroup(title = stringResource(StringsR.string.settings_telegram_account)) {
            val account = state.account
            if (state.signedIn && account != null) {
                ListRow(
                    headline = account.displayName,
                    supporting = accountSupporting(account.username, account.phoneMasked),
                    leading = {
                        dev.bento.designsystem.component.BentoIcon(
                            BentoIcons.User,
                            contentDescription = null,
                            tint = BentoTheme.colors.inkMuted
                        )
                    }
                )
                SettingsRow(
                    stringResource(StringsR.string.settings_sign_out),
                    onClick = { actions.onAskSignOut(true) },
                    summary = stringResource(StringsR.string.settings_sign_out_summary),
                    icon = BentoIcons.LogOut,
                    showChevron = false
                )
            } else {
                SettingsRow(
                    stringResource(StringsR.string.common_telegram_connect),
                    onClick = navigation.onReconnect,
                    icon = BentoIcons.Send
                )
            }
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_recovery)) {
            val summary = recoverySummary(state.vault?.recoveryKitStale, state.vault?.recoveryKitSaved)?.let {
                stringResource(it)
            }
            SettingsRow(
                stringResource(StringsR.string.settings_recovery_open),
                onClick = navigation.onRecovery,
                summary = summary,
                icon = BentoIcons.LifeBuoy
            )
        }
    }
}
