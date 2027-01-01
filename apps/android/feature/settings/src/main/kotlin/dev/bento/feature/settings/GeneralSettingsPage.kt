package dev.bento.feature.settings

import android.os.Build
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.SegmentOption
import dev.bento.designsystem.component.SegmentedButtons
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

@Composable
fun GeneralPage(state: SettingsUiState, actions: SettingsActions, onBack: (() -> Unit)?) {
    val prefs = state.prefs
    SettingsPage(stringResource(StringsR.string.settings_section_general), onBack) {
        SettingsGroup(title = stringResource(StringsR.string.settings_theme)) {
            SegmentedButtons(
                options = listOf(
                    SegmentOption(ThemeChoice.System, stringResource(StringsR.string.settings_theme_system)),
                    SegmentOption(ThemeChoice.Light, stringResource(StringsR.string.settings_theme_light)),
                    SegmentOption(ThemeChoice.Dark, stringResource(StringsR.string.settings_theme_dark))
                ),
                selected = prefs.theme,
                onSelect = actions.onTheme,
                modifier = Modifier.fillMaxWidth().padding(12.dp)
            )
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_language)) {
            LanguageChoice(prefs.language, actions)
        }
        SettingsGroup(title = stringResource(StringsR.string.settings_photos)) {
            SwitchRow(
                stringResource(StringsR.string.settings_memories),
                checked = state.memoriesEnabled,
                onCheckedChange = actions.onMemories,
                summary = stringResource(StringsR.string.settings_memories_summary),
                icon = BentoIcons.History
            )
        }
        state.publicLinks?.let { links -> PublicLinksGroup(links, actions.onDeletePublicLink) }
        LockGroup(state, actions)
        SettingsNote(stringResource(StringsR.string.settings_lock_background_note))
    }
}

/** Android 13+ opens the system per-app language page; older versions pick in-app. */
@Composable
private fun LanguageChoice(language: String, actions: SettingsActions) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        SettingsRow(
            stringResource(StringsR.string.settings_language),
            onClick = actions.onSystemLanguage,
            summary = stringResource(StringsR.string.settings_language_system_summary),
            icon = BentoIcons.Languages
        )
    } else {
        SegmentedButtons(
            options = listOf(
                SegmentOption("", stringResource(StringsR.string.settings_language_system)),
                SegmentOption("es", "Español"),
                SegmentOption("en", "English")
            ),
            selected = language,
            onSelect = actions.onLanguage,
            modifier = Modifier.fillMaxWidth().padding(12.dp)
        )
    }
}

@Composable
private fun LockGroup(state: SettingsUiState, actions: SettingsActions) {
    val prefs = state.prefs
    SettingsGroup(title = stringResource(StringsR.string.settings_lock)) {
        SwitchRow(
            stringResource(StringsR.string.settings_lock),
            checked = prefs.lockEnabled,
            onCheckedChange = actions.onLock,
            summary = stringResource(lockSummary(state.lockAvailable)),
            icon = BentoIcons.Fingerprint,
            enabled = lockSwitchEnabled(state.lockAvailable, prefs.lockEnabled)
        )
        if (prefs.lockEnabled) LockTimeoutPicker(prefs.lockTimeout, actions.onLockTimeout)
        SwitchRow(
            stringResource(StringsR.string.settings_hide_recents),
            checked = RecentsPrivacy.shouldHide(prefs),
            onCheckedChange = actions.onHideRecents,
            summary = stringResource(StringsR.string.settings_hide_recents_summary),
            icon = BentoIcons.EyeOff,
            enabled = prefs.lockEnabled
        )
    }
}

@Composable
private fun LockTimeoutPicker(timeout: LockTimeout, onTimeout: (LockTimeout) -> Unit) {
    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            stringResource(StringsR.string.settings_lock_after),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.label
        )
        SegmentedButtons(
            options = listOf(
                SegmentOption(LockTimeout.Immediately, stringResource(StringsR.string.settings_lock_immediately)),
                SegmentOption(LockTimeout.OneMinute, stringResource(StringsR.string.settings_lock_1min)),
                SegmentOption(LockTimeout.FiveMinutes, stringResource(StringsR.string.settings_lock_5min)),
                SegmentOption(LockTimeout.FifteenMinutes, stringResource(StringsR.string.settings_lock_15min))
            ),
            selected = timeout,
            onSelect = onTimeout,
            modifier = Modifier.fillMaxWidth()
        )
    }
}
