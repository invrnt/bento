package dev.bento.feature.settings

import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.format.initialsOf
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

@Composable
fun SettingsHome(
    state: SettingsUiState,
    onBack: () -> Unit,
    onOpen: (SettingsSection) -> Unit,
    selected: SettingsPageKey?,
    spacesRow: @Composable () -> Unit = {}
) {
    SettingsPage(stringResource(StringsR.string.settings_title), onBack) {
        AccountCard(state)
        SettingsGroup {
            SectionRow(SettingsSection.General, onOpen, selected)
            SectionRow(SettingsSection.Backup, onOpen, selected)
            SectionRow(SettingsSection.Storage, onOpen, selected)
        }
        SettingsGroup {
            SectionRow(SettingsSection.Account, onOpen, selected)
            SectionRow(SettingsSection.Devices, onOpen, selected, devices = state.vault?.devicesCount?.toInt())
            SectionRow(SettingsSection.Search, onOpen, selected)
            SectionRow(SettingsSection.Telegram, onOpen, selected)
        }
        spacesRow()
        SettingsGroup {
            SectionRow(SettingsSection.Advanced, onOpen, selected)
            SectionRow(SettingsSection.About, onOpen, selected)
        }
    }
}

@Composable
private fun SectionRow(
    section: SettingsSection,
    onOpen: (SettingsSection) -> Unit,
    selected: SettingsPageKey?,
    devices: Int? = null
) {
    val (title, summary) = sectionTexts(section)
    val icon = sectionIcon(section)
    val isSelected = isSectionSelected(section, selected)
    Box(
        Modifier.clip(
            BentoShapes.md
        ).background(if (isSelected) BentoTheme.colors.accentSoft else androidx.compose.ui.graphics.Color.Transparent)
    ) {
        SettingsRow(
            stringResource(title),
            onClick = { onOpen(section) },
            summary = stringResource(summary),
            icon = icon,
            value = devicesBadge(devices)?.let { pluralStringResource(StringsR.plurals.common_count_devices, it, it) }
        )
    }
}

private fun sectionIcon(section: SettingsSection): ImageVector = when (section) {
    SettingsSection.General -> BentoIcons.SunMoon
    SettingsSection.Backup -> BentoIcons.CloudUpload
    SettingsSection.Storage -> BentoIcons.HardDrive
    SettingsSection.Account -> BentoIcons.Cloud
    SettingsSection.Devices -> BentoIcons.MonitorSmartphone
    SettingsSection.Search -> BentoIcons.Search
    SettingsSection.Telegram -> BentoIcons.Send
    SettingsSection.Advanced -> BentoIcons.Wrench
    SettingsSection.About -> BentoIcons.Info
}

/** Avatar initials, name and "1,2 TB en tu nube · 3 dispositivos". */
@Composable
private fun AccountCard(state: SettingsUiState) {
    val context = LocalContext.current
    val c = BentoTheme.colors
    val name = state.account?.displayName ?: stringResource(StringsR.string.settings_account_this_phone)
    val usage = state.vault?.let { vault ->
        val bytes = Formatter.formatShortFileSize(context, vault.usage.bytes)
        val devices = vault.devicesCount.toInt()
        stringResource(
            StringsR.string.settings_account_usage,
            bytes,
            pluralStringResource(StringsR.plurals.common_count_devices, devices, devices)
        )
    } ?: stringResource(accountUsageFallback(state.loading, state.signedIn))
    Row(
        Modifier.padding(horizontal = 16.dp).fillMaxWidth().clip(BentoShapes.lg).background(c.raised).padding(16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Box(Modifier.size(48.dp).clip(BentoShapes.full).background(c.accentSoft), contentAlignment = Alignment.Center) {
            Text(initialsOf(name, fallback = "B"), color = c.accentInk, style = BentoTheme.typography.bodyStrong)
        }
        Column(Modifier.weight(1f)) {
            Text(name, color = c.ink, style = BentoTheme.typography.sectionTitle)
            Text(usage, color = c.inkMuted, style = BentoTheme.typography.metadata)
        }
    }
}
