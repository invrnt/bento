package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.SpaceNotice
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.data.isBootstrapping
import dev.bento.data.isPersonal
import dev.bento.data.needsAttention
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoTone
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.component.SpaceChip
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.component.StatusDot
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** What the rows of the sheet (and of Ajustes › Espacios) do. */
data class SpaceSwitcherActions(
    val onSelect: (String) -> Unit = {},
    val onCreate: () -> Unit = {},
    val onPeople: (String) -> Unit = {},
    val onDismiss: (String) -> Unit = {}
)

/** Chip and status of the space on screen, above the search row of the top bar. */
@Composable
internal fun SpaceTopBar(
    current: SpaceRef,
    state: SpacesState,
    notice: SpaceNotice?,
    onOpen: () -> Unit,
    onRetry: () -> Unit
) {
    val ready = state as? SpacesState.Ready
    val space = current.label()
    val name = space?.name ?: stringResource(StringsR.string.spaces_personal)
    val attention = ready?.attention == true
    val switch = stringResource(StringsR.string.spaces_switch_label, name)
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 4.dp)) {
        SpaceChip(
            space = space,
            label = name,
            description = if (attention) {
                stringResource(StringsR.string.spaces_attention_label, switch)
            } else {
                switch
            },
            attention = attention,
            onClick = onOpen
        )
        val shown = ready?.find(current.id)
        when {
            notice is SpaceNotice.NotReady -> NotReadyBanner(name, onRetry)
            shown?.isBootstrapping == true -> BootstrapBanner(shown)
        }
    }
}

@Composable
private fun NotReadyBanner(name: String, onRetry: () -> Unit) {
    Callout(
        modifier = Modifier.padding(vertical = 8.dp),
        tone = CalloutTone.Info,
        body = stringResource(StringsR.string.spaces_not_ready, name),
        announce = BentoAnnounce.Polite
    ) {
        BentoButton(stringResource(StringsR.string.common_action_retry), onRetry, size = BentoButtonSize.Small)
    }
}

@Composable
private fun BootstrapBanner(space: SpaceResponse) {
    val text = space.bootstrapText()
    val progress = space.bootstrap?.takeIf { it.total > 0 }?.let { it.done.toFloat() / it.total }
    Column(Modifier.fillMaxWidth().padding(vertical = 8.dp)) {
        ProgressBar(progress = progress, modifier = Modifier.fillMaxWidth(), label = text)
        Text(
            text,
            Modifier.padding(top = 8.dp).clearAndSetSemantics {},
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.label
        )
    }
}

/** The sheet of the chip: Mi espacio, each shared space, pending joins, ended spaces, create and people. */
@Composable
internal fun SpaceSheetBody(state: SpacesState, current: SpaceRef, actions: SpaceSwitcherActions) {
    val ready = state as? SpacesState.Ready
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
        val spaces = ready?.spaces.orEmpty()
        if (spaces.none { it.isPersonal }) PersonalRow(current.isPersonal, actions)
        spaces.filterNot { it.hasEnded }.forEach { space ->
            SpaceRow(space, selected = space.id == current.id) { actions.onSelect(space.id) }
        }
        ready?.pendingJoins?.forEach { PendingJoinRow(it) }
        spaces.filter { it.hasEnded }.forEach { EndedRow(it, actions.onDismiss) }
        if (!current.isPersonal) {
            ActionRow(BentoIcons.Users, stringResource(StringsR.string.spaces_sheet_people)) {
                actions.onPeople(current.id)
            }
        }
        if (ready != null) CreateRow(ready, actions.onCreate)
    }
}

@Composable
private fun PersonalRow(selected: Boolean, actions: SpaceSwitcherActions) = ListRow(
    headline = stringResource(StringsR.string.spaces_personal),
    supporting = stringResource(StringsR.string.spaces_personal_supporting),
    leading = { SpaceTile(null) },
    trailing = { SelectedMark(selected) },
    selected = selected,
    onClick = { actions.onSelect(SpaceRef.PERSONAL_ID) }
)

@Composable
internal fun SpaceRow(space: SpaceResponse, selected: Boolean, onClick: () -> Unit) = ListRow(
    headline = space.displayName(),
    supporting = space.supportingText(),
    supportingMaxLines = Int.MAX_VALUE,
    leading = { TileWithDot(space.label(), space.needsAttention) },
    trailing = { SelectedMark(selected) },
    selected = selected,
    onClick = onClick
)

@Composable
private fun TileWithDot(space: SpaceLabel?, attention: Boolean) = Box {
    SpaceTile(space)
    if (attention) StatusDot(Modifier.offset(x = 34.dp, y = (-2).dp), tone = BentoTone.Warning)
}

@Composable
private fun SelectedMark(selected: Boolean) {
    if (selected) BentoIcon(BentoIcons.Check, contentDescription = null, tint = BentoTheme.colors.accentInk)
}

/** "Familia · pendiente" and what it waits for: there is nothing to open yet. */
@Composable
private fun PendingJoinRow(join: SpaceJoinResponse) = ListRow(
    headline = stringResource(StringsR.string.spaces_join_pending, join.space.name),
    supporting = join.stateText(),
    supportingMaxLines = Int.MAX_VALUE,
    leading = { SpaceTile(SpaceLabel(join.spaceId, join.space.name, join.space.color)) }
)

@Composable
private fun EndedRow(space: SpaceResponse, onDismiss: (String) -> Unit) = ListRow(
    headline = space.endedText(),
    leading = { SpaceTile(space.label()) },
    trailing = {
        BentoButton(
            stringResource(StringsR.string.spaces_ended_ok),
            { onDismiss(space.id) },
            size = BentoButtonSize.Small
        )
    }
)

@Composable
private fun CreateRow(state: SpacesState.Ready, onCreate: () -> Unit) {
    val full = !state.canCreate && state.shared.count { !it.hasEnded } + state.pendingJoins.size >= state.limit
    ActionRow(
        BentoIcons.Plus,
        stringResource(StringsR.string.spaces_sheet_create),
        supporting = if (full) pluralCountResource(StringsR.plurals.spaces_create_limit, state.limit) else null,
        enabled = state.canCreate,
        onClick = onCreate
    )
}

@Composable
private fun ActionRow(
    icon: ImageVector,
    label: String,
    supporting: String? = null,
    enabled: Boolean = true,
    onClick: () -> Unit
) = ListRow(
    headline = label,
    supporting = supporting,
    leading = {
        Box(Modifier.padding(10.dp)) { BentoIcon(icon, contentDescription = null, tint = BentoTheme.colors.inkMuted) }
    },
    enabled = enabled,
    onClick = onClick
)
