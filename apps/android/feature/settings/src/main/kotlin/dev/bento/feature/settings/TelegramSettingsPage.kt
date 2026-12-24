package dev.bento.feature.settings

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

// Telegram -----------------------------------------------------------------------------------------------------

@Composable
fun TelegramPage(navigation: SettingsNavigation, onBack: (() -> Unit)?) {
    SettingsPage(stringResource(StringsR.string.settings_section_telegram), onBack) {
        SettingsGroup(title = stringResource(StringsR.string.settings_inbox)) {
            ListRow(
                headline = stringResource(StringsR.string.settings_inbox_title),
                supporting = stringResource(StringsR.string.settings_inbox_body),
                leading = {
                    dev.bento.designsystem.component.BentoIcon(
                        BentoIcons.Inbox,
                        contentDescription = null,
                        tint = BentoTheme.colors.inkMuted
                    )
                }
            )
        }
        SettingsGroup {
            SettingsRow(
                stringResource(StringsR.string.settings_import_telegram),
                onClick = navigation.onImportTelegram,
                summary = stringResource(StringsR.string.settings_import_telegram_summary),
                icon = BentoIcons.Download
            )
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_send_telegram)) {
            ListRow(
                headline = stringResource(StringsR.string.common_action_send_telegram),
                supporting = stringResource(StringsR.string.settings_send_telegram_body),
                leading = {
                    dev.bento.designsystem.component.BentoIcon(
                        BentoIcons.Send,
                        contentDescription = null,
                        tint = BentoTheme.colors.inkMuted
                    )
                }
            )
        }
        SettingsNote(stringResource(StringsR.string.common_telegram_api_notice))
    }
}
