package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** The name of a space on its own: "Mi espacio", "Familia". */
@Composable
internal fun spaceTitle(space: SpaceRef): String =
    if (space.isPersonal) stringResource(StringsR.string.spaces_personal) else spaceName(space.name)

/**
 * "Guardar en: Mi espacio ▾", opening its choices below. [note] says who sees it, or what is wrong with [warning];
 * [description] is what TalkBack reads instead of the two lines.
 */
@Composable
internal fun SpacePicker(
    label: String,
    description: String,
    value: String,
    current: SpaceRef?,
    spaces: List<SpaceRef>,
    note: String?,
    onPick: (SpaceRef) -> Unit,
    modifier: Modifier = Modifier,
    warning: Boolean = false,
    initiallyOpen: Boolean = false
) {
    val c = BentoTheme.colors
    var open by rememberSaveable { mutableStateOf(initiallyOpen) }
    Column(modifier.fillMaxWidth()) {
        ListRow(
            headline = label,
            supporting = value,
            modifier = Modifier.semantics {
                contentDescription = description
                if (open) {
                    collapse {
                        open = false
                        true
                    }
                } else {
                    expand {
                        open = true
                        true
                    }
                }
            },
            leading = {
                if (current == null) {
                    BentoIcon(BentoIcons.TriangleAlert, contentDescription = null, tint = c.warningInk)
                } else {
                    SpaceTile(current.label(), size = 28.dp)
                }
            },
            trailing = {
                BentoIcon(
                    BentoIcons.ChevronDown,
                    contentDescription = null,
                    modifier = Modifier.rotate(if (open) 180f else 0f),
                    tint = c.inkSubtle
                )
            },
            onClick = { open = !open }
        )
        if (note != null) {
            Text(
                note,
                Modifier
                    .padding(start = 16.dp, end = 16.dp, bottom = 8.dp)
                    .semantics { liveRegion = LiveRegionMode.Polite },
                color = if (warning) c.warningInk else c.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
        if (open) {
            spaces.forEach { space ->
                SpaceChoiceRow(space.label(), spaceTitle(space), selected = space.id == current?.id) {
                    open = false
                    onPick(space)
                }
            }
        }
    }
}
