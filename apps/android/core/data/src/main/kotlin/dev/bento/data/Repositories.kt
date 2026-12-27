package dev.bento.data

import androidx.paging.Pager
import androidx.paging.PagingConfig
import androidx.paging.PagingData
import androidx.paging.filter
import androidx.paging.map
import dev.bento.api.generated.AlbumCreateRequest
import dev.bento.api.generated.AlbumItemRequest
import dev.bento.api.generated.AlbumPatchRequest
import dev.bento.api.generated.AlbumResponse
import dev.bento.api.generated.AssetMoveRequest
import dev.bento.api.generated.AssetPatchRequest
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.DeviceRemovalPreviewResponse
import dev.bento.api.generated.DeviceRemovalRequest
import dev.bento.api.generated.DeviceRemovalResponse
import dev.bento.api.generated.DeviceRemovalStatusResponse
import dev.bento.api.generated.DeviceRenameRequest
import dev.bento.api.generated.DeviceResponse
import dev.bento.api.generated.DriveItemResponse
import dev.bento.api.generated.FolderCreateRequest
import dev.bento.api.generated.FolderResponse
import dev.bento.api.generated.PhotoBulkRequest
import dev.bento.api.generated.SearchItemResponse
import dev.bento.api.generated.SearchResultType
import dev.bento.api.generated.SettingsResponse
import dev.bento.api.generated.TrashIdsRequest
import dev.bento.api.generated.TrashItemResponse
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull

/** Archivos (Drive): folder listings and file operations. */
class DriveRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val uiCache: UiCache,
    private val scope: CoroutineScope,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    private val overlay = OverlayStore<DriveItemResponse>()

    fun cachedRoot(space: SpaceRef = spaces.value): List<DriveItemResponse>? =
        uiCache.read(CACHE_KEY, DriveItemResponse.serializer(), space)

    fun items(folderId: String?, pageSize: Int = PageSizes.LIST): Flow<PagingData<DriveItemResponse>> {
        val space = spaces.value
        val factory = invalidations.pagingFactory(scope, Topic.DRIVE) {
            CursorPagingSource { cursor, limit ->
                val page = api.driveItems(
                    folderId = folderId,
                    cursor = cursor,
                    limit = limit.toLong(),
                    space = spaces.wire(space)
                )
                if (cursor == null &&
                    folderId == null
                ) {
                    uiCache.write(CACHE_KEY, page.items, DriveItemResponse.serializer(), space = space)
                }
                CursorPage(page.items, page.nextCursor)
            }
        }
        val pages = Pager(
            PagingConfig(pageSize = pageSize, enablePlaceholders = false),
            pagingSourceFactory = factory
        ).flow
        return combine(pages, overlay.changes) { data, changes ->
            data.filter { !overlay.isHidden(it.id, changes) }.map { overlay.apply(it.id, it, changes) }
        }
    }

    /** Drive path of an asset or folder ("/Fotos/2024"), or null when unknown. */
    suspend fun pathOf(id: String): String? {
        val root =
            api.drivePaths(dev.bento.api.generated.DrivePathsRequest(ids = listOf(id))) as? JsonObject ?: return null
        return ((root["paths"] as? JsonObject)?.get(id) as? JsonPrimitive)?.contentOrNull
    }

    /** Subfolders of [folderId] (root when null), for folder pickers; reads up to [maxPages] pages. */
    suspend fun folders(folderId: String?, maxPages: Int = 10): List<DriveItemResponse> {
        val space = spaces.value
        val out = ArrayList<DriveItemResponse>()
        var cursor: String? = null
        repeat(maxPages) {
            val page = api.driveItems(
                folderId = folderId,
                cursor = cursor,
                limit = 200,
                space = spaces.wire(space)
            )
            out += page.items.filter { it.folder != null }
            cursor = page.nextCursor ?: return out
        }
        return out
    }

    suspend fun createFolder(name: String, parentId: String?, space: SpaceRef = spaces.value): FolderResponse =
        api.createFolder(
            FolderCreateRequest(name = name, parentId = parentId, spaceId = spaces.wire(space))
        ).also { invalidations.invalidate(Topic.DRIVE) }

    suspend fun rename(item: DriveItemResponse, name: String): Undoable {
        val previous = item.name
        return optimistic(
            applyLocal = { overlay.replace(item.id, item.copy(name = name)) },
            rollbackLocal = { overlay.clear(item.id) },
            remote = { renameRemote(item, name) },
            inverse = { renameRemote(item, previous) },
            onSettled = { invalidations.invalidate(Topic.DRIVE, Topic.SEARCH) }
        )
    }

    suspend fun move(assetId: String, toFolderId: String?, fromFolderId: String?): Undoable = optimistic(
        applyLocal = { overlay.hide(assetId) },
        rollbackLocal = { overlay.clear(assetId) },
        remote = { api.moveDriveAsset(assetId, AssetMoveRequest(folderId = toFolderId)) },
        inverse = { api.moveDriveAsset(assetId, AssetMoveRequest(folderId = fromFolderId)) },
        onSettled = { invalidations.invalidate(Topic.DRIVE) }
    )

    suspend fun trash(item: DriveItemResponse): Undoable = optimistic(
        applyLocal = { overlay.hide(item.id) },
        rollbackLocal = { overlay.clear(item.id) },
        remote = { if (item.folder != null) api.deleteFolder(item.id) else api.deleteAsset(item.id) },
        inverse = { api.restoreTrash(TrashIdsRequest(ids = listOf(item.id))) },
        onSettled = { invalidations.invalidate(Topic.DRIVE, Topic.TRASH, Topic.TIMELINE, Topic.SEARCH) }
    )

    private suspend fun renameRemote(item: DriveItemResponse, name: String) {
        if (item.folder != null) {
            api.updateFolder(item.id, dev.bento.api.generated.FolderPatchRequest(name = name))
        } else {
            api.renameDriveAsset(item.id, AssetPatchRequest(name = name))
        }
    }

    companion object {
        const val CACHE_KEY = "archivos"
    }
}

/** Search filters (`GET /api/search`). */
data class SearchQuery(
    val text: String,
    val type: SearchResultType? = null,
    val folderId: String? = null,
    val dateFrom: String? = null,
    val dateTo: String? = null,
    /** "Todos mis espacios": every mounted space instead of the current one. */
    val allSpaces: Boolean = false
)

class SearchRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val scope: CoroutineScope,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    fun search(query: SearchQuery, pageSize: Int = PageSizes.SEARCH): Flow<PagingData<SearchItemResponse>> {
        val space = if (query.allSpaces) SpaceRef.ALL else spaces.wire()
        val factory = invalidations.pagingFactory(scope, Topic.SEARCH) {
            CursorPagingSource { cursor, limit ->
                val page = api.search(
                    q = query.text,
                    type = query.type,
                    folderId = query.folderId,
                    dateFrom = query.dateFrom,
                    dateTo = query.dateTo,
                    limit = limit.coerceAtMost(MAX_LIMIT).toLong(),
                    cursor = cursor,
                    space = space
                )
                CursorPage(page.items, page.nextCursor)
            }
        }
        return Pager(
            PagingConfig(
                pageSize = pageSize.coerceAtMost(MAX_LIMIT),
                initialLoadSize = pageSize.coerceAtMost(MAX_LIMIT),
                enablePlaceholders = false
            ),
            pagingSourceFactory = factory
        ).flow
    }

    private companion object {
        const val MAX_LIMIT = 100
    }
}

class AlbumsRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val scope: CoroutineScope,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    fun albums(pageSize: Int = PageSizes.LIST): Flow<PagingData<AlbumResponse>> {
        val space = spaces.wire()
        val factory = invalidations.pagingFactory(scope, Topic.ALBUMS) {
            CursorPagingSource { cursor, limit ->
                val page = api.listAlbums(cursor = cursor, limit = limit.toLong(), space = space)
                CursorPage(page.items, page.nextCursor)
            }
        }
        return Pager(PagingConfig(pageSize = pageSize, enablePlaceholders = false), pagingSourceFactory = factory).flow
    }

    suspend fun album(albumId: String): AlbumResponse = api.albumDetail(albumId)

    /**
     * Albums of [space] that contain [assetId] (viewer info sheet; the backend has no reverse lookup, albums are few).
     */
    suspend fun albumsContaining(
        assetId: String,
        maxPages: Int = 10,
        space: SpaceRef = spaces.value
    ): List<AlbumResponse> {
        val out = ArrayList<AlbumResponse>()
        var cursor: String? = null
        repeat(maxPages) {
            val page = page(cursor, space = space)
            out += page.items.filter { assetId in it.assetIds }
            cursor = page.nextCursor ?: return out
        }
        return out
    }

    /** One page of albums (sheets that list every album without Paging). */
    suspend fun page(cursor: String?, limit: Int = 100, space: SpaceRef = spaces.value): CursorPage<AlbumResponse> =
        api.listAlbums(cursor = cursor, limit = limit.toLong(), space = spaces.wire(space))
            .let { CursorPage(it.items, it.nextCursor) }

    suspend fun create(title: String): AlbumResponse =
        api.createAlbum(AlbumCreateRequest(title = title, spaceId = spaces.wire())).also {
            invalidations.invalidate(Topic.ALBUMS)
        }

    /** Renames the album on every device (the title syncs, last writer wins). */
    suspend fun rename(
        albumId: String,
        title: String
    ): AlbumResponse = api.updateAlbum(albumId, AlbumPatchRequest(title = title)).also {
        invalidations.invalidate(Topic.ALBUMS, Topic.SEARCH)
    }

    /** Picks the album's cover; it is kept on this phone only (`cover_asset_id` does not sync). */
    suspend fun setCover(albumId: String, assetId: String): AlbumResponse =
        api.updateAlbum(albumId, AlbumPatchRequest(coverAssetId = assetId)).also {
            invalidations.invalidate(Topic.ALBUMS)
        }

    /** Deletes the album everywhere; its photos stay in the library. */
    suspend fun delete(albumId: String) {
        api.deleteAlbum(albumId)
        invalidations.invalidate(Topic.ALBUMS, Topic.SEARCH)
    }

    suspend fun add(albumId: String, assetId: String): Undoable = optimistic(
        applyLocal = {},
        rollbackLocal = {},
        remote = { api.addAlbumItem(albumId, AlbumItemRequest(assetId)) },
        inverse = { api.removeAlbumItem(albumId, assetId) },
        onSettled = { invalidations.invalidate(*ALBUM_ITEMS) }
    )

    /** Adds several photos (selection bar, album picker) with one undo; already-present photos stay. */
    suspend fun addAll(albumId: String, assetIds: List<String>): Undoable {
        val before = api.albumDetail(albumId).assetIds.toSet()
        val added = assetIds.filterNot { it in before }
        return optimistic(
            applyLocal = {},
            rollbackLocal = {},
            remote = {
                if (added.isNotEmpty()) {
                    api.bulkPhotoAction(
                        PhotoBulkRequest(action = PhotoBulkActions.ADD_TO_ALBUM, albumId = albumId, assetIds = added)
                    )
                }
            },
            inverse = { added.forEach { api.removeAlbumItem(albumId, it) } },
            onSettled = { invalidations.invalidate(*ALBUM_ITEMS) }
        )
    }

    /** Nuevo álbum: create it, then add the picked photos. */
    suspend fun createWith(title: String, assetIds: List<String>): AlbumResponse {
        val album = api.createAlbum(AlbumCreateRequest(title = title, spaceId = spaces.wire()))
        var latest = album
        assetIds.forEach { latest = api.addAlbumItem(album.id, AlbumItemRequest(it)) }
        invalidations.invalidate(*ALBUM_ITEMS)
        return latest
    }

    suspend fun remove(albumId: String, assetId: String): Undoable = optimistic(
        applyLocal = {},
        rollbackLocal = {},
        remote = { api.removeAlbumItem(albumId, assetId) },
        inverse = { api.addAlbumItem(albumId, AlbumItemRequest(assetId)) },
        onSettled = { invalidations.invalidate(*ALBUM_ITEMS) }
    )

    private companion object {
        /** Album membership changed: the album list and the album's positional view (`album:<id>` counts). */
        val ALBUM_ITEMS = arrayOf(Topic.ALBUMS, Topic.TIMELINE)
    }
}

/** Papelera. */
class TrashRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val scope: CoroutineScope,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    fun items(pageSize: Int = PageSizes.LIST): Flow<PagingData<TrashItemResponse>> {
        val space = spaces.wire()
        val factory = invalidations.pagingFactory(scope, Topic.TRASH) {
            CursorPagingSource { cursor, limit ->
                val page = api.listTrash(cursor = cursor, limit = limit.toLong(), space = space)
                CursorPage(page.items, page.nextCursor)
            }
        }
        return Pager(PagingConfig(pageSize = pageSize, enablePlaceholders = false), pagingSourceFactory = factory).flow
    }

    /** What `Vaciar papelera` deletes, and how many items of a shared space it leaves because they are of others. */
    data class Summary(val count: Int = 0, val bytes: Long = 0, val stays: Int = 0)

    /** For the `Vaciar papelera` confirmation, reading at most [maxPages] pages. [stays]: items it may not delete. */
    suspend fun summary(
        space: SpaceRef = spaces.value,
        maxPages: Int = 40,
        stays: (TrashItemResponse) -> Boolean = { false }
    ): Summary {
        val wire = spaces.wire(space)
        var cursor: String? = null
        var total = Summary()
        repeat(maxPages) {
            val page = api.listTrash(cursor = cursor, limit = 200, space = wire)
            val (kept, gone) = page.items.partition(stays)
            total = Summary(
                total.count + gone.size,
                total.bytes + gone.sumOf { it.sizeBytes },
                total.stays + kept.size
            )
            cursor = page.nextCursor ?: return total
        }
        return total
    }

    suspend fun restore(ids: List<String>) {
        api.restoreTrash(TrashIdsRequest(ids = ids))
        invalidations.invalidate(Topic.TRASH, Topic.TIMELINE, Topic.DRIVE, Topic.SEARCH)
    }

    /** Returns how many stayed: in a shared space only whoever added them or its organizer can delete them. */
    suspend fun purge(ids: List<String>): Int {
        val answer = api.purgeTrash(TrashIdsRequest(ids = ids))
        invalidations.invalidate(Topic.TRASH)
        return answer.kept()
    }

    /** Empties [space]'s trash only (the space on screen when the person confirmed). Returns how many stayed. */
    suspend fun empty(space: SpaceRef = spaces.value): Int {
        val answer = api.emptyTrash(space = spaces.wire(space))
        invalidations.invalidate(Topic.TRASH)
        return answer.kept()
    }

    /** `{purged, deferred, kept}` (untyped in the schema). */
    private fun JsonElement.kept(): Int = ((this as? JsonObject)?.get("kept") as? JsonPrimitive)?.intOrNull ?: 0
}

/** Cuenta y actividad: the activity feed and sync status. */
class ActivityRepository(private val api: BentoEndpoints) {
    /** `/api/activity` (untyped in the schema today). */
    suspend fun activity(): JsonObject = api.getActivity() as? JsonObject ?: JsonObject(emptyMap())

    suspend fun syncStatus() = api.syncStatus()

    suspend fun syncNow() = api.syncNow()

    suspend fun jobs(cursor: String? = null) = api.listJobs(cursor = cursor)

    suspend fun retryJob(jobId: String) = api.retryJob(jobId)
}

class DevicesRepository(private val api: BentoEndpoints, private val invalidations: Invalidations) {
    suspend fun devices(
        includeRemoved: Boolean = false
    ): List<DeviceResponse> = api.listDevices(includeRemoved = includeRemoved).items

    suspend fun rename(deviceId: String, name: String): DeviceResponse =
        api.renameDevice(deviceId, DeviceRenameRequest(name)).also { invalidations.invalidate(Topic.DEVICES) }

    suspend fun removalPreview(deviceId: String): DeviceRemovalPreviewResponse = api.previewDeviceRemoval(deviceId)

    /** The step the running removal is on; `remove` only answers once every step is done. */
    suspend fun removalStatus(): DeviceRemovalStatusResponse = api.deviceRemovalStatus()

    suspend fun remove(deviceId: String, excludeDeviceIds: List<String>? = null): DeviceRemovalResponse =
        api.removeDevice(deviceId, DeviceRemovalRequest(excludeDeviceIds)).also {
            invalidations.invalidate(Topic.DEVICES)
        }

    suspend fun acknowledge(deviceId: String): DeviceResponse =
        api.acknowledgeDevice(deviceId).also { invalidations.invalidate(Topic.DEVICES) }
}

class SettingsRepository(private val api: BentoEndpoints, private val invalidations: Invalidations) {
    suspend fun public(): SettingsResponse = api.publicSettings()

    suspend fun values(): JsonObject = api.settingsValues()

    /** `PATCH /api/settings/values` with the revision read from [values] (409 on a concurrent edit). */
    suspend fun patch(request: dev.bento.api.generated.SettingsPatchRequest): JsonElement =
        api.patchSettings(request).also { invalidations.invalidate(Topic.SETTINGS) }

    /** Usage statistics: level and whether the environment fixes it (`/api/telemetry`). */
    suspend fun telemetry(): dev.bento.api.generated.TelemetryResponse = api.getTelemetry()

    suspend fun setTelemetry(on: Boolean): dev.bento.api.generated.TelemetryResponse =
        api.setTelemetry(dev.bento.api.generated.TelemetryLevelRequest(level = if (on) "minimal" else "off"))
}

/** Account + vault state; binds the UI cache to the active vault. */
class SessionRepository(
    private val api: BentoEndpoints,
    private val uiCache: UiCache,
    private val invalidations: Invalidations,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    private val _vaultId = MutableStateFlow(uiCache.currentVault())
    val vaultId: StateFlow<String?> = _vaultId.asStateFlow()

    suspend fun account() = api.accountStatus()

    /** Reads `/api/vault`; a different vault than the cached one clears the UI cache. */
    suspend fun vault() = api.vaultStatus().also { status ->
        uiCache.bindVault(status.vaultId)
        if (_vaultId.value != status.vaultId) {
            // Another vault: its shared spaces are not this one's. The first answer after an install changes nothing.
            if (_vaultId.value != null) spaces.reset()
            _vaultId.value = status.vaultId
            invalidations.invalidateAll()
        }
    }

    suspend fun logOut() = api.logOut().also {
        uiCache.clear()
        spaces.reset()
        _vaultId.value = null
        invalidations.invalidateAll()
    }
}
