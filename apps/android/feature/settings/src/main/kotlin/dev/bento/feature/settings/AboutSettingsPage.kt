package dev.bento.feature.settings

import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

// Acerca de ----------------------------------------------------------------------------------------------------

@Composable
fun AboutPage(
    state: SettingsUiState,
    actions: SettingsActions,
    siteUrl: String,
    onBack: (() -> Unit)?,
    updateRow: @Composable () -> Unit = {},
    onLicenses: () -> Unit
) {
    SettingsPage(stringResource(StringsR.string.settings_section_about), onBack) {
        SettingsGroup {
            ListRow(
                headline = stringResource(StringsR.string.settings_version),
                supporting = state.appVersion,
                leading = { dev.bento.designsystem.component.BrandMark(size = 28.dp) }
            )
            // Buscar actualizaciones (core/update, injected by the app so this page renders without Hilt).
            updateRow()
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_privacy)) {
            PrivacyLine(BentoIcons.Lock, StringsR.string.settings_privacy_encrypted)
            PrivacyLine(BentoIcons.Send, StringsR.string.settings_privacy_telegram)
            PrivacyLine(BentoIcons.Link, StringsR.string.settings_privacy_relay)
            PrivacyLine(BentoIcons.ShieldCheck, StringsR.string.settings_privacy_nothing_else)
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_telemetry)) {
            SwitchRow(
                stringResource(StringsR.string.settings_telemetry_switch),
                checked = state.telemetryOn == true,
                onCheckedChange = actions.onTelemetry,
                summary = stringResource(
                    if (state.telemetryLocked) {
                        StringsR.string.settings_telemetry_locked
                    } else {
                        StringsR.string.settings_telemetry_summary
                    }
                ),
                icon = BentoIcons.Activity,
                enabled = state.telemetryOn != null && !state.telemetryLocked
            )
            SettingsRow(
                stringResource(StringsR.string.settings_telemetry_details),
                onClick = { actions.onOpenUrl(telemetryDetailsUrl()) },
                icon = BentoIcons.ExternalLink,
                showChevron = false
            )
        }
        SettingsNote(stringResource(StringsR.string.common_telegram_api_notice))
        SettingsGroup {
            SettingsRow(
                stringResource(StringsR.string.settings_licenses),
                onClick = onLicenses,
                icon = BentoIcons.Scale
            )
            val terms = termsUrl(siteUrl)
            if (terms != null) {
                SettingsRow(
                    stringResource(StringsR.string.settings_terms),
                    onClick = { actions.onOpenUrl(terms) },
                    icon = BentoIcons.ExternalLink,
                    showChevron = false
                )
            }
        }
    }
}

@Composable
private fun PrivacyLine(icon: ImageVector, text: Int) {
    ListRow(
        headline = stringResource(text),
        leading = {
            dev.bento.designsystem.component.BentoIcon(
                icon,
                contentDescription = null,
                tint = BentoTheme.colors.inkMuted
            )
        }
    )
}

/** The page that explains each field (Spanish unless the phone is in English, like the rest of the app). */
private fun telemetryDetailsUrl(): String =
    if (java.util.Locale.getDefault().language == "en") {
        "https://github.com/invrnt/bento/blob/main/docs/user/en/telemetry.md"
    } else {
        "https://github.com/invrnt/bento/blob/main/docs/user/es/telemetria.md"
    }
