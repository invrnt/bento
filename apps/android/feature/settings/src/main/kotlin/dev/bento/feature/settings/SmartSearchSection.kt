package dev.bento.feature.settings

import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SmartSearchStatusResponse
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoDialog
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Ajustes › Búsqueda › Buscar por significado: the switch, the download progress and its actions. */
@Composable
fun SmartSearchSection(state: SmartSearchUiState, actions: SmartSearchActions) {
    val phase = state.phase
    if (phase == SmartSearchPhase.Unknown) return
    val status = state.status ?: return
    val locked = status.locked
    SettingsGroup {
        SwitchRow(
            stringResource(StringsR.string.settings_smart_search),
            checked = phase.on,
            onCheckedChange = actions.onToggle,
            summary = smartSearchSummary(phase, status),
            icon = BentoIcons.Sparkles,
            enabled = phase != SmartSearchPhase.Unsupported && !locked && !state.busy
        )
        if (showsProgress(phase)) {
            ProgressBar(
                progressOf(phase, status),
                Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
                label = stringResource(StringsR.string.settings_smart_search)
            )
        }
        SmartSearchButtons(phase, state.busy, actions)
    }
    SettingsNote(
        stringResource(
            when {
                locked -> StringsR.string.settings_smart_search_locked
                phase == SmartSearchPhase.Unsupported -> StringsR.string.settings_smart_search_unsupported
                else -> StringsR.string.settings_smart_search_explain
            }
        )
    )
    if (state.failed) {
        Callout(
            Modifier.padding(horizontal = 16.dp),
            tone = CalloutTone.Danger,
            body = stringResource(StringsR.string.settings_smart_search_failed)
        )
    }
    if (state.confirmActivate) {
        BentoSheet(
            onDismissRequest = actions.onDismissActivate,
            title = stringResource(StringsR.string.settings_smart_search_activate_title)
        ) {
            SmartSearchActivateBody(status, state.metered, actions)
        }
    }
    if (state.confirmRemove) {
        BentoDialog(
            title = stringResource(StringsR.string.settings_smart_search_remove_title),
            consequence = stringResource(
                StringsR.string.settings_smart_search_remove_body,
                bytes(status.model.sizeBytes)
            ),
            confirmLabel = stringResource(StringsR.string.settings_smart_search_remove_confirm),
            onConfirm = actions.onConfirmRemove,
            onDismissRequest = actions.onDismissRemove
        )
    }
}

/** The activation sheet: size, host, license, mobile data and free space, then "Descargar y activar". */
@Composable
fun SmartSearchActivateBody(status: SmartSearchStatusResponse, metered: Boolean, actions: SmartSearchActions) {
    val c = BentoTheme.colors
    val required = smartSearchRequiredBytes(status)
    val enoughSpace = status.freeBytes >= required
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Text(
            stringResource(
                StringsR.string.settings_smart_search_activate_body,
                bytes(status.model.sizeBytes),
                status.model.downloadHost
            ),
            color = c.ink,
            style = BentoTheme.typography.body
        )
        Text(
            stringResource(StringsR.string.settings_smart_search_activate_desktop),
            color = c.inkMuted,
            style = BentoTheme.typography.body
        )
        Text(
            stringResource(
                StringsR.string.settings_smart_search_activate_license,
                status.model.displayName,
                status.model.licenseSpdx
            ),
            color = c.inkMuted,
            style = BentoTheme.typography.caption
        )
        if (metered) {
            Callout(
                tone = CalloutTone.Warning,
                body = stringResource(StringsR.string.settings_smart_search_activate_metered)
            )
        }
        if (!enoughSpace) {
            Callout(
                tone = CalloutTone.Danger,
                body = stringResource(
                    StringsR.string.settings_smart_search_activate_space,
                    bytes(required),
                    bytes(status.freeBytes)
                )
            )
        }
        BentoButton(
            stringResource(StringsR.string.settings_smart_search_activate_confirm),
            actions.onConfirmActivate,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary,
            enabled = enoughSpace
        )
        BentoButton(
            stringResource(StringsR.string.common_action_cancel),
            actions.onDismissActivate,
            Modifier.fillMaxWidth()
        )
    }
}

@Composable
private fun SmartSearchButtons(phase: SmartSearchPhase, busy: Boolean, actions: SmartSearchActions) {
    val buttons: List<Pair<Int, () -> Unit>> = when (phase) {
        SmartSearchPhase.Downloading -> listOf(StringsR.string.settings_smart_search_pause to actions.onPause)
        SmartSearchPhase.Waiting -> listOf(StringsR.string.common_action_retry to actions.onRetry)
        SmartSearchPhase.Paused -> listOf(StringsR.string.settings_smart_search_resume to actions.onResume)
        SmartSearchPhase.Error -> listOf(StringsR.string.common_action_retry to actions.onRetry)
        else -> emptyList()
    }
    if (buttons.isEmpty()) return
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        buttons.forEach { (label, onClick) -> BentoButton(stringResource(label), onClick, enabled = !busy) }
        BentoButton(stringResource(StringsR.string.common_action_cancel), actions.onCancel, enabled = !busy)
    }
}

@Composable
private fun smartSearchSummary(phase: SmartSearchPhase, status: SmartSearchStatusResponse): String {
    val done = bytes(status.download.bytesDone)
    val total = bytes(status.download.bytesTotal.takeIf { it > 0 } ?: status.model.sizeBytes)
    return when (phase) {
        SmartSearchPhase.Downloading -> stringResource(
            StringsR.string.settings_smart_search_downloading,
            done,
            total
        )

        SmartSearchPhase.Waiting -> stringResource(StringsR.string.settings_smart_search_waiting)

        SmartSearchPhase.Paused -> stringResource(StringsR.string.settings_smart_search_paused, done, total)

        SmartSearchPhase.Verifying -> stringResource(StringsR.string.settings_smart_search_verifying)

        SmartSearchPhase.Preparing -> stringResource(StringsR.string.settings_smart_search_preparing)

        SmartSearchPhase.Ready -> stringResource(
            StringsR.string.settings_smart_search_ready,
            bytes(status.model.sizeBytes)
        )

        SmartSearchPhase.Error -> stringResource(
            when (status.errorCode) {
                "checksum" -> StringsR.string.settings_smart_search_error_checksum
                "space" -> StringsR.string.settings_smart_search_error_space
                "runtime" -> StringsR.string.settings_smart_search_error_runtime
                else -> StringsR.string.settings_smart_search_error_download
            }
        )

        else -> stringResource(StringsR.string.settings_smart_search_summary)
    }
}

/** The bar under the switch while the model downloads or gets ready: a fraction, or indeterminate (null). */
private fun showsProgress(phase: SmartSearchPhase): Boolean = phase == SmartSearchPhase.Downloading ||
    phase == SmartSearchPhase.Paused || phase == SmartSearchPhase.Verifying || phase == SmartSearchPhase.Preparing

private fun progressOf(phase: SmartSearchPhase, status: SmartSearchStatusResponse): Float? {
    if (phase != SmartSearchPhase.Downloading && phase != SmartSearchPhase.Paused) return null
    val total = status.download.bytesTotal
    return if (total > 0) status.download.bytesDone.toFloat() / total else 0f
}

@Composable
private fun bytes(value: Long): String = Formatter.formatShortFileSize(LocalContext.current, value)
