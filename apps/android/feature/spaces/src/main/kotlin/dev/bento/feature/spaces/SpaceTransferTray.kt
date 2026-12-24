package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoElevation
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.theme.bentoShadow
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.delay

@Immutable
internal data class TransferCardActions(
    val onCancel: (key: String) -> Unit = {},
    val onUndo: (key: String) -> Unit = {},
    val onHide: (key: String) -> Unit = {},
    val onOpen: (TransferGroup) -> Unit = {},
    val onActivity: () -> Unit = {}
)

/** Progress and result of the copies and moves between spaces, over whatever screen is open. */
@Composable
internal fun TransferTray(
    groups: List<TransferGroup>,
    currentSpaceId: String,
    nameOf: @Composable (String) -> String,
    actions: TransferCardActions,
    modifier: Modifier = Modifier,
    maxHeight: Dp = 360.dp,
    unsent: List<UnsentPart> = emptyList()
) {
    if (groups.isEmpty() && unsent.isEmpty()) return
    val c = BentoTheme.colors
    // One alone keeps its title and buttons in sight and scrolls its text; several, or little room, scroll whole.
    val pinned = groups.size == 1 && unsent.isEmpty() && maxHeight >= PINNED_MIN * LocalDensity.current.fontScale
    val label = stringResource(StringsR.string.spaces_transfer_tray)
    Column(
        modifier
            .widthIn(max = 560.dp)
            .fillMaxWidth()
            .heightIn(max = maxHeight)
            .bentoShadow(BentoElevation.Lg, BentoShapes.lg)
            .clip(BentoShapes.lg)
            .background(c.raised)
            .border(1.dp, c.line, BentoShapes.lg)
            .semantics { paneTitle = label }
            .then(if (pinned) Modifier else Modifier.verticalScroll(rememberScrollState()))
            .padding(start = 16.dp, end = 4.dp, top = 8.dp, bottom = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        groups.forEach { group ->
            HideWhenDone(group, actions.onHide)
            TransferCard(group, group.targetId == currentSpaceId, nameOf, actions, pinned)
        }
        unsent.forEach { part -> UnsentCard(part, nameOf, actions.onHide) }
    }
}

/** How much of [available] the cards may cover: more with a large font, or their text would not fit. */
internal fun trayMaxHeight(available: Dp, fontScale: Float): Dp =
    available * if (fontScale > LARGE_FONT) LARGE_FONT_SHARE else SHARE

private const val SHARE = 0.45f
private const val LARGE_FONT_SHARE = 0.7f
private const val LARGE_FONT = 1.3f

/** Least room for a title, its buttons and some text between them, at 100 % font. */
private val PINNED_MIN = 200.dp

/** What went well leaves by itself; undoing it stays in the menus and in Papelera. */
@Composable
private fun HideWhenDone(group: TransferGroup, onHide: (String) -> Unit) {
    val accessibility = LocalAccessibilityManager.current
    LaunchedEffect(group.key, group.wentWell) {
        if (!group.wentWell) return@LaunchedEffect
        delay(
            accessibility?.calculateRecommendedTimeoutMillis(
                DONE_MS,
                containsIcons = true,
                containsText = true,
                containsControls = true
            ) ?: DONE_MS
        )
        onHide(group.key)
    }
}

private const val DONE_MS = 10_000L

@Composable
private fun TransferCard(
    group: TransferGroup,
    here: Boolean,
    nameOf: @Composable (String) -> String,
    actions: TransferCardActions,
    pinned: Boolean
) {
    val title = group.title(nameOf)
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            if (pinned) Modifier.weight(1f, fill = false) else Modifier,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            StatusIcon(group, Modifier.padding(top = 12.dp))
            Column(
                // The numbers change with every file: only what is said here is announced.
                Modifier.weight(1f).padding(top = 12.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    title,
                    Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    color = BentoTheme.colors.ink,
                    style = BentoTheme.typography.bodyStrong
                )
                Column(
                    if (pinned) Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()) else Modifier,
                    verticalArrangement = Arrangement.spacedBy(2.dp)
                ) { TransferDetails(group, nameOf) }
            }
            BentoIconButton(
                BentoIcons.X,
                stringResource(StringsR.string.spaces_transfer_hide),
                { actions.onHide(group.key) }
            )
        }
        group.progress?.let { ProgressBar(it, Modifier.padding(end = 12.dp), label = title) }
        TransferButtons(group, here, actions)
    }
}

/** A copy or a move the app was closed in the middle of, with nothing of it left to follow. */
@Composable
private fun UnsentCard(part: UnsentPart, nameOf: @Composable (String) -> String, onHide: (String) -> Unit) = Row(
    horizontalArrangement = Arrangement.spacedBy(12.dp)
) {
    val c = BentoTheme.colors
    BentoIcon(BentoIcons.CircleAlert, contentDescription = null, Modifier.padding(top = 12.dp), tint = c.dangerInk)
    Column(
        Modifier.weight(1f).padding(top = 12.dp).semantics(mergeDescendants = true) {
            liveRegion = LiveRegionMode.Polite
        },
        verticalArrangement = Arrangement.spacedBy(2.dp)
    ) {
        Text(part.title(nameOf(part.targetId)), color = c.ink, style = BentoTheme.typography.bodyStrong)
        Text(unsentText(nameOf(part.sourceId)), color = c.inkMuted, style = BentoTheme.typography.metadata)
    }
    BentoIconButton(BentoIcons.X, stringResource(StringsR.string.spaces_transfer_hide), { onHide(part.key) })
}

@Composable
private fun StatusIcon(group: TransferGroup, modifier: Modifier) {
    val c = BentoTheme.colors
    val (icon, tint) = when {
        group.isRunning -> (if (group.isMove) BentoIcons.FolderInput else BentoIcons.Copy) to c.inkMuted
        group.wentWell -> BentoIcons.CircleCheck to c.successInk
        group.failed == 0 && group.problem == null && !group.unsent -> BentoIcons.CircleCheck to c.inkMuted
        else -> BentoIcons.CircleAlert to c.dangerInk
    }
    BentoIcon(icon, contentDescription = null, modifier = modifier, tint = tint)
}

@Composable
private fun TransferDetails(group: TransferGroup, nameOf: @Composable (String) -> String) {
    val c = BentoTheme.colors
    if (group.phase == TransferPhase.Copying && group.total > 0) {
        Text(
            stringResource(
                StringsR.string.spaces_transfer_progress,
                formatCount(group.copied),
                formatCount(group.total)
            ),
            color = c.inkMuted,
            style = BentoTheme.typography.numeric
        )
    }
    group.hint(nameOf)?.let { Text(it, color = c.inkMuted, style = BentoTheme.typography.metadata) }
    val problems = group.problemLines(nameOf)
    if (problems.isNotEmpty()) {
        Text(
            problems.joinToString("\n"),
            Modifier.semantics { if (!group.isRunning) liveRegion = LiveRegionMode.Polite },
            color = c.inkMuted,
            style = BentoTheme.typography.metadata
        )
    }
    group.problem?.let {
        Text(
            it.text(),
            Modifier.semantics { liveRegion = LiveRegionMode.Assertive },
            color = c.dangerInk,
            style = BentoTheme.typography.metadata
        )
    }
}

@Composable
private fun TransferButtons(group: TransferGroup, here: Boolean, actions: TransferCardActions) {
    val idle = group.busy == null
    FlowRow(
        Modifier.fillMaxWidth().padding(end = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        if (group.failed > 0 && group.phase != TransferPhase.Undone) {
            CardButton(StringsR.string.spaces_transfer_open_activity, actions.onActivity, BentoButtonVariant.Ghost)
        }
        if (group.canCancel) {
            CardButton(
                StringsR.string.common_action_cancel,
                { actions.onCancel(group.key) },
                enabled = idle || group.busy == TransferBusy.Cancelling,
                loading = group.busy == TransferBusy.Cancelling
            )
        }
        if (group.undoable) {
            CardButton(
                StringsR.string.common_action_undo,
                { actions.onUndo(group.key) },
                enabled = idle || group.busy == TransferBusy.Undoing,
                loading = group.busy == TransferBusy.Undoing
            )
        }
        if (group.phase == TransferPhase.Completed && !here) {
            CardButton(StringsR.string.spaces_transfer_open, { actions.onOpen(group) })
        }
    }
}

@Composable
private fun CardButton(
    label: Int,
    onClick: () -> Unit,
    variant: BentoButtonVariant = BentoButtonVariant.Secondary,
    enabled: Boolean = true,
    loading: Boolean = false
) = BentoButton(
    stringResource(label),
    onClick,
    variant = variant,
    size = BentoButtonSize.Small,
    enabled = enabled,
    loading = loading
)

/** "Deshacer movimientos…": what can still be undone, also with no other space left. */
@Composable
internal fun RecentMovesBody(
    groups: List<TransferGroup>,
    nameOf: @Composable (String) -> String,
    onUndo: (key: String) -> Unit
) {
    val c = BentoTheme.colors
    Column(
        Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Text(
            stringResource(
                if (groups.isEmpty()) {
                    StringsR.string.spaces_transfer_recent_empty
                } else {
                    StringsR.string.spaces_transfer_recent_body
                }
            ),
            color = c.inkMuted,
            style = BentoTheme.typography.body
        )
        groups.forEach { group ->
            val title = group.title(nameOf)
            val undo = stringResource(StringsR.string.spaces_transfer_recent_undo, title)
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(title, color = c.ink, style = BentoTheme.typography.bodyStrong)
                group.problem?.let {
                    Text(it.text(), color = c.dangerInk, style = BentoTheme.typography.metadata)
                }
                BentoButton(
                    stringResource(StringsR.string.common_action_undo),
                    { onUndo(group.key) },
                    Modifier.semantics { contentDescription = undo },
                    leadingIcon = BentoIcons.Undo2,
                    enabled = group.busy == null,
                    loading = group.busy == TransferBusy.Undoing
                )
            }
        }
    }
}
