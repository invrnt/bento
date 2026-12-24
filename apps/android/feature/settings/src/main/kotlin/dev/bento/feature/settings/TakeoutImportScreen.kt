package dev.bento.feature.settings

import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Everything the Takeout screen can do; defaults are no-ops for previews and screenshots. */
data class TakeoutActions(
    val onPick: () -> Unit = {},
    val onOpenTakeout: () -> Unit = {},
    val onStart: () -> Unit = {},
    val onChooseOther: () -> Unit = {},
    val onPause: () -> Unit = {},
    val onResume: () -> Unit = {},
    val onRetryFailed: () -> Unit = {},
    val onCancel: () -> Unit = {},
    val onFinish: () -> Unit = {},
    val onRetryLoad: () -> Unit = {}
)

/** Zip MIME types the picker offers (`application/zip`; some providers label Takeout zips with the legacy type). */
internal val TAKEOUT_MIME_TYPES = arrayOf("application/zip", "application/x-zip-compressed")
private const val TAKEOUT_URL = "https://takeout.google.com"

/**
 * Ajustes › Respaldo › Importar desde Google Fotos (design/takeout-import.md, "Surfaces"): the system picker
 * (ACTION_OPEN_DOCUMENT, several zips), the preview, then progress with pause/resume/cancel.
 */
@Composable
fun TakeoutImportScreen(
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: TakeoutImportViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        viewModel.onPicked(uris.map { it.toString() })
    }
    val actions = TakeoutActions(
        onPick = { picker.launch(TAKEOUT_MIME_TYPES) },
        onOpenTakeout = {
            context.startActivity(
                Intent(Intent.ACTION_VIEW, TAKEOUT_URL.toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        },
        onStart = viewModel::start,
        onChooseOther = viewModel::chooseOther,
        onPause = viewModel::pause,
        onResume = viewModel::resume,
        onRetryFailed = viewModel::retryFailed,
        onCancel = viewModel::cancel,
        onFinish = viewModel::finish,
        onRetryLoad = viewModel::load
    )
    TakeoutImportContent(state, actions, onBack, modifier)
}

@Composable
fun TakeoutImportContent(
    state: TakeoutUiState,
    actions: TakeoutActions,
    onBack: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    SettingsPage(stringResource(StringsR.string.takeout_title), onBack, modifier) {
        val progress = state.progress
        val preview = state.preview
        when {
            state.loading -> LoadingState(Modifier.padding(32.dp))

            progress != null -> TakeoutProgressBody(progress, state, actions)

            state.checking -> LoadingState(
                Modifier.padding(32.dp),
                label = stringResource(StringsR.string.takeout_checking)
            )

            preview != null -> TakeoutPreviewBody(preview, state, actions)

            state.error == TakeoutError.Network && state.files.isEmpty() -> ErrorState(
                body = stringResource(StringsR.string.takeout_error_network),
                modifier = Modifier.padding(16.dp),
                onRetry = actions.onRetryLoad
            )

            else -> TakeoutIntroBody(state, actions)
        }
    }
}

@Composable
private fun ColumnScope.TakeoutIntroBody(state: TakeoutUiState, actions: TakeoutActions) {
    val c = BentoTheme.colors
    Text(
        stringResource(StringsR.string.takeout_description),
        color = c.inkMuted,
        style = BentoTheme.typography.body,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)
    )
    SettingsGroup(title = stringResource(StringsR.string.takeout_how_title)) {
        HowStep(1, stringResource(StringsR.string.takeout_how_open))
        HowStep(2, stringResource(StringsR.string.takeout_how_choose))
        HowStep(3, stringResource(StringsR.string.takeout_how_download))
    }
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        state.error?.let { TakeoutErrorCallout(it) }
        BentoButton(
            stringResource(StringsR.string.takeout_pick),
            actions.onPick,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary,
            size = BentoButtonSize.Large,
            leadingIcon = BentoIcons.FileArchive
        )
        BentoButton(
            stringResource(StringsR.string.takeout_open_takeout),
            actions.onOpenTakeout,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Ghost,
            trailingIcon = BentoIcons.ExternalLink
        )
    }
}

@Composable
private fun HowStep(number: Int, text: String) {
    val c = BentoTheme.colors
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp).semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Text(
            formatCount(number),
            color = c.accent,
            style = BentoTheme.typography.sectionTitle,
            modifier = Modifier.widthIn(min = 16.dp)
        )
        Text(text, color = c.ink, style = BentoTheme.typography.body)
    }
}

@Composable
private fun ColumnScope.TakeoutPreviewBody(preview: TakeoutPreview, state: TakeoutUiState, actions: TakeoutActions) {
    val c = BentoTheme.colors
    Text(
        pluralStringResource(StringsR.plurals.takeout_files_chosen, state.files.size, state.files.size),
        color = c.inkMuted,
        style = BentoTheme.typography.metadata,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
    )
    if (preview.media == 0) {
        Callout(
            modifier = Modifier.padding(16.dp),
            tone = CalloutTone.Warning,
            body = stringResource(StringsR.string.takeout_preview_empty)
        )
    } else {
        SettingsGroup(title = stringResource(StringsR.string.takeout_preview_title)) {
            Metric(BentoIcons.Images, StringsR.string.takeout_preview_photos, formatCount(preview.photos))
            Metric(BentoIcons.Video, StringsR.string.takeout_preview_videos, formatCount(preview.videos))
            Metric(BentoIcons.SquareLibrary, StringsR.string.takeout_preview_albums, formatCount(preview.albums))
            Metric(BentoIcons.Heart, StringsR.string.takeout_preview_favorites, formatCount(preview.favorites))
            Metric(BentoIcons.MapPin, StringsR.string.takeout_preview_location, formatCount(preview.withLocation))
            Metric(
                BentoIcons.HardDrive,
                StringsR.string.takeout_preview_size,
                formatSize(preview.totalBytes)
            )
        }
        if (preview.skippedTrash > 0) {
            SettingsNote(
                pluralStringResource(
                    StringsR.plurals.takeout_preview_trash,
                    preview.skippedTrash,
                    formatCount(preview.skippedTrash)
                )
            )
        }
        SettingsNote(stringResource(StringsR.string.takeout_preview_note))
    }
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        state.error?.let { TakeoutErrorCallout(it) }
        if (preview.media > 0) {
            BentoButton(
                stringResource(StringsR.string.takeout_start),
                actions.onStart,
                Modifier.fillMaxWidth(),
                variant = BentoButtonVariant.Primary,
                size = BentoButtonSize.Large,
                leadingIcon = BentoIcons.ImagePlus,
                loading = state.busy
            )
        }
        BentoButton(
            stringResource(StringsR.string.takeout_choose_other),
            actions.onChooseOther,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Ghost,
            enabled = !state.busy
        )
    }
}

@Composable
private fun Metric(icon: ImageVector, label: Int, value: String) {
    val c = BentoTheme.colors
    ListRow(
        headline = stringResource(label),
        leading = { BentoIcon(icon, contentDescription = null, tint = c.inkMuted) },
        trailing = { Text(value, color = c.ink, style = BentoTheme.typography.label) }
    )
}

@Composable
private fun ColumnScope.TakeoutProgressBody(progress: TakeoutProgress, state: TakeoutUiState, actions: TakeoutActions) {
    val c = BentoTheme.colors
    val status = progress.status
    val (icon, tint) = when (status) {
        TakeoutStatus.Done -> BentoIcons.CircleCheck to c.successInk
        TakeoutStatus.Paused -> BentoIcons.CirclePause to c.warningInk
        TakeoutStatus.SourceMissing, TakeoutStatus.Failed -> BentoIcons.TriangleAlert to c.warningInk
        TakeoutStatus.Cancelled -> BentoIcons.CircleAlert to c.inkMuted
        TakeoutStatus.Planning, TakeoutStatus.Importing -> BentoIcons.ImagePlus to c.accent
    }
    Row(
        Modifier
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {
                liveRegion = LiveRegionMode.Polite
                heading()
            },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        BentoIcon(icon, contentDescription = null, tint = tint)
        Text(stringResource(statusText(status)), color = c.ink, style = BentoTheme.typography.sectionTitle)
    }
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        val done = formatCount(progress.settled)
        val total = formatCount(progress.total)
        ProgressBar(
            progress = if (status == TakeoutStatus.Planning) null else progress.fraction,
            label = stringResource(StringsR.string.takeout_progress_label, done, total)
        )
        Text(
            stringResource(StringsR.string.takeout_progress_count, done, total),
            color = c.inkMuted,
            style = BentoTheme.typography.metadata
        )
        val current = progress.currentName
        if (status.running && current != null) {
            Text(
                stringResource(StringsR.string.takeout_progress_current, current),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata,
                maxLines = 1
            )
        }
    }
    TakeoutSummary(progress)
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (status == TakeoutStatus.SourceMissing) {
            Callout(tone = CalloutTone.Warning, body = stringResource(StringsR.string.takeout_source_missing_body))
        }
        progress.stopError?.let { Callout(tone = CalloutTone.Warning, body = stringResource(errorText(it))) }
        state.error?.let { TakeoutErrorCallout(it) }
        TakeoutProgressButtons(status, state.busy, actions)
        if (progress.canRetryFailed) {
            BentoButton(
                pluralStringResource(
                    StringsR.plurals.takeout_retry_failed,
                    progress.failed,
                    formatCount(progress.failed)
                ),
                actions.onRetryFailed,
                Modifier.fillMaxWidth(),
                variant = BentoButtonVariant.Secondary,
                leadingIcon = BentoIcons.RotateCw,
                enabled = !state.busy
            )
        }
        if (!status.finished) {
            Text(
                stringResource(StringsR.string.takeout_cancel_hint),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
    }
}

@Composable
private fun TakeoutSummary(progress: TakeoutProgress) {
    val lines = buildList {
        if (progress.imported > 0) add(StringsR.plurals.takeout_summary_imported to progress.imported)
        if (progress.duplicates > 0) add(StringsR.plurals.takeout_summary_duplicates to progress.duplicates)
        if (progress.failed > 0) add(StringsR.plurals.takeout_summary_failed to progress.failed)
        if (progress.albums > 0) add(StringsR.plurals.takeout_summary_albums to progress.albums)
    }
    if (lines.isEmpty()) return
    SettingsGroup {
        lines.forEach { (plural, count) ->
            ListRow(headline = pluralStringResource(plural, count, formatCount(count)))
        }
    }
}

@Composable
private fun TakeoutProgressButtons(status: TakeoutStatus, busy: Boolean, actions: TakeoutActions) {
    val wide = Modifier.fillMaxWidth()
    when (status) {
        // Nothing to pause while the engine reads the zips: only cancel.
        TakeoutStatus.Planning -> Unit

        TakeoutStatus.Importing -> BentoButton(
            stringResource(StringsR.string.takeout_pause),
            actions.onPause,
            wide,
            leadingIcon = BentoIcons.Pause,
            loading = busy
        )

        TakeoutStatus.Paused -> BentoButton(
            stringResource(StringsR.string.common_action_resume),
            actions.onResume,
            wide,
            variant = BentoButtonVariant.Primary,
            leadingIcon = BentoIcons.Play,
            loading = busy
        )

        TakeoutStatus.SourceMissing -> BentoButton(
            stringResource(StringsR.string.common_action_retry),
            actions.onResume,
            wide,
            variant = BentoButtonVariant.Primary,
            leadingIcon = BentoIcons.RotateCw,
            loading = busy
        )

        TakeoutStatus.Done, TakeoutStatus.Cancelled, TakeoutStatus.Failed -> BentoButton(
            stringResource(StringsR.string.takeout_done),
            actions.onFinish,
            wide,
            variant = BentoButtonVariant.Primary,
            size = BentoButtonSize.Large
        )
    }
    if (!status.finished) {
        BentoButton(
            stringResource(StringsR.string.takeout_stop),
            actions.onCancel,
            wide,
            variant = BentoButtonVariant.Ghost,
            enabled = !busy
        )
    }
}

@Composable
private fun TakeoutErrorCallout(error: TakeoutError) {
    Callout(tone = CalloutTone.Danger, body = stringResource(errorText(error)), announce = BentoAnnounce.Polite)
}

internal fun statusText(status: TakeoutStatus): Int = when (status) {
    TakeoutStatus.Planning -> StringsR.string.takeout_status_planning
    TakeoutStatus.Importing -> StringsR.string.takeout_status_importing
    TakeoutStatus.Paused -> StringsR.string.takeout_status_paused
    TakeoutStatus.SourceMissing -> StringsR.string.takeout_status_source_missing
    TakeoutStatus.Done -> StringsR.string.takeout_status_done
    TakeoutStatus.Cancelled -> StringsR.string.takeout_status_cancelled
    TakeoutStatus.Failed -> StringsR.string.takeout_status_failed
}

internal fun errorText(error: TakeoutError): Int = when (error) {
    TakeoutError.NotATakeout -> StringsR.string.takeout_error_not_a_takeout
    TakeoutError.Unreadable -> StringsR.string.takeout_error_unreadable
    TakeoutError.NotFound -> StringsR.string.takeout_error_not_found
    TakeoutError.TooLarge -> StringsR.string.takeout_error_too_large
    TakeoutError.StorageFull -> StringsR.string.takeout_error_storage_full
    TakeoutError.AlreadyRunning -> StringsR.string.takeout_error_running
    TakeoutError.InvalidState -> StringsR.string.takeout_error_invalid_state
    TakeoutError.Network -> StringsR.string.takeout_error_network
    TakeoutError.Generic -> StringsR.string.common_error_generic
}
