package dev.bento.feature.files

import androidx.annotation.StringRes
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.DriveItemResponse
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

/** Width from which Archivos shows the folder tree next to the content (list-detail). */
internal val FILES_EXPANDED_WIDTH = 840.dp

private const val GRID_MIN_EXPANDED_DP = 160
private const val GRID_MIN_COMPACT_DP = 140
private const val FAB_COLLAPSE_OFFSET_PX = 24
private const val MAX_TREE_DEPTH = 8

internal fun isExpandedWidth(maxWidth: Dp): Boolean = maxWidth >= FILES_EXPANDED_WIDTH

internal fun gridColumnsMin(expanded: Boolean): Int = if (expanded) GRID_MIN_EXPANDED_DP else GRID_MIN_COMPACT_DP

/** The `+ Nuevo` FAB shows its label only while the list sits at its very top. */
internal fun isFabExpanded(firstVisibleItemIndex: Int, firstVisibleItemScrollOffset: Int): Boolean =
    firstVisibleItemIndex == 0 && firstVisibleItemScrollOffset < FAB_COLLAPSE_OFFSET_PX

/** The layout toggle offers the other layout: grid while showing the list, list while showing the grid. */
internal fun layoutToggleIcon(layout: FilesLayout): ImageVector =
    if (layout == FilesLayout.List) BentoIcons.LayoutGrid else BentoIcons.List

@StringRes
internal fun layoutToggleLabel(layout: FilesLayout): Int =
    if (layout == FilesLayout.List) StringsR.string.files_layout_grid else StringsR.string.files_layout_list

@StringRes
internal fun emptyTitleRes(
    root: Boolean
): Int = if (root) StringsR.string.files_root_empty_title else StringsR.string.files_empty_title

@StringRes
internal fun emptyBodyRes(
    root: Boolean
): Int = if (root) StringsR.string.files_root_empty_body else StringsR.string.files_empty_body

@StringRes
internal fun treeToggleLabel(
    open: Boolean
): Int = if (open) StringsR.string.files_tree_collapse else StringsR.string.files_tree_expand

/** Determinate progress of a decrypting download, or null (indeterminate) while its size is unknown. */
internal fun preparingProgress(preparing: Preparing): Float? =
    if (preparing.total > 0) preparing.done.toFloat() / preparing.total else null

/** Details sheet location: the root name followed by the breadcrumb names. */
internal fun detailsLocation(
    root: String,
    breadcrumbNames: List<String>
): String = (listOf(root) + breadcrumbNames).joinToString(" › ")

internal fun String.lowercaseFirst(): String = replaceFirstChar { it.lowercase() }

internal fun flattenTree(
    tree: Map<String?, List<DriveItemResponse>>,
    expanded: Set<String>
): List<Pair<DriveItemResponse, Int>> {
    val rows = ArrayList<Pair<DriveItemResponse, Int>>()
    fun walk(parent: String?, depth: Int) {
        tree[parent].orEmpty().forEach { folder ->
            rows += folder to depth
            if (folder.id in expanded && depth < MAX_TREE_DEPTH) walk(folder.id, depth + 1)
        }
    }
    walk(null, 0)
    return rows
}
