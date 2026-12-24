package dev.bento.data

import androidx.paging.InvalidatingPagingSourceFactory
import androidx.paging.Pager
import androidx.paging.PagingConfig
import androidx.paging.PagingData
import androidx.paging.cachedIn
import androidx.paging.filter
import androidx.paging.insertSeparators
import androidx.paging.map
import dev.bento.api.generated.AssetPatchRequest
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.PhotoBulkRequest
import dev.bento.api.generated.PhotoDateRequest
import dev.bento.api.generated.PhotoMemoryResponse
import dev.bento.api.generated.PhotoRotateRequest
import dev.bento.api.generated.PhotoSelectionRequest
import dev.bento.api.generated.PhotoSelectionResponse
import dev.bento.api.generated.TrashIdsRequest
import java.time.LocalDate
import java.time.YearMonth
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach

/** A row of the photo grid: day headers interleaved with photos (stable keys for Compose). */
sealed interface TimelineEntry {
    val key: String

    /** [date] is the local capture date (`taken_local[:10]`, the backend's group `date`). */
    data class Day(val date: String) : TimelineEntry {
        override val key = "day:$date"
    }

    data class Photo(val date: String, val asset: AssetResponse) : TimelineEntry {
        override val key = "asset:${asset.id}"
    }
}

/** Fast-scroller month entry (`GET /photos/timeline/index?filter=`): local month `YYYY-MM`, newest first. */
data class MonthIndexEntry(val month: String, val count: Int, val firstCursor: String?)

/**
 * Selection bounds for `POST /photos/selection` (contract §3.4): `fromLocal` is the inclusive newest bound and
 * `toLocal` the exclusive older bound; a `YYYY-MM` or `YYYY-MM-DD` prefix covers the whole prefix at either end.
 */
object SelectionBounds {
    /** One local day `YYYY-MM-DD`: from that day to (exclusive) the day before. */
    fun day(date: String): Pair<String, String> = date to LocalDate.parse(date).minusDays(1).toString()

    /** One local month `YYYY-MM`: from that month to (exclusive) the month before. */
    fun month(month: String): Pair<String, String> = month to YearMonth.parse(month).minusMonths(1).toString()
}

/**
 * Fotos: server-filtered positional timelines (one per space and [TimelineFilter]) with their month indexes, server
 * selections, bulk actions, date edits, rotation and Recuerdos, with optimistic edits layered over loaded pages.
 */
class TimelineRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val uiCache: UiCache,
    private val scope: CoroutineScope,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    private val overlay = OverlayStore<AssetResponse>()

    /** The space on screen now. */
    val currentSpace: SpaceRef get() = spaces.value

    /** First screen of Todas (All) from the UI cache (cold start), or null. Other filters are never cached. */
    fun cachedFirstScreen(): List<AssetResponse>? =
        uiCache.read(CACHE_KEY, AssetResponse.serializer(), spaces.value)

    /**
     * A forward-only (no placeholders) timeline of [filter] with day separators and optimistic edits. [cacheScope] owns
     * the page cache (a view model scope); the overlay is combined after `cachedIn` so each optimistic change
     * re-presents cached pages instead of re-collecting a spent PagingData.
     */
    fun timeline(
        filter: TimelineFilter = TimelineFilter.All,
        pageSize: Int = PageSizes.GRID,
        cacheScope: CoroutineScope = scope
    ): Flow<PagingData<TimelineEntry>> {
        val space = spaces.value
        val factory = invalidations.pagingFactory(cacheScope, Topic.TIMELINE, Topic.TIMELINE_CONTENT) {
            CursorPagingSource { cursor, limit -> fetchPhotos(space, filter, cursor, limit) }
        }
        val pages = Pager(
            PagingConfig(pageSize = pageSize, initialLoadSize = pageSize, enablePlaceholders = false),
            pagingSourceFactory = factory
        ).flow
        return decorate(pages, cacheScope)
    }

    /**
     * The whole timeline of [filter] with placeholders (positions from its month index, [layoutOf]): the grid knows its
     * full height and the fast scroller jumps by index. Day separators are interleaved.
     */
    fun positionalTimeline(
        filter: TimelineFilter = TimelineFilter.All,
        pageSize: Int = PageSizes.GRID
    ): Flow<PagingData<TimelineEntry>> = pager(view(filter), pageSize)

    private fun pager(view: FilterView, pageSize: Int): Flow<PagingData<TimelineEntry>> {
        val pages = Pager(
            PagingConfig(
                pageSize = pageSize,
                initialLoadSize = pageSize * 2,
                prefetchDistance = pageSize,
                enablePlaceholders = true,
                maxSize = pageSize * 12,
                jumpThreshold = pageSize * 4
            ),
            pagingSourceFactory = view.factory
        ).flow
        return decorate(pages, view.scope)
    }

    /**
     * One positional timeline of [filter] shared by its grid and the viewer: the viewer pages through the very pages
     * the grid already loaded, so opening it never refetches. All lives as long as the app; other filters are kept for
     * the [MAX_FILTER_VIEWS] most recently used.
     */
    fun sharedPositional(filter: TimelineFilter): Flow<PagingData<TimelineEntry>> = view(filter).shared

    /** [sharedPositional] of Todas. */
    val sharedPositional: Flow<PagingData<TimelineEntry>> get() = sharedPositional(TimelineFilter.All)

    /** Photo positions per month of [filter]'s positional timeline (fast scroller, sticky month header). */
    fun layoutOf(filter: TimelineFilter): StateFlow<TimelineLayout> = view(filter).layout.asStateFlow()

    /** [layoutOf] Todas. */
    val layout: StateFlow<TimelineLayout> get() = layoutOf(TimelineFilter.All)

    /** Reload [filter]'s positional timeline so that its first page starts exactly at photo [position]. */
    fun jumpTo(position: Int, filter: TimelineFilter = TimelineFilter.All) {
        val view = view(filter)
        view.jumps.set(position)
        view.factory.invalidate()
    }

    /**
     * Reload [filter]'s positional timeline so that its first page starts exactly at the first photo of local [day]
     * (`YYYY-MM-DD`), reached through the day's [cursor] (a Recuerdos `cursor`, starting at the day's newest photo).
     * Returns that photo's position for the grid to scroll to, or null when the day's month is not in the index.
     */
    suspend fun jumpToCursor(cursor: String, day: String, filter: TimelineFilter = TimelineFilter.All): Int? {
        val view = view(filter)
        val layout = view.layout.value.takeIf { it.months.isNotEmpty() }
            ?: TimelineLayout(monthIndex(filter, view.space))
        val position = TimelineJumps.dayPosition(layout, day) { pageCursor, limit ->
            fetchPhotos(view.space, filter, pageCursor, limit)
        } ?: return null
        view.seed.set(DaySeed(layout.months, position, cursor))
        jumpTo(position, filter)
        return position
    }

    /** Month index of [filter] (one grouped query on the backend); a fresh request, not the cached [layoutOf]. */
    suspend fun monthIndex(
        filter: TimelineFilter = TimelineFilter.All,
        space: SpaceRef = spaces.value
    ): List<MonthIndexEntry> =
        api.photosTimelineIndex(filter = filter.wire, space = spaces.wire(space)).months.map { month ->
            MonthIndexEntry(month.month, month.count.toInt(), month.firstCursor)
        }

    /**
     * A server selection token over [filter] (select all / a day / a month on unloaded items, [SelectionBounds]) plus
     * explicit [assetIds]; `fromLocal`/`toLocal` null = unbounded. Valid for 10 minutes.
     */
    suspend fun select(
        filter: TimelineFilter,
        fromLocal: String?,
        toLocal: String?,
        assetIds: List<String> = emptyList(),
        space: SpaceRef = spaces.value
    ): PhotoSelectionResponse = api.createPhotoSelection(
        PhotoSelectionRequest(
            assetIds = assetIds.takeIf { it.isNotEmpty() },
            filter = filter.wire,
            fromLocal = fromLocal,
            spaceId = spaces.wire(space),
            toLocal = toLocal
        )
    )

    /**
     * `POST /photos/bulk` over a selection token or explicit ids. Optimistic with explicit ids for favorite/unfavorite
     * (patched in place) and trash (hidden); everything else waits for the server. Undo: favorite ↔ unfavorite,
     * trash → restore (ids only), shift_date → the opposite shift, add_to_album → removal (ids only); move, set_date
     * and selection trash/album adds are not undoable ([Undoable.canUndo] false).
     */
    suspend fun bulk(request: PhotoBulkRequest): Undoable {
        val ids = request.assetIds.orEmpty().takeIf { request.selectionId == null }
        val settled: () -> Unit = { invalidations.invalidate(*bulkTopics(request.action)) }
        return when (request.action) {
            PhotoBulkActions.FAVORITE, PhotoBulkActions.UNFAVORITE -> bulkFavorite(request, ids, settled)

            PhotoBulkActions.TRASH -> optimistic(
                applyLocal = { ids?.forEach(overlay::hide) },
                rollbackLocal = { ids?.forEach(overlay::clear) },
                remote = { api.bulkPhotoAction(request) },
                inverse = if (ids == null) null else ({ api.restoreTrash(TrashIdsRequest(ids = ids)) }),
                onSettled = settled
            )

            PhotoBulkActions.SHIFT_DATE -> {
                val delta = request.deltaMinutes
                optimistic(
                    applyLocal = {},
                    rollbackLocal = {},
                    remote = { api.bulkPhotoAction(request) },
                    inverse = if (delta ==
                        null
                    ) {
                        null
                    } else {
                        ({ api.bulkPhotoAction(request.copy(deltaMinutes = -delta)) })
                    },
                    onSettled = settled
                )
            }

            PhotoBulkActions.ADD_TO_ALBUM -> bulkAddToAlbum(request, ids, settled)

            else -> optimistic(
                applyLocal = {},
                rollbackLocal = {},
                remote = { api.bulkPhotoAction(request) },
                inverse = null,
                onSettled = settled
            )
        }
    }

    private suspend fun bulkFavorite(request: PhotoBulkRequest, ids: List<String>?, settled: () -> Unit): Undoable {
        val favorite = request.action == PhotoBulkActions.FAVORITE
        val opposite = if (favorite) PhotoBulkActions.UNFAVORITE else PhotoBulkActions.FAVORITE
        return optimistic(
            applyLocal = { ids?.forEach { id -> overlay.patch(id) { it.copy(favorite = favorite) } } },
            rollbackLocal = { ids?.forEach(overlay::clear) },
            remote = { api.bulkPhotoAction(request) },
            inverse = { api.bulkPhotoAction(request.copy(action = opposite)) },
            onSettled = settled
        )
    }

    private suspend fun bulkAddToAlbum(request: PhotoBulkRequest, ids: List<String>?, settled: () -> Unit): Undoable {
        val albumId = request.albumId
        val added = if (ids != null && albumId != null) {
            val before = api.albumDetail(albumId).assetIds.toSet()
            ids.filterNot { it in before }
        } else {
            null
        }
        return optimistic(
            applyLocal = {},
            rollbackLocal = {},
            remote = {
                if (added == null) {
                    api.bulkPhotoAction(request)
                } else if (added.isNotEmpty()) {
                    api.bulkPhotoAction(request.copy(assetIds = added))
                }
            },
            inverse = if (added == null ||
                albumId == null
            ) {
                null
            } else {
                ({ added.forEach { api.removeAlbumItem(albumId, it) } })
            },
            onSettled = settled
        )
    }

    /** Optimistic favorite for several photos (selection bar) with one bulk request and one undo. */
    suspend fun setFavorite(assets: List<AssetResponse>, favorite: Boolean): Undoable {
        val changed = assets.filter { it.favorite != favorite }.map { it.id }
        val action = if (favorite) PhotoBulkActions.FAVORITE else PhotoBulkActions.UNFAVORITE
        return optimistic(
            applyLocal = { assets.forEach { overlay.replace(it.id, it.copy(favorite = favorite)) } },
            rollbackLocal = { assets.forEach { overlay.clear(it.id) } },
            remote = {
                if (changed.isNotEmpty()) api.bulkPhotoAction(PhotoBulkRequest(action = action, assetIds = changed))
            },
            inverse = {
                if (changed.isNotEmpty()) {
                    val back = if (favorite) PhotoBulkActions.UNFAVORITE else PhotoBulkActions.FAVORITE
                    api.bulkPhotoAction(PhotoBulkRequest(action = back, assetIds = changed))
                }
            },
            onSettled = { invalidations.invalidate(*bulkTopics(action)) }
        )
    }

    /** Optimistic favorite with undo. */
    suspend fun setFavorite(asset: AssetResponse, favorite: Boolean): Undoable = setFavorite(listOf(asset), favorite)

    /** Move several photos to the trash (hidden at once) with one bulk request; `Deshacer` restores them. */
    suspend fun trash(
        assetIds: List<String>
    ): Undoable = bulk(PhotoBulkRequest(action = PhotoBulkActions.TRASH, assetIds = assetIds))

    /** Move one photo to the trash immediately (hidden locally), `Deshacer` restores it. */
    suspend fun trash(assetId: String): Undoable = trash(listOf(assetId))

    /** Rename a photo (viewer info sheet / Renombrar) with undo. */
    suspend fun rename(asset: AssetResponse, name: String): Undoable = optimistic(
        applyLocal = { overlay.replace(asset.id, asset.copy(filename = name)) },
        rollbackLocal = { overlay.clear(asset.id) },
        remote = { api.renameDriveAsset(asset.id, AssetPatchRequest(name = name)) },
        inverse = { api.renameDriveAsset(asset.id, AssetPatchRequest(name = asset.filename)) },
        onSettled = { invalidations.invalidate(Topic.TIMELINE_CONTENT, Topic.DRIVE, Topic.SEARCH) }
    )

    /**
     * Editar fecha y hora of one photo: [takenLocal] is the local wall time (`YYYY-MM-DDTHH:MM:SS`), [offsetMin] its
     * UTC offset (null keeps the photo's zone unknown). The viewer shows the server's answer at once; undo restores the
     * previous local time and offset when the photo had one.
     */
    suspend fun editDate(assetId: String, takenLocal: String, offsetMin: Int?): Undoable {
        val previous = api.photoDetail(assetId)
        val before = previous.takenLocal
        return optimistic(
            applyLocal = {},
            rollbackLocal = { overlay.clear(assetId) },
            remote = {
                val updated = api.editPhotoDate(
                    assetId,
                    PhotoDateRequest(offsetMin = offsetMin?.toLong(), takenLocal = takenLocal)
                )
                overlay.replace(assetId, updated)
            },
            inverse = if (before == null) {
                null
            } else {
                {
                    api.editPhotoDate(
                        assetId,
                        PhotoDateRequest(offsetMin = previous.takenOffsetMin, takenLocal = before)
                    )
                }
            },
            onSettled = { invalidations.invalidate(Topic.TIMELINE, Topic.SEARCH) }
        )
    }

    /**
     * Rotate 90/-90/180 degrees (metadata only, synced): applied to tiles and the viewer at once; undo rotates back.
     */
    suspend fun rotate(assetId: String, degrees: Int): Undoable {
        require(degrees == 90 || degrees == -90 || degrees == 180) { "degrees must be 90, -90 or 180" }
        return optimistic(
            applyLocal = { overlay.patch(assetId) { it.copy(rotation = Math.floorMod(it.rotation + degrees, 360L)) } },
            rollbackLocal = { overlay.clear(assetId) },
            remote = { overlay.replace(assetId, api.rotatePhoto(assetId, PhotoRotateRequest(degrees.toLong()))) },
            inverse = { api.rotatePhoto(assetId, PhotoRotateRequest(if (degrees == 180) 180L else -degrees.toLong())) },
            onSettled = { invalidations.invalidate(Topic.TIMELINE_CONTENT) }
        )
    }

    /** Recuerdos for [today] (the device's local date): at most one day per past year, newest year first. */
    suspend fun memories(today: LocalDate): List<PhotoMemoryResponse> =
        api.photoMemories(today = today.toString(), space = spaces.wire()).items

    /** The latest optimistic view of [asset] (viewer pages render from paging snapshots). */
    fun current(asset: AssetResponse): AssetResponse = overlay.apply(asset.id, asset)

    /** Live optimistic changes (the viewer re-reads its current item when these change). */
    val overlayChanges: StateFlow<Map<String, OverlayStore.Change<AssetResponse>>> get() = overlay.changes

    suspend fun asset(assetId: String): AssetResponse = api.photoDetail(assetId)

    /** `Disponible sin conexión`: pin (downloads the original, excluded from eviction) or unpin. Returns pinned. */
    suspend fun setOffline(assetId: String, pinned: Boolean): Boolean =
        (if (pinned) api.pinAssetOffline(assetId) else api.unpinAssetOffline(assetId)).pinned

    private suspend fun fetchPhotos(
        space: SpaceRef,
        filter: TimelineFilter,
        cursor: String?,
        limit: Int
    ): CursorPage<TimelineEntry.Photo> {
        val asked = spaces.wire(space)
        val page = api.photosTimeline(cursor = cursor, limit = limit.toLong(), filter = filter.wire, space = asked)
        val items = page.groups.flatMap { group -> group.assets.map { TimelineEntry.Photo(group.date, it) } }
        if (cursor == null && filter == TimelineFilter.All) {
            uiCache.write(
                CACHE_KEY,
                items.take(UiCache.MAX_ITEMS).map { it.asset },
                AssetResponse.serializer(),
                space = space
            )
        }
        return CursorPage(items, page.nextCursor)
    }

    /** Optimistic overlay (favorite, trash, rotation…) + day separators over raw photo pages. */
    private fun decorate(
        pages: Flow<PagingData<TimelineEntry.Photo>>,
        cacheScope: CoroutineScope
    ): Flow<PagingData<TimelineEntry>> =
        combine(pages.cachedIn(cacheScope), overlay.changes) { data, changes ->
            data.filter { !overlay.isHidden(it.asset.id, changes) }
                .map { photo ->
                    photo.copy(asset = overlay.apply(photo.asset.id, photo.asset, changes)) as TimelineEntry
                }
                .insertSeparators { before, after ->
                    val next = after as? TimelineEntry.Photo ?: return@insertSeparators null
                    if ((before as? TimelineEntry.Photo)?.date == next.date) null else TimelineEntry.Day(next.date)
                }
        }

    /**
     * One filter's positional state: its paging factory, month layout, pending jump and shared page cache, all in a
     * child [scope] cancelled when the view is evicted. The month index is refetched on first load and after a
     * [Topic.TIMELINE] invalidation ([Topic.ALBUMS] too for an album), never for [Topic.TIMELINE_CONTENT]; an unchanged
     * index keeps the published [layout], so nothing re-lays out.
     */
    private inner class FilterView(val space: SpaceRef, val filter: TimelineFilter) {
        val scope: CoroutineScope = CoroutineScope(
            this@TimelineRepository.scope.coroutineContext.let {
                it +
                    SupervisorJob(it[Job])
            }
        )
        val jumps = AtomicReference<Int?>(null)
        val layout = MutableStateFlow(TimelineLayout.EMPTY)
        val seed = AtomicReference<DaySeed?>(null)

        @Volatile private var countsDirty = true

        val factory = InvalidatingPagingSourceFactory {
            TimelinePositionalSource(
                fetchPage = { cursor, limit -> fetchPhotos(space, filter, cursor, limit) },
                fetchIndex = ::index,
                onLayout = { built -> if (built.months != layout.value.months) layout.value = built },
                jumps = jumps,
                seeds = { built ->
                    seed.get()?.takeIf { it.months == built.months }?.let { mapOf(it.position to it.cursor) }.orEmpty()
                }
            )
        }

        val shared: Flow<PagingData<TimelineEntry>> by lazy { pager(this, PageSizes.GRID).cachedIn(scope) }

        init {
            // An album's grid also follows album edits (a photo removed from the album changes its counts).
            val countTopics = if (filter is TimelineFilter.Album) {
                setOf(
                    Topic.TIMELINE,
                    Topic.ALBUMS
                )
            } else {
                setOf(Topic.TIMELINE)
            }
            invalidations.topics.onEach { changed ->
                val counts = changed.any { it in countTopics }
                if (counts) countsDirty = true
                if (counts || Topic.TIMELINE_CONTENT in changed) factory.invalidate()
            }.launchIn(scope)
        }

        private suspend fun index(): List<MonthIndexEntry> {
            if (!countsDirty) return layout.value.months
            countsDirty = false
            return try {
                monthIndex(filter, space)
            } catch (error: dev.bento.api.ApiException) {
                countsDirty = true
                throw error
            }
        }
    }

    /** A day start learned by [jumpToCursor], valid only for the month index it was computed on. */
    private class DaySeed(val months: List<MonthIndexEntry>, val position: Int, val cursor: String)

    /** A positional view belongs to one space: its cursors and month index mean nothing in another. */
    private data class ViewKey(val spaceId: String, val filter: TimelineFilter)

    /** Filter views, least recently used first (access order). The current space's All is never evicted. */
    private val views = LinkedHashMap<ViewKey, FilterView>(8, 0.75f, true)

    init {
        spaces.onChange { space -> synchronized(views) { evict { it.spaceId != space.id } } }
    }

    private fun view(filter: TimelineFilter): FilterView = synchronized(views) {
        val space = spaces.value
        val key = ViewKey(space.id, filter)
        val view = views.getOrPut(key) { FilterView(space, filter) }
        val extra = views.keys.count { it.filter != TimelineFilter.All } - MAX_FILTER_VIEWS
        if (extra > 0) {
            val eldest = views.keys.filter { it.filter != TimelineFilter.All && it != key }.take(extra).toSet()
            evict { it in eldest }
        }
        view
    }

    /** Cancels and forgets the views [gone] matches: a late page or index of theirs reaches nobody. */
    private fun evict(gone: (ViewKey) -> Boolean) {
        val entries = views.entries.iterator()
        while (entries.hasNext()) {
            val entry = entries.next()
            if (gone(entry.key)) {
                entry.value.scope.cancel()
                entries.remove()
            }
        }
    }

    companion object {
        /** UI cache key of Todas' first screen (the only cached filter). */
        const val CACHE_KEY = "fotos"

        /** Filter views (besides All) kept alive with their page caches. */
        const val MAX_FILTER_VIEWS = 4

        /** What a bulk action invalidates (a filter's counts may change with every action but `move`). */
        internal fun bulkTopics(action: String): Array<Topic> = when (action) {
            PhotoBulkActions.TRASH -> arrayOf(Topic.TIMELINE, Topic.DRIVE, Topic.TRASH, Topic.SEARCH, Topic.ALBUMS)

            PhotoBulkActions.MOVE -> arrayOf(Topic.TIMELINE_CONTENT, Topic.DRIVE, Topic.SEARCH)

            PhotoBulkActions.ADD_TO_ALBUM -> arrayOf(Topic.TIMELINE, Topic.ALBUMS)

            PhotoBulkActions.FAVORITE, PhotoBulkActions.UNFAVORITE ->
                arrayOf(Topic.TIMELINE, Topic.ALBUMS, Topic.SEARCH)

            else -> arrayOf(Topic.TIMELINE, Topic.SEARCH, Topic.DRIVE)
        }
    }
}
