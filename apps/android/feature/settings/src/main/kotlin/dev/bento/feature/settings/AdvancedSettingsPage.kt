package dev.bento.feature.settings

import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

// Avanzado -----------------------------------------------------------------------------------------------------

@Composable
fun AdvancedPage(
    state: SettingsUiState,
    actions: SettingsActions,
    onBack: (() -> Unit)?,
    spacesSync: @Composable () -> Unit = {}
) {
    SettingsPage(stringResource(StringsR.string.settings_section_advanced), onBack) {
        state.diagnostic?.let { result ->
            Callout(
                Modifier.padding(horizontal = 16.dp),
                tone = diagnosticTone(result),
                body = stringResource(diagnosticMessage(result))
            )
        }
        SettingsGroup {
            SettingsRow(
                stringResource(StringsR.string.settings_diagnostic),
                onClick = actions.onExportDiagnostics,
                summary = stringResource(StringsR.string.settings_diagnostic_summary),
                icon = BentoIcons.FileDown,
                showChevron = false
            )
            SettingsRow(
                stringResource(StringsR.string.settings_relay),
                onClick = { actions.onEditRelay(true) },
                summary = customRelayUrl(state.phone) ?: stringResource(StringsR.string.settings_relay_default),
                icon = BentoIcons.Server
            )
            ListRow(
                headline = stringResource(StringsR.string.settings_storage_mode),
                supporting = stringResource(storageModeText(state.storageBackend)),
                leading = {
                    dev.bento.designsystem.component.BentoIcon(
                        BentoIcons.HardDrive,
                        contentDescription = null,
                        tint = BentoTheme.colors.inkMuted
                    )
                }
            )
        }
        spacesSync()
        SettingsGroup {
            SettingsRow(
                stringResource(StringsR.string.settings_reset),
                onClick = { actions.onAskReset(true) },
                summary = stringResource(StringsR.string.settings_reset_summary),
                icon = BentoIcons.TriangleAlert,
                showChevron = false
            )
        }
    }
}
