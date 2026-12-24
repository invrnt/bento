package dev.bento.feature.spaces

import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.app.NotificationManagerCompat
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.ApiProblem
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

/** The `Espacios` row of Ajustes; renders nothing while shared spaces are off. */
@Composable
fun SpacesSettingsRow(onOpen: () -> Unit, viewModel: SpacesViewModel = hiltViewModel()) {
    val visible by viewModel.visible.collectAsStateWithLifecycle()
    if (!visible) return
    SettingsGroup {
        SettingsRow(
            stringResource(StringsR.string.spaces_settings_title),
            onClick = onOpen,
            summary = stringResource(StringsR.string.spaces_settings_summary),
            icon = BentoIcons.Users
        )
    }
}

internal data class SpacesSettingsActions(
    val onRetry: () -> Unit = {},
    val onAskCancel: (SpaceJoinResponse?) -> Unit = {},
    val onCancel: () -> Unit = {},
    val onDismiss: (spaceId: String) -> Unit = {},
    val onAlerts: () -> Unit = {}
)

/** Ajustes › Espacios: each shared space opens Personas, plus create, the person's requests and the phone's alerts. */
@Composable
fun SpacesSettingsScreen(
    navigation: SpacesNavigation,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpacesSettingsViewModel = hiltViewModel()
) {
    val spaces by viewModel.spaces.collectAsStateWithLifecycle()
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    var alerts by remember { mutableStateOf(NotificationManagerCompat.from(context).areNotificationsEnabled()) }
    LifecycleResumeEffect(viewModel) {
        viewModel.refresh()
        alerts = NotificationManagerCompat.from(context).areNotificationsEnabled()
        onPauseOrDispose { }
    }
    val actions = SpacesSettingsActions(
        onRetry = viewModel::refresh,
        onAskCancel = viewModel::askCancel,
        onCancel = viewModel::cancelJoin,
        onDismiss = viewModel::dismiss,
        onAlerts = { openAlertSettings(context) }
    )
    SpacesSettingsContent(spaces, state, alerts, navigation, actions, onBack, modifier)
    state.cancelling?.let { join ->
        CancelJoinDialog(
            space = join.space.name,
            busy = state.busy,
            problem = state.problem,
            onConfirm = actions.onCancel,
            onDismiss = { actions.onAskCancel(null) }
        )
    }
}

private fun openAlertSettings(context: Context) {
    val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { context.startActivity(intent) }
}

@Composable
internal fun SpacesSettingsContent(
    spaces: SpacesState,
    state: SpacesSettingsState,
    alerts: Boolean,
    navigation: SpacesNavigation,
    actions: SpacesSettingsActions,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(stringResource(StringsR.string.spaces_settings_title), onBack, modifier) {
    when (spaces) {
        SpacesState.Unknown -> if (state.unreadable) {
            ErrorState(SpaceProblem(ApiProblem.ENGINE).text(""), Modifier.padding(16.dp), onRetry = actions.onRetry)
        } else {
            LoadingState()
        }

        // Only a notification from before they were turned off leads here.
        SpacesState.Disabled -> EmptyState(
            title = stringResource(StringsR.string.spaces_settings_off),
            body = stringResource(StringsR.string.spaces_settings_off_body),
            icon = BentoIcons.Users
        )

        is SpacesState.Ready -> {
            Notices(state)
            SpacesList(spaces, navigation)
            Joins(spaces, state, actions)
            Ended(spaces.shared.filter { it.hasEnded }, state, actions)
            Alerts(alerts, actions.onAlerts)
            SettingsNote(stringResource(StringsR.string.spaces_settings_privacy))
        }
    }
}

@Composable
private fun Notices(state: SpacesSettingsState) {
    val modifier = Modifier.padding(horizontal = 16.dp)
    state.late?.let {
        Callout(
            modifier,
            CalloutTone.Info,
            body = stringResource(StringsR.string.spaces_join_cancel_late, it),
            announce = BentoAnnounce.Assertive
        )
    }
    if (state.dismissFailed) {
        Callout(
            modifier,
            CalloutTone.Danger,
            body = stringResource(StringsR.string.spaces_settings_dismiss_failed),
            announce = BentoAnnounce.Assertive
        )
    }
}

@Composable
private fun SpacesList(ready: SpacesState.Ready, navigation: SpacesNavigation) {
    val spaces = ready.shared.filterNot { it.hasEnded }
    // Requests under way take up a place too.
    val full = !ready.canCreate && spaces.size + ready.pendingJoins.size >= ready.limit
    if (spaces.isEmpty() && ready.pendingJoins.isEmpty()) {
        EmptyState(
            title = stringResource(StringsR.string.spaces_settings_empty),
            body = stringResource(StringsR.string.spaces_settings_empty_body),
            modifier = Modifier.padding(horizontal = 16.dp),
            icon = BentoIcons.Users,
            compact = true
        ) {
            BentoButton(
                stringResource(StringsR.string.spaces_create_submit),
                navigation.create,
                variant = BentoButtonVariant.Primary,
                enabled = ready.canCreate
            )
        }
    } else {
        val title = stringResource(StringsR.string.spaces_settings_list).takeIf { spaces.isNotEmpty() }
        SettingsGroup(title = title) {
            spaces.forEach { space -> SpaceRow(space, selected = false) { navigation.people(space.id) } }
            SettingsRow(
                stringResource(StringsR.string.spaces_sheet_create),
                navigation.create,
                icon = BentoIcons.Plus,
                showChevron = false,
                enabled = ready.canCreate
            )
        }
    }
    when {
        full -> SettingsNote(pluralCountResource(StringsR.plurals.spaces_create_limit, ready.limit))
        !ready.canCreate -> SettingsNote(stringResource(StringsR.string.spaces_create_not_ready))
    }
}

/** Requests under way, and the ones that ended without the space in the last day unless something replaced them. */
@Composable
private fun Joins(ready: SpacesState.Ready, state: SpacesSettingsState, actions: SpacesSettingsActions) {
    val pending = ready.pendingJoins
    val replaced = pending.map { it.spaceId } + ready.shared.filterNot { it.hasEnded }.map { it.id }
    val failed = ready.joins.filter { it.hasFailed && it.spaceId !in replaced }
    if (pending.isEmpty() && failed.isEmpty()) return
    SettingsGroup(title = stringResource(StringsR.string.spaces_settings_joins)) {
        pending.forEach { PendingJoin(it, state, actions) }
        failed.forEach { FailedJoin(it) }
    }
}

@Composable
private fun JoinRow(join: SpaceJoinResponse, supporting: String) = ListRow(
    headline = join.space.name,
    supporting = supporting,
    supportingMaxLines = Int.MAX_VALUE,
    leading = { SpaceTile(SpaceLabel(join.spaceId, join.space.name, join.space.color)) }
)

@Composable
private fun PendingJoin(join: SpaceJoinResponse, state: SpacesSettingsState, actions: SpacesSettingsActions) {
    JoinRow(join, join.stateText())
    val waiting = join.state == JoinStates.WAITING
    if (!waiting && !join.awaitsReadmission) return
    val cancel = stringResource(StringsR.string.spaces_settings_join_cancel, join.space.name)
    Column(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        JoinEmojis(join)
        // Once they are let in it cannot be cancelled: the way out is leaving, from Personas.
        if (waiting) {
            BentoButton(
                stringResource(StringsR.string.spaces_join_cancel),
                { actions.onAskCancel(join) },
                Modifier.semantics { contentDescription = cancel },
                variant = BentoButtonVariant.DangerGhost,
                size = BentoButtonSize.Small,
                enabled = !state.busy
            )
        }
    }
}

@Composable
private fun FailedJoin(join: SpaceJoinResponse) {
    JoinRow(join, join.failureText())
    if (join.mayBeShutOut) {
        BodyText(
            stringResource(StringsR.string.spaces_ban_join_ended),
            Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp)
        )
    }
}

@Composable
private fun Ended(ended: List<SpaceResponse>, state: SpacesSettingsState, actions: SpacesSettingsActions) {
    if (ended.isEmpty()) return
    SettingsGroup(title = stringResource(StringsR.string.spaces_settings_ended)) {
        ended.forEach { space ->
            ListRow(
                headline = space.displayName(),
                supporting = space.endedText(),
                supportingMaxLines = Int.MAX_VALUE,
                leading = { SpaceTile(space.label()) },
                trailing = {
                    BentoButton(
                        stringResource(StringsR.string.spaces_ended_ok),
                        { actions.onDismiss(space.id) },
                        size = BentoButtonSize.Small,
                        loading = space.id in state.dismissing
                    )
                }
            )
        }
    }
}

/** Requests and admissions come as system notifications, so the switch is the phone's. */
@Composable
private fun Alerts(on: Boolean, onOpen: () -> Unit) =
    SettingsGroup(title = stringResource(StringsR.string.spaces_settings_alerts)) {
        SettingsRow(
            stringResource(StringsR.string.spaces_settings_alerts_system),
            onOpen,
            summary = stringResource(
                if (on) StringsR.string.spaces_settings_alerts_on else StringsR.string.spaces_settings_alerts_off
            ),
            icon = BentoIcons.Bell,
            summaryMaxLines = Int.MAX_VALUE
        )
    }
