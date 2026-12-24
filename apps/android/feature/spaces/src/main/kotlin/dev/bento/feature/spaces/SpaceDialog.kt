package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoElevation
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.theme.bentoShadow

/**
 * A question about who will see something. With [busy], its answer is already on its way: neither back nor a tap
 * outside close it, since that would look like cancelling.
 */
@Composable
internal fun SpaceDialog(
    title: String,
    busy: Boolean,
    onDismiss: () -> Unit,
    actions: @Composable () -> Unit,
    status: (@Composable () -> Unit)? = null,
    content: @Composable () -> Unit
) = Dialog(
    onDismissRequest = { if (!busy) onDismiss() },
    properties = DialogProperties(
        dismissOnBackPress = !busy,
        dismissOnClickOutside = !busy,
        usePlatformDefaultWidth = false
    )
) {
    Box(Modifier.padding(24.dp), contentAlignment = Alignment.Center) {
        SpaceDialogCard(title, actions, status, content)
    }
}

/**
 * The card alone, for screenshots. The text scrolls and the buttons stay, also at 200 % font. [status], what is going
 * on or went wrong, stays above the buttons: it takes half of the height at most and then scrolls by itself.
 */
@Composable
internal fun SpaceDialogCard(
    title: String,
    actions: @Composable () -> Unit,
    status: (@Composable () -> Unit)? = null,
    content: @Composable () -> Unit
) = BoxWithConstraints(Modifier.widthIn(max = 480.dp).fillMaxWidth()) {
    val c = BentoTheme.colors
    val statusHeight = maxHeight / 2
    Column(
        Modifier
            .fillMaxWidth()
            .bentoShadow(BentoElevation.Xl, BentoShapes.xl)
            .clip(BentoShapes.xl)
            .background(c.raised)
            .semantics { paneTitle = title }
    ) {
        Column(
            Modifier
                .weight(1f, fill = false)
                .verticalScroll(rememberScrollState())
                .padding(start = 24.dp, end = 24.dp, top = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Text(
                title,
                color = c.ink,
                style = BentoTheme.typography.sectionTitle,
                modifier = Modifier.semantics { heading() }
            )
            content()
        }
        if (status != null) {
            Column(
                Modifier
                    .heightIn(max = statusHeight)
                    .verticalScroll(rememberScrollState())
                    .padding(start = 24.dp, end = 24.dp, top = 12.dp)
            ) { status() }
        }
        FlowRow(
            Modifier.fillMaxWidth().padding(24.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) { actions() }
    }
}

@Composable
internal fun DialogText(text: String, strong: Boolean = false) = Text(
    text,
    color = if (strong) BentoTheme.colors.ink else BentoTheme.colors.inkMuted,
    style = if (strong) BentoTheme.typography.bodyStrong else BentoTheme.typography.body
)

/** A space that can be chosen; [space] is null for Mi espacio. */
@Composable
internal fun SpaceChoiceRow(
    space: SpaceLabel?,
    name: String,
    selected: Boolean,
    enabled: Boolean = true,
    onClick: () -> Unit
) = ListRow(
    headline = name,
    leading = { SpaceTile(space, size = 32.dp) },
    trailing = {
        if (selected) BentoIcon(BentoIcons.Check, contentDescription = null, tint = BentoTheme.colors.accentInk)
    },
    selected = selected,
    enabled = enabled,
    onClick = onClick
)
