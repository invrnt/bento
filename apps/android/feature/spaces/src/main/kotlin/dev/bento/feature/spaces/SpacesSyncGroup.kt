package dev.bento.feature.spaces

import android.content.res.Resources
import android.text.format.DateUtils
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.api.generated.SyncSpaceStatusResponse
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.format.BentoFormat
import dev.bento.strings.R as StringsR
import java.time.OffsetDateTime
import java.time.format.DateTimeParseException

/** Ajustes › Avanzado: how each space is syncing. Renders nothing without shared spaces. */
@Composable
fun SpacesSyncGroup(viewModel: SpacesSyncViewModel = hiltViewModel()) {
    val spaces by viewModel.spaces.collectAsStateWithLifecycle()
    val state by viewModel.state.collectAsStateWithLifecycle()
    LifecycleStartEffect(viewModel) {
        viewModel.follow()
        onStopOrDispose { viewModel.rest() }
    }
    SpacesSyncContent(spaces, state)
}

@Composable
internal fun SpacesSyncContent(spaces: SpacesState, state: SpacesSyncState, now: Long = System.currentTimeMillis()) {
    val ready = spaces as? SpacesState.Ready ?: return
    if (ready.shared.none { !it.hasEnded }) return
    if (state.unreadable && state.statuses.isEmpty()) {
        Callout(
            Modifier.padding(horizontal = 16.dp),
            CalloutTone.Warning,
            body = stringResource(StringsR.string.spaces_sync_unreadable)
        )
        return
    }
    // One the list does not know yet has no name to show.
    val rows = state.statuses.mapNotNull { status ->
        ready.find(status.spaceId)?.takeUnless { it.hasEnded }?.let { it to status }
    }
    if (rows.isEmpty()) return
    val resources = LocalResources.current
    SettingsGroup(title = stringResource(StringsR.string.spaces_sync_title)) {
        rows.forEach { (space, status) ->
            ListRow(
                headline = space.displayName(),
                supporting = syncText(resources, status, now),
                supportingMaxLines = Int.MAX_VALUE,
                leading = { SpaceTile(space.label()) }
            )
        }
    }
}

/** "Al día · 3 cambios por enviar", and below "Última sincronización: hace 5 min". */
internal fun syncText(resources: Resources, status: SyncSpaceStatusResponse, now: Long): String {
    val pending = status.pendingOps.toInt()
    val line = listOfNotNull(
        syncStateText(resources, status),
        if (pending > 0) BentoFormat.plural(resources, StringsR.plurals.spaces_sync_pending, pending) else null
    ).joinToString(" · ")
    return "$line\n${lastSyncText(resources, status.lastPullAt, now)}"
}

private fun syncStateText(resources: Resources, status: SyncSpaceStatusResponse): String {
    val progress = status.bootstrap
    // The engine keeps the progress while it is offline, paused or failing: then that is what there is to say.
    if (status.state == "bootstrapping" && progress != null && progress.total > 0) {
        return resources.getString(
            StringsR.string.spaces_sync_bootstrapping_progress,
            BentoFormat.count(resources, progress.done),
            BentoFormat.count(resources, progress.total)
        )
    }
    return resources.getString(
        when (status.state) {
            "idle" -> StringsR.string.spaces_sync_idle
            "syncing" -> StringsR.string.spaces_sync_syncing
            "bootstrapping" -> StringsR.string.spaces_sync_bootstrapping
            "offline" -> StringsR.string.spaces_sync_offline
            "paused" -> StringsR.string.spaces_sync_paused
            "waiting" -> StringsR.string.spaces_sync_waiting
            "error" -> StringsR.string.spaces_sync_error
            else -> StringsR.string.spaces_sync_off
        }
    )
}

private fun lastSyncText(resources: Resources, lastPullAt: String?, now: Long): String {
    val at = lastPullAt?.let(::epochMs) ?: return resources.getString(StringsR.string.spaces_sync_never)
    val ago = if (now - at < DateUtils.MINUTE_IN_MILLIS) {
        resources.getString(StringsR.string.spaces_sync_last_now)
    } else {
        DateUtils.getRelativeTimeSpanString(at, now, DateUtils.MINUTE_IN_MILLIS).toString().lowercase()
    }
    return resources.getString(StringsR.string.spaces_sync_last, ago)
}

private fun epochMs(instant: String): Long? = try {
    OffsetDateTime.parse(instant).toInstant().toEpochMilli()
} catch (_: DateTimeParseException) {
    null
}
