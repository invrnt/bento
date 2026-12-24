package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import coil3.compose.rememberAsyncImagePainter
import dev.bento.api.BentoImage
import dev.bento.api.generated.SpaceEventItemResponse
import dev.bento.api.generated.SpaceEventResponse
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoTextAction
import dev.bento.designsystem.component.FileKind
import dev.bento.designsystem.component.KindIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SpaceAttribution
import dev.bento.designsystem.component.Thumbnail
import dev.bento.designsystem.component.bentoFocusRing
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.files.FileKinds
import dev.bento.feature.files.LocalBentoImageLoader
import dev.bento.strings.R as StringsR

@Immutable
internal data class NewsActions(
    val onOpen: () -> Unit = {},
    val onDismiss: () -> Unit = {},
    val onPhoto: (assetId: String) -> Unit = {},
    val onFile: (SpaceEventItemResponse) -> Unit = {}
)

/** "Carlos añadió 24 fotos · hoy"; once opened, those items below. */
@Composable
internal fun NewsStrip(state: NewsState, actions: NewsActions, modifier: Modifier = Modifier) {
    val event = state.event ?: return
    val c = BentoTheme.colors
    val resources = LocalResources.current
    val message = event.message(resources)
    val day = newsDay(event.day, resources)
    val text = if (day == null) message else stringResource(StringsR.string.spaces_news_dated, message, day)
    val open = stringResource(StringsR.string.spaces_news_open_label, message)
    Column(
        modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 4.dp)
            .clip(BentoShapes.lg)
            .background(c.accentSoft)
    ) {
        Row(
            Modifier.fillMaxWidth().padding(start = 14.dp, end = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            BentoIcon(BentoIcons.Sparkles, contentDescription = null, tint = c.accentInk)
            Text(
                text,
                Modifier.weight(1f).padding(vertical = 10.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = c.ink,
                style = BentoTheme.typography.label
            )
            if (!state.open) {
                BentoTextAction(
                    stringResource(StringsR.string.spaces_news_open),
                    actions.onOpen,
                    Modifier.semantics { contentDescription = open }
                )
            }
            BentoIconButton(BentoIcons.X, stringResource(StringsR.string.spaces_news_dismiss), actions.onDismiss)
        }
        if (state.open) NewsItems(state.space, event, actions)
    }
}

@Composable
private fun NewsItems(space: SpaceRef, event: SpaceEventResponse, actions: NewsActions) {
    val c = BentoTheme.colors
    val items = event.samples
    val note = when {
        items.isEmpty() -> stringResource(StringsR.string.spaces_news_failed, spaceName(space.name))
        items.size < event.count -> stringResource(StringsR.string.spaces_news_latest, formatCount(items.size))
        else -> null
    }
    Column(Modifier.padding(bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        LazyRow(
            contentPadding = PaddingValues(horizontal = 14.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            itemsIndexed(items, key = { _, item -> item.assetId }) { index, item ->
                NewsTile(item, index + 1, items.size) {
                    if (item.isMedia) actions.onPhoto(item.assetId) else actions.onFile(item)
                }
            }
        }
        if (note != null) {
            Text(
                note,
                Modifier.padding(horizontal = 14.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = c.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
    }
}

/** [SpaceEventItemResponse.kind] says less than the name for a sheet, a presentation or a compressed file. */
private fun SpaceEventItemResponse.fileKind(): FileKind = when (kind) {
    "image" -> FileKind.Image
    "video" -> FileKind.Video
    "audio" -> FileKind.Audio
    "pdf" -> FileKind.Pdf
    else -> FileKinds.fileKind(null, name)
}

/** A thumbnail, or the kind and name of a file that is not a photo. */
@Composable
private fun NewsTile(item: SpaceEventItemResponse, position: Int, total: Int, onClick: () -> Unit) {
    val c = BentoTheme.colors
    val interaction = remember { MutableInteractionSource() }
    // The name a camera gives says nothing.
    val label = if (item.kind == "image") {
        stringResource(StringsR.string.spaces_news_photo, formatCount(position), formatCount(total))
    } else {
        item.name
    }
    Column(
        Modifier
            .width(80.dp)
            .clip(BentoShapes.md)
            .clickable(interaction, ripple(), role = Role.Button, onClickLabel = label, onClick = onClick)
            .bentoFocusRing(interaction, BentoShapes.md)
            .semantics(mergeDescendants = true) { contentDescription = label },
        verticalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Box(
            Modifier.size(80.dp).clip(BentoShapes.md).background(c.subtle),
            contentAlignment = Alignment.Center
        ) {
            val loader = LocalBentoImageLoader.current
            if (item.isMedia && loader != null) {
                Thumbnail(
                    rememberAsyncImagePainter(BentoImage.thumbnail(item.assetId), loader),
                    contentDescription = null,
                    modifier = Modifier.fillMaxSize()
                )
            } else {
                KindIcon(item.fileKind(), large = true)
            }
        }
        if (!item.isMedia) {
            Text(
                item.name,
                Modifier.clearAndSetSemantics {},
                color = c.inkMuted,
                style = BentoTheme.typography.caption,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

/** "Añadido por Carlos · 3 dic" in the information panel. */
@Composable
internal fun AddedByRow(attribution: SpaceAttribution) {
    val name = attribution.name?.ifBlank { null } ?: stringResource(StringsR.string.spaces_news_someone)
    val locale = LocalResources.current.configuration.locales[0]
    val date = remember(attribution.addedAt, locale) { localDay(attribution.addedAt)?.let { shortDate(it, locale) } }
    ListRow(
        headline = if (date == null) {
            stringResource(StringsR.string.spaces_added_by, name)
        } else {
            stringResource(StringsR.string.spaces_added_by_dated, name, date)
        },
        leading = { BentoIcon(BentoIcons.User, contentDescription = null, tint = BentoTheme.colors.inkMuted) }
    )
}
