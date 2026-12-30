package dev.bento.feature.settings

import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

// Búsqueda -----------------------------------------------------------------------------------------------------

@Composable
fun SearchPage(
    state: SettingsUiState,
    actions: SettingsActions,
    onBack: (() -> Unit)?,
    smartSearch: SmartSearchUiState = SmartSearchUiState(),
    smartSearchActions: SmartSearchActions = SmartSearchActions()
) {
    SettingsPage(stringResource(StringsR.string.settings_section_search), onBack) {
        SmartSearchSection(smartSearch, smartSearchActions)
        SettingsGroup {
            SwitchRow(
                stringResource(StringsR.string.settings_ocr),
                checked = state.ocrAvailable && (state.phone?.ocrEnabled ?: true),
                onCheckedChange = actions.onOcr,
                summary = stringResource(
                    if (state.ocrAvailable) {
                        StringsR.string.settings_ocr_summary
                    } else {
                        StringsR.string.settings_ocr_unavailable
                    }
                ),
                icon = BentoIcons.TextSearch,
                enabled = state.phone != null && state.ocrAvailable
            )
        }
        SettingsNote(
            stringResource(
                if (state.ocrAvailable) {
                    StringsR.string.settings_ocr_explain
                } else {
                    StringsR.string.settings_ocr_unavailable_explain
                }
            )
        )
        if (state.failed) {
            Callout(
                Modifier.padding(horizontal = 16.dp),
                tone = CalloutTone.Danger,
                body = stringResource(StringsR.string.common_error_generic)
            )
        }
    }
}
