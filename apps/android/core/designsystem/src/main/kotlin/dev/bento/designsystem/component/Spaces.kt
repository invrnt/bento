package dev.bento.designsystem.component

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ProvidableCompositionLocal
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** A shared space as screens show it. [color] is one of `indigo`, `shu`, `green`, `amber`. */
@Immutable
public data class SpaceLabel(val id: String, val name: String, val color: String?)

/** The shared space on screen; null in Mi espacio and without shared spaces. */
public val LocalSharedSpace: ProvidableCompositionLocal<SpaceLabel?> = compositionLocalOf { null }

/**
 * What the shell shows above the search row of [BentoTopBar]: the space switcher and its status. Null (the default)
 * leaves the top bar exactly as it is without shared spaces.
 */
public val LocalTopBarContent: ProvidableCompositionLocal<(@Composable () -> Unit)?> =
    staticCompositionLocalOf { null }

/** Whether shared spaces are on for this person: the shell then fills [LocalTopBarContent]. */
@Composable
@ReadOnlyComposable
public fun sharedSpacesOn(): Boolean = LocalTopBarContent.current != null

/** Whether this person is in some shared space now, not only able to have one; the shell says so. */
public val LocalInSharedSpaces: ProvidableCompositionLocal<Boolean> = compositionLocalOf { false }

/** An item of the "copy or move to another space" group of a menu. */
@Immutable
public class SpaceTransferAction(
    public val label: String,
    public val icon: ImageVector,
    /** Call `onStarted` once the transfer is under way: the selection it came from is cleared then, not before. */
    public val onSelect: (selection: SpaceTransferSelection, onStarted: () -> Unit) -> Unit
)

/**
 * What a transfer acts on. [selectionIds] are server selections (`POST /photos/selection`) that stand for photos not
 * loaded on the phone, never repeated in [assetIds]; [count] includes them. [fromFiles]: chosen in Archivos, which is
 * where "Ver" leads then.
 */
@Immutable
public data class SpaceTransferSelection(
    public val assetIds: List<String>,
    public val folderIds: List<String> = emptyList(),
    public val selectionIds: List<String> = emptyList(),
    public val count: Int = assetIds.size + folderIds.size,
    public val fromFiles: Boolean = false
)

/**
 * A backed-up folder of the phone as its destination row needs it. [spaceId] is where its new photos go; [error] is
 * the source's (`space_ended`, `space_not_ready`…); [endedFiles] are the ones an ended space left without a copy;
 * [sinceMs] is its start point (null or 0 = everything).
 */
@Immutable
public data class SpaceBackupFolder(
    public val sourceId: String,
    public val label: String,
    public val spaceId: String,
    public val error: String? = null,
    public val endedFiles: Long = 0,
    public val sinceMs: Long? = null
)

/** What came of asking for another backup destination: the folder as the engine has it now, or why it refused. */
public sealed interface SpaceBackupAnswer {
    public data class Saved(public val folder: SpaceBackupFolder) : SpaceBackupAnswer

    public data class Refused(public val code: String) : SpaceBackupAnswer
}

/**
 * Picks where a folder is backed up. `onSelect` always tells the engine, also with the space it already had: choosing
 * again is how the person answers for an ended one. `reload` reads the folder again, for the count in a question that
 * is about to be asked (null when it could not). `everything` moves the start point of the folder to the beginning too.
 */
public typealias SpaceBackupDestination = @Composable (
    folder: SpaceBackupFolder,
    onSelect: suspend (spaceId: String, everything: Boolean) -> SpaceBackupAnswer,
    reload: suspend () -> SpaceBackupFolder?
) -> Unit

/** Who added an item to a shared space, and when (ISO 8601). */
@Immutable
public data class SpaceAttribution(val userId: Long, val name: String?, val addedAt: String)

/** Picks a space: `selected` is a space id (`personal` for Mi espacio, which `onSelect` gives as null). */
public typealias SpaceDestination = @Composable (selected: String, onSelect: (SpaceLabel?) -> Unit) -> Unit

/**
 * The places of the library's screens that shared spaces fill (design/shared-spaces.md, Stage 38). Features read them
 * from [LocalSpaceSlots] and render nothing for an empty one, so they never depend on `feature/spaces`.
 */
@Immutable
public class SpaceSlots(
    /** Fotos, under the top bar. */
    public val newsStrip: (@Composable (onOpenItem: (assetId: String) -> Unit) -> Unit)? = null,
    /** Menus of the viewer, the photo selection, an Archivos item and the Archivos selection. */
    public val transferActions: List<SpaceTransferAction> = emptyList(),
    /** Information panel of an item in a shared space. */
    public val addedBy: (@Composable (SpaceAttribution) -> Unit)? = null,
    /** Ajustes › Respaldo, on each folder that is backed up or that an ended space left waiting. */
    public val backupDestination: SpaceBackupDestination? = null,
    /** Compartir con Bento: "Guardar en: Mi espacio ▾". */
    public val shareDestination: SpaceDestination? = null,
    /** Messages and undo of what the slots do, over every screen: they outlive the menu or screen that started it. */
    public val messages: BentoSnackbarHostState? = null,
    /** Papelera, under its title: the moves between spaces that can still be undone. */
    public val movesToUndo: (@Composable () -> Unit)? = null
)

public val LocalSpaceSlots: ProvidableCompositionLocal<SpaceSlots> = compositionLocalOf { SpaceSlots() }

/** "Se guardará en Familia" where an upload starts; nothing in Mi espacio. */
@Composable
public fun SpaceUploadNote(modifier: Modifier = Modifier) {
    val space = LocalSharedSpace.current ?: return
    Row(
        modifier,
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        SpaceTile(space, size = 24.dp)
        Text(
            stringResource(StringsR.string.spaces_upload_note, space.name),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.metadata
        )
    }
}

/** Fill and text of a space's tile. */
@Immutable
public data class SpaceColors(val container: Color, val content: Color)

/**
 * The one place that maps a space color to its `space-*` tokens. An unknown color reads as `indigo`.
 */
@Composable
@ReadOnlyComposable
public fun spaceColors(color: String?): SpaceColors {
    val c = BentoTheme.colors
    return when (color) {
        "shu" -> SpaceColors(c.spaceShu, c.onSpaceShu)
        "green" -> SpaceColors(c.spaceGreen, c.onSpaceGreen)
        "amber" -> SpaceColors(c.spaceAmber, c.onSpaceAmber)
        else -> SpaceColors(c.spaceIndigo, c.onSpaceIndigo)
    }
}

/** First character of a space's name, whole when it is an emoji. */
internal fun spaceInitial(name: String): String {
    val text = name.trim()
    if (text.isEmpty()) return "·"
    return String(Character.toChars(text.codePointAt(0))).uppercase()
}

/** Rounded square with the space's initial in its color; a null [space] is Mi espacio. Decorative. */
@Composable
public fun SpaceTile(space: SpaceLabel?, modifier: Modifier = Modifier, size: Dp = 40.dp) {
    val c = BentoTheme.colors
    val colors = if (space == null) SpaceColors(c.sunken, c.inkMuted) else spaceColors(space.color)
    val small = size < 32.dp
    Box(
        modifier
            .size(size)
            .clip(if (small) BentoShapes.sm else BentoShapes.md)
            .background(colors.container)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center
    ) {
        if (space == null) {
            BentoIcon(
                BentoIcons.User,
                contentDescription = null,
                tint = colors.content,
                size = if (small) 14.dp else BentoIconSize.Standard
            )
        } else {
            Text(
                spaceInitial(space.name),
                color = colors.content,
                style = if (small) BentoTheme.typography.metadata else BentoTheme.typography.label,
                maxLines = 1
            )
        }
    }
}

/** The switcher in the top bar: tile, name, attention dot and a chevron. [description] is all TalkBack reads. */
@Composable
public fun SpaceChip(
    space: SpaceLabel?,
    label: String,
    description: String,
    attention: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val c = BentoTheme.colors
    val interaction = remember { MutableInteractionSource() }
    Row(
        modifier
            .minimumInteractiveComponentSize()
            .clip(BentoShapes.full)
            .background(c.raised)
            .border(1.dp, c.line, BentoShapes.full)
            .clickable(interaction, ripple(), role = Role.Button, onClick = onClick)
            .bentoFocusRing(interaction, BentoShapes.full)
            .clearAndSetSemantics {
                contentDescription = description
                role = Role.Button
                onClick {
                    onClick()
                    true
                }
            }
            .heightIn(min = 36.dp)
            .padding(start = 6.dp, end = 10.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        SpaceTile(space, size = 24.dp)
        Text(
            label,
            color = c.ink,
            style = BentoTheme.typography.label,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 220.dp)
        )
        if (attention) StatusDot(tone = BentoTone.Warning)
        BentoIcon(BentoIcons.ChevronDown, contentDescription = null, tint = c.inkMuted, size = BentoIconSize.Dense)
    }
}
