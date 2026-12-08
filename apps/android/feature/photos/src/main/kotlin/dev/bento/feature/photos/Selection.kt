package dev.bento.feature.photos

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.bento.api.ApiException
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.PhotoSelectionResponse
import java.io.IOException
import java.time.LocalDate
import java.time.YearMonth

/**
 * A span of the timeline in local dates (contract §3.4): [fromLocal] is the inclusive newest bound, [toLocal] the
 * exclusive oldest bound, both `YYYY`, `YYYY-MM` or `YYYY-MM-DD` prefixes of `taken_local`; null leaves that side open.
 * One month is `("2026-03", "2026-02")`, one day `("2026-03-10", "2026-03-09")`.
 */
@Immutable
data class DateSpan(val fromLocal: String?, val toLocal: String?) {
    // A prefix bound covers every longer value that starts with it: compare against the prefix + the highest char.
    private val fromKey: String? get() = fromLocal?.plus(END)
    private val toKey: String? get() = toLocal?.plus(END)

    /** True when local day [day] (`YYYY-MM-DD`) is inside the span. */
    fun covers(day: String): Boolean {
        val from = fromKey
        val to = toKey
        return (from == null || day <= from) && (to == null || day > to)
    }

    /** True when [other] lies entirely inside this span. */
    operator fun contains(other: DateSpan): Boolean {
        val from = fromKey
        val to = toKey
        val otherFrom = other.fromKey
        val otherTo = other.toKey
        return (from == null || (otherFrom != null && otherFrom <= from)) &&
            (to == null || (otherTo != null && otherTo >= to))
    }

    companion object {
        private const val END = "￿"

        /** The whole filtered timeline (select all, Ctrl+A). */
        val All = DateSpan(null, null)

        fun day(date: String): DateSpan {
            val day = LocalDate.parse(date.take(10))
            return DateSpan(day.toString(), day.minusDays(1).toString())
        }

        fun month(month: String): DateSpan {
            val value = YearMonth.parse(month.take(7))
            return DateSpan(value.toString(), value.minusMonths(1).toString())
        }

        fun year(year: String): DateSpan {
            val value = year.take(4).toInt()
            return DateSpan("%04d".format(value), "%04d".format(value - 1))
        }
    }
}

/** A server selection token (`POST /photos/selection`) standing for every photo of [span], loaded or not. */
@Immutable
data class SelectionRange(val span: DateSpan, val selectionId: String, val count: Int)

/** Resolves a [DateSpan] of the current filter to a server selection token (Fotos; null elsewhere = loaded only). */
fun interface SelectionResolver {
    suspend fun select(span: DateSpan): PhotoSelectionResponse
}

/** What bulk actions act on: explicit loaded photos plus server tokens for photos that are not loaded. */
@Immutable
data class SelectionSnapshot(val explicit: List<AssetResponse>, val ranges: List<SelectionRange> = emptyList()) {
    val count: Int get() = explicit.size + ranges.sumOf { it.count }

    /** True when the selection includes photos that are not loaded (bulk actions go through `POST /photos/bulk`). */
    val hasUnloaded: Boolean get() = ranges.isNotEmpty()

    val explicitIds: List<String> get() = explicit.map { it.id }
}

/**
 * Multi-selection for media grids, keyed by asset id so it survives paging and density changes. It holds explicit
 * loaded photos ([selected]) and, in Fotos, server tokens ([ranges]) for a day, a month or everything when those are
 * not all loaded; a photo is selected when it is explicit or its local day falls in a range.
 *
 * Range drag (long-press, then drag): every photo between the anchor and the finger takes the state the anchor
 * switched to, on top of the selection that existed when the drag began; moving back releases what left the range.
 */
@Stable
class SelectionState {
    var selected: Map<String, AssetResponse> by mutableStateOf(emptyMap())
        private set

    var ranges: List<SelectionRange> by mutableStateOf(emptyList())
        private set

    val active: Boolean by derivedStateOf { selected.isNotEmpty() || ranges.isNotEmpty() }
    val count: Int get() = selected.size + ranges.sumOf { it.count }

    /** True when some selected photos are not loaded (server tokens). */
    val hasUnloaded: Boolean get() = ranges.isNotEmpty()

    private var dragBaseline: Map<String, AssetResponse>? = null
    private var dragAnchor = -1
    private var dragSelects = true

    fun snapshot(): SelectionSnapshot = SelectionSnapshot(selected.values.toList(), ranges)

    /** Explicitly selected (ranges not considered). */
    operator fun contains(id: String): Boolean = id in selected

    /** Selected explicitly or through a range covering its local day [date]. */
    fun isSelected(asset: AssetResponse, date: String = MediaFormat.dayOf(asset)): Boolean =
        asset.id in selected || (ranges.isNotEmpty() && ranges.any { it.span.covers(date) })

    private fun covered(date: String): Boolean = ranges.isNotEmpty() && ranges.any { it.span.covers(date) }

    fun toggle(asset: AssetResponse) {
        selected = if (asset.id in selected) selected - asset.id else selected + (asset.id to asset)
    }

    /**
     * Tap in selection mode. A photo selected through a range breaks that range: its other loaded photos stay
     * selected explicitly (the server cannot exclude one id from a token).
     */
    fun toggle(asset: AssetResponse, date: String, cells: MediaCells) {
        val range = ranges.firstOrNull { it.span.covers(date) }
        if (range == null) {
            toggle(asset)
            return
        }
        ranges = ranges - range
        val keep = loadedIn(range.span, cells).filter { it.id != asset.id }
        selected = selected - asset.id + keep.associateBy { it.id }
    }

    fun set(assets: Collection<AssetResponse>, select: Boolean) {
        selected = if (select) {
            selected + assets.filter { !covered(MediaFormat.dayOf(it)) }.associateBy { it.id }
        } else {
            selected - assets.map { it.id }.toSet()
        }
    }

    /** True when every photo of [span] is selected; [loaded] are its loaded photos. */
    fun spanSelected(span: DateSpan, loaded: List<AssetResponse>): Boolean =
        ranges.any { span in it.span } || (loaded.isNotEmpty() && loaded.all { it.id in selected })

    /**
     * Selects every photo of [span]. When [complete] (all its photos are loaded) or there is no [resolver] the loaded
     * photos are selected explicitly; otherwise one server token covers the unloaded ones too. A failed request falls
     * back to the loaded photos.
     */
    suspend fun selectSpan(
        span: DateSpan,
        loaded: List<AssetResponse>,
        complete: Boolean,
        resolver: SelectionResolver?
    ) {
        if (ranges.any { span in it.span }) return
        if (complete || resolver == null) {
            set(loaded, true)
            return
        }
        val response = try {
            resolver.select(span)
        } catch (error: ApiException) {
            null
        } catch (error: IOException) {
            null
        }
        if (response == null) {
            set(loaded, true)
            return
        }
        ranges =
            ranges.filterNot { it.span in span } + SelectionRange(span, response.selectionId, response.count.toInt())
        selected = selected.filterValues { !span.covers(MediaFormat.dayOf(it)) }
    }

    /** Releases every photo of [span]; a wider range that held it keeps its other loaded photos explicitly. */
    fun unselectSpan(span: DateSpan, cells: MediaCells) {
        val others = ranges.filterNot { it.span in span }
        val broken = others.filter { span in it.span }
        val kept = broken.flatMap { range ->
            loadedIn(range.span, cells).filter { !span.covers(MediaFormat.dayOf(it)) }
        }
        ranges = others - broken.toSet()
        selected = selected.filterValues { !span.covers(MediaFormat.dayOf(it)) } + kept.associateBy { it.id }
    }

    fun clear() {
        selected = emptyMap()
        ranges = emptyList()
        dragBaseline = null
    }

    /** Replace a selected asset's snapshot (after an optimistic edit such as favorite). */
    fun refresh(asset: AssetResponse) {
        if (asset.id in selected) selected = selected + (asset.id to asset)
    }

    /** Long-press at grid [anchorIndex] on a media cell: toggles it and starts a range drag. */
    fun beginDrag(anchorIndex: Int, cells: MediaCells): Boolean {
        val anchor = cells.peek(anchorIndex) as? GridCell.Media ?: return false
        dragBaseline = selected
        dragAnchor = anchorIndex
        dragSelects = !isSelected(anchor.asset, anchor.date)
        applyRange(anchorIndex, cells)
        return true
    }

    /** The finger is over grid [index] (or the edge auto-scroll moved content under it). */
    fun dragTo(index: Int, cells: MediaCells) {
        if (dragBaseline == null) return
        applyRange(index, cells)
    }

    fun endDrag() {
        dragBaseline = null
        dragAnchor = -1
    }

    val dragging: Boolean get() = dragBaseline != null

    private fun applyRange(index: Int, cells: MediaCells) {
        val baseline = dragBaseline ?: return
        val from = minOf(dragAnchor, index).coerceAtLeast(0)
        val to = maxOf(dragAnchor, index).coerceAtMost(cells.count - 1)
        val range = LinkedHashMap<String, AssetResponse>()
        for (i in from..to) {
            val cell = cells.peek(i) as? GridCell.Media ?: continue
            if (!covered(cell.date)) range[cell.asset.id] = cell.asset
        }
        selected = if (dragSelects) baseline + range else baseline - range.keys
    }

    companion object {
        /** Loaded photos of [span] in [cells] (O(loaded)). */
        fun loadedIn(span: DateSpan, cells: MediaCells): List<AssetResponse> =
            cells.loaded().mapNotNull { cell -> (cell as? GridCell.Media)?.takeIf { span.covers(it.date) }?.asset }
    }
}

/** Which headers a density shows: day sub-headers under months, months only, or years only. */
enum class HeaderLevel { Day, Month, Year }

/** Grid densities, from largest tiles to the year view's micro tiles (product/android.md §4.3). */
enum class GridDensity(
    private val tileDp: Int,
    private val minColumns: Int,
    private val maxColumns: Int,
    val headers: HeaderLevel
) {
    Large(180, 2, 5, HeaderLevel.Day),
    Comfortable(110, 3, 7, HeaderLevel.Day),
    Dense(75, 5, 10, HeaderLevel.Day),
    Month(50, 8, 16, HeaderLevel.Month),
    Year(34, 12, 24, HeaderLevel.Year)
    ;

    val dayHeaders: Boolean get() = headers == HeaderLevel.Day

    /** Columns for an available width in dp: 2/3/5/8/12 on a phone, more on wide windows. */
    fun columns(widthDp: Float): Int = (widthDp / tileDp).toInt().coerceIn(minColumns, maxColumns)

    /** Pinch out (spread) → bigger tiles. */
    fun larger(): GridDensity = entries.getOrElse(ordinal - 1) { this }

    /** Pinch in → more tiles. */
    fun smaller(): GridDensity = entries.getOrElse(ordinal + 1) { this }
}

/** Accumulates pinch zoom and reports one density step per threshold crossing (one haptic tick each). */
class PinchStepper(private val stepIn: Float = 1.3f, private val stepOut: Float = 0.77f) {
    private var accumulated = 1f

    fun reset() {
        accumulated = 1f
    }

    /** Returns +1 (bigger tiles), -1 (smaller tiles) or 0. */
    fun feed(zoom: Float): Int {
        accumulated *= zoom
        return when {
            accumulated >= stepIn -> 1.also { accumulated = 1f }
            accumulated <= stepOut -> (-1).also { accumulated = 1f }
            else -> 0
        }
    }
}
