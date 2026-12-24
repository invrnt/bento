package dev.bento.feature.settings

import android.net.Uri
import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.painter.BitmapPainter
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.Badge
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoDialog
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoSwitch
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.component.Thumbnail
import dev.bento.designsystem.component.bentoFocusRing
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.text.NumberFormat

/** "3.412" in the app's locale. */
@Composable
internal fun formatCount(count: Int): String {
    val locale = LocalConfiguration.current.locales[0]
    return remember(count, locale) { NumberFormat.getIntegerInstance(locale).format(count) }
}

@Composable
internal fun formatSize(bytes: Long): String = Formatter.formatShortFileSize(LocalContext.current, bytes)

/**
 * "Elige qué respaldar" (docs/design/photo-backup.md §1), shared by the setup step and Ajustes › Respaldo ›
 * Carpetas: RECOMENDADO (camera, preselected), OTRAS CARPETAS (all off, long tail behind "Ver todas"), Incluir videos
 * and Solo con Wi-Fi, a live summary and the primary `Respaldar N elementos`.
 */
@Composable
fun BackupChooserContent(
    state: BackupUiState,
    actions: BackupActions,
    onBack: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val draft = state.chooser ?: return
    val sections = BackupChooser.sections(state.buckets, draft)
    val summary = BackupChooser.summary(state.buckets, draft)
    val wifiOnly = state.settings?.wifiOnly ?: true
    SettingsPage(
        stringResource(StringsR.string.backup_choose_title),
        onBack = onBack,
        modifier = modifier,
        bottomBar = { ChooserFooter(state, summary, wifiOnly, actions) }
    ) {
        if (state.access ==
            MediaAccess.Partial
        ) {
            PartialCard(state.visibleCount, actions, Modifier.padding(horizontal = 16.dp))
        }
        if (sections.recommended.isNotEmpty()) {
            SettingsGroup(title = stringResource(StringsR.string.backup_choose_recommended)) {
                sections.recommended.forEach { row ->
                    FolderChoiceRow(row, draft.choice(row), actions, enabled = !state.saving)
                    FolderDestination(row, actions)
                }
            }
        }
        if (sections.others.isNotEmpty()) {
            SettingsGroup(title = stringResource(StringsR.string.backup_choose_others)) {
                sections.others.forEach { row ->
                    FolderChoiceRow(row, draft.choice(row), actions, enabled = !state.saving)
                    FolderDestination(row, actions)
                }
                if (sections.hidden > 0) {
                    Box(Modifier.fillMaxWidth().padding(horizontal = 8.dp), contentAlignment = Alignment.CenterEnd) {
                        BentoButton(
                            stringResource(StringsR.string.backup_choose_see_all, sections.hidden),
                            actions.onChooserExpand,
                            variant = BentoButtonVariant.Ghost
                        )
                    }
                }
            }
        }
        SettingsGroup {
            SwitchRow(
                stringResource(StringsR.string.backup_choose_include_videos),
                checked = state.policy?.includeVideos ?: true,
                onCheckedChange = actions.onIncludeVideos,
                icon = BentoIcons.Film
            )
            SwitchRow(
                stringResource(StringsR.string.backup_policy_wifi),
                checked = wifiOnly,
                onCheckedChange = actions.onWifiOnly,
                icon = BentoIcons.Wifi
            )
        }
        SettingsNote(stringResource(StringsR.string.backup_choose_one_way))
    }
    state.row(state.confirmOff)?.let { row ->
        BentoDialog(
            title = stringResource(StringsR.string.backup_folder_off_title, row.name),
            consequence = stringResource(StringsR.string.backup_folder_off_confirm),
            confirmLabel = stringResource(StringsR.string.backup_folder_off_action),
            onConfirm = actions.onConfirmFolderOff,
            onDismissRequest = actions.onCancelFolderOff,
            icon = BentoIcons.CloudOff
        )
    }
    state.row(state.askSince)?.let { row ->
        BentoSheet(
            onDismissRequest = actions.onDismissSince,
            title = stringResource(StringsR.string.backup_choose_since_title, row.name)
        ) {
            SinceSheetBody(row, actions)
        }
    }
}

/** Summary (polite live region) and the primary button, pinned under the list. */
@Composable
private fun ChooserFooter(state: BackupUiState, summary: ChooserSummary, wifiOnly: Boolean, actions: BackupActions) {
    val c = BentoTheme.colors
    val count = formatCount(summary.count)
    val size = formatSize(summary.bytes)
    Column(Modifier.fillMaxWidth().semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }) {
        Text(
            pluralStringResource(StringsR.plurals.backup_choose_summary, summary.count, count, size),
            color = c.ink,
            style = BentoTheme.typography.bodyStrong
        )
        if (wifiOnly && !state.unmetered && summary.folders > 0) {
            Text(
                stringResource(StringsR.string.backup_choose_summary_wifi),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
    }
    if (state.failed) Callout(tone = CalloutTone.Danger, body = stringResource(StringsR.string.common_error_generic))
    val label = when {
        summary.count > 0 -> pluralStringResource(StringsR.plurals.backup_choose_primary, summary.count, count)
        summary.folders > 0 -> stringResource(StringsR.string.backup_setup_start)
        else -> stringResource(StringsR.string.common_action_save)
    }
    // Turning everything off is a change to save; an empty choice with nothing to change has nothing to do.
    BentoButton(
        label,
        actions.onChooserApply,
        Modifier.fillMaxWidth(),
        variant = BentoButtonVariant.Primary,
        size = BentoButtonSize.Large,
        leadingIcon = BentoIcons.CloudUpload,
        loading = state.saving,
        enabled = summary.folders > 0 || state.chooserChanged
    )
}

/**
 * One folder: 4-thumbnail compartment, name, "count · size", hint, switch (the whole row toggles), and the overflow
 * for the start point. TalkBack reads "name, N elementos, size" then the hint; the switch state comes from the row.
 */
@Composable
internal fun FolderChoiceRow(row: BucketRow, choice: FolderChoice, actions: BackupActions, enabled: Boolean) {
    val c = BentoTheme.colors
    val countText = pluralStringResource(StringsR.plurals.backup_choose_row_count, row.count, formatCount(row.count))
    val size = formatSize(row.sizeBytes)
    val hint = folderHint(row)
    val fromToday = choice.on && choice.since == BackupSince.NewFromToday
    val sinceText = if (fromToday) stringResource(StringsR.string.backup_choose_since_new) else null
    val newBadge = if (row.isNew) stringResource(StringsR.string.backup_choose_new_badge) else null
    val label = listOfNotNull(
        stringResource(StringsR.string.backup_choose_row_a11y, row.name, countText, size),
        newBadge,
        sinceText,
        hint
    ).joinToString(". ")
    val interaction = remember { MutableInteractionSource() }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier
                .weight(1f)
                .heightIn(min = 72.dp)
                .toggleable(choice.on, interaction, ripple(), enabled, Role.Switch) { actions.onChooserToggle(row, it) }
                .bentoFocusRing(interaction, RectangleShape)
                .semantics(mergeDescendants = true) { contentDescription = label }
                .padding(start = 16.dp, end = if (row.placeholder) 16.dp else 4.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            ThumbnailStrip(row.thumbnails)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        row.name,
                        color = c.ink,
                        style = BentoTheme.typography.body,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    if (newBadge != null) Badge(newBadge)
                }
                if (!(row.kind == BucketKind.Camera && row.count == 0)) {
                    Text(
                        stringResource(StringsR.string.backup_choose_row_stats, formatCount(row.count), size),
                        color = c.inkMuted,
                        style = BentoTheme.typography.metadata.copy(fontFeatureSettings = "tnum")
                    )
                }
                listOfNotNull(sinceText, hint).forEach {
                    Text(it, color = c.inkMuted, style = BentoTheme.typography.metadata)
                }
            }
            BentoSwitch(checked = choice.on, onCheckedChange = null, enabled = enabled)
        }
        if (!row.placeholder) SinceMenu(row, choice, actions, enabled)
    }
}

/** "Guardar en: Mi espacio ▾" of a folder that is backed up; nothing without shared spaces. */
@Composable
private fun FolderDestination(row: BucketRow, actions: BackupActions) {
    val folder = row.destination ?: return
    val slot = LocalSpaceSlots.current.backupDestination ?: return
    slot(
        folder,
        { spaceId, everything -> actions.onDestination(row, spaceId, everything) },
        { actions.onReloadDestination(row) }
    )
}

@Composable
private fun folderHint(row: BucketRow): String? = when {
    row.kind == BucketKind.Camera && row.count == 0 -> stringResource(StringsR.string.backup_choose_camera_empty)
    row.kind == BucketKind.Camera -> stringResource(StringsR.string.backup_choose_camera_body)
    row.kind == BucketKind.Messaging -> stringResource(StringsR.string.backup_choose_messaging_hint)
    else -> null
}

@Composable
private fun SinceMenu(row: BucketRow, choice: FolderChoice, actions: BackupActions, enabled: Boolean) {
    val c = BentoTheme.colors
    var open by rememberSaveable(row.key) { mutableStateOf(false) }
    Box(Modifier.padding(end = 4.dp)) {
        BentoIconButton(
            BentoIcons.EllipsisVertical,
            stringResource(StringsR.string.backup_choose_more, row.name),
            { open = true },
            enabled = enabled
        )
        DropdownMenu(expanded = open, onDismissRequest = {
            open = false
        }, shape = BentoShapes.lg, containerColor = c.raised) {
            BackupSince.entries.forEach { since ->
                val selected = choice.since == since
                DropdownMenuItem(
                    text = { Text(stringResource(since.label()), color = c.ink, style = BentoTheme.typography.body) },
                    leadingIcon = {
                        if (selected) BentoIcon(BentoIcons.Check, null, tint = c.accent) else Box(Modifier.size(24.dp))
                    },
                    onClick = {
                        open = false
                        actions.onChooserSince(row, since)
                    },
                    modifier = Modifier.heightIn(min = 48.dp).semantics { this.selected = selected }
                )
            }
        }
    }
}

private fun BackupSince.label(): Int = when (this) {
    BackupSince.All -> StringsR.string.backup_choose_since_all
    BackupSince.NewFromToday -> StringsR.string.backup_choose_since_new
}

/** Asked when turning on a non-camera folder with more than 500 items. */
@Composable
internal fun SinceSheetBody(row: BucketRow, actions: BackupActions) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Text(
            stringResource(StringsR.string.backup_choose_since_body, formatCount(row.count)),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body
        )
        BentoButton(
            stringResource(StringsR.string.backup_choose_since_new),
            { actions.onAnswerSince(BackupSince.NewFromToday) },
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary
        )
        BentoButton(
            stringResource(StringsR.string.backup_choose_since_all),
            { actions.onAnswerSince(BackupSince.All) },
            Modifier.fillMaxWidth()
        )
    }
}

/** The folder's newest items as a 2 × 2 compartment (system thumbnails, never the originals). */
@Composable
internal fun ThumbnailStrip(uris: List<Uri>) {
    val c = BentoTheme.colors
    Column(
        Modifier.size(52.dp).clip(BentoShapes.md).background(c.sunken),
        verticalArrangement = Arrangement.spacedBy(2.dp)
    ) {
        repeat(2) { r ->
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                repeat(2) { col -> FolderThumb(uris.getOrNull(r * 2 + col)) }
            }
        }
    }
}

@Composable
private fun FolderThumb(uri: Uri?) {
    val context = LocalContext.current
    val px = with(LocalDensity.current) { 26.dp.roundToPx() }
    val bitmap by produceState<android.graphics.Bitmap?>(null, uri) {
        value =
            uri?.let {
                kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                    CameraRoll.thumbnail(context, it, px)
                }
            }
    }
    Thumbnail(
        painter = bitmap?.let {
            BitmapPainter(it.asImageBitmap())
        },
        contentDescription = null,
        modifier = Modifier.size(25.dp)
    )
}
