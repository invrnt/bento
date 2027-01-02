package dev.bento.feature.viewer

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import androidx.annotation.OptIn
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.paging.Pager
import androidx.paging.PagingConfig
import androidx.paging.PagingData
import androidx.paging.PagingSource
import androidx.paging.PagingState
import androidx.paging.cachedIn
import androidx.paging.filter
import androidx.paging.map
import coil3.ImageLoader
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import dev.bento.api.ApiException
import dev.bento.api.AssetPaths
import dev.bento.api.BentoMediaUris
import dev.bento.api.BinaryEndpoints
import dev.bento.api.bentoDataSourceFactory
import dev.bento.api.di.LoopbackClient
import dev.bento.api.generated.AlbumResponse
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.PhotoFaceResponse
import dev.bento.api.generated.SpaceSocialResponse
import dev.bento.data.AlbumsRepository
import dev.bento.data.DriveRepository
import dev.bento.data.Invalidations
import dev.bento.data.OverlayStore
import dev.bento.data.PeopleRepository
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.TimelineEntry
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.Undoable
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineState
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.UiText
import dev.bento.feature.photos.ViewerSessions
import dev.bento.feature.photos.ViewerSource
import dev.bento.feature.photos.date.EditDateResult
import dev.bento.strings.R as StringsR
import java.nio.ByteBuffer
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient

/** Route arguments: the asset, its position in the source, and the grid's session token (null: timeline). */
data class ViewerArgs(val assetId: String, val position: Int, val session: String?)

/** Everything the info sheet shows beyond the DTO (loaded when it opens). */
data class ViewerInfo(
    val assetId: String,
    val exif: ExifSummary? = null,
    val folderPath: String? = null,
    val albums: List<AlbumResponse> = emptyList(),
    val pinned: Boolean? = null,
    val loaded: Boolean = false,
    /** `GET /photos/{id}`: the only response with `sources` and `previous_version_id`. */
    val detail: AssetResponse? = null,
    /** The people and pets in it (personal library only). */
    val faces: List<PhotoFaceResponse> = emptyList()
)

/** A reversible viewer edit (date, rotation): the snackbar offers `Deshacer` for 6 s. */
class ViewerUndo(val message: UiText, val undo: Undoable)

@OptIn(UnstableApi::class)
@HiltViewModel(assistedFactory = ViewerViewModel.Factory::class)
class ViewerViewModel @AssistedInject constructor(
    @Assisted val args: ViewerArgs,
    private val timeline: TimelineRepository,
    private val albums: AlbumsRepository,
    private val drive: DriveRepository,
    private val exif: ExifReader,
    private val sessions: ViewerSessions,
    @ApplicationContext private val context: Context,
    @LoopbackClient private val client: OkHttpClient,
    private val engine: BentoEngine,
    private val binary: BinaryEndpoints,
    private val invalidations: Invalidations,
    private val spaces: SpacesRepository,
    private val photoPeople: PeopleRepository,
    val actions: MediaActions,
    val imageLoader: ImageLoader
) : ViewModel() {
    @AssistedFactory
    interface Factory {
        fun create(args: ViewerArgs): ViewerViewModel
    }

    init {
        actions.bind(viewModelScope)
    }

    private val source: ViewerSource? = if (args.session == null &&
        args.position >= 0
    ) {
        ViewerSource.Timeline
    } else {
        sessions.source(args.session)
    }

    /** Pages of the current collection (placeholders for the whole timeline), with optimistic edits applied. */
    val pages: Flow<PagingData<AssetResponse>> = when (val s = source) {
        ViewerSource.Timeline -> timeline.sharedPositional.map { data ->
            data.filter { it is TimelineEntry.Photo }.map { (it as TimelineEntry.Photo).asset }
        }

        is ViewerSource.Snapshot -> combine(flowOf(s.assets), timeline.overlayChanges) { list, changes ->
            PagingData.from(list.filterNot { changes[it.id] is OverlayStore.Change.Hide }.map(timeline::current))
        }

        is ViewerSource.Ids -> combine(
            Pager(PagingConfig(pageSize = 20, initialLoadSize = 20, enablePlaceholders = true)) {
                IdsPagingSource(s.ids, args.position) { id -> timeline.asset(id) }
            }.flow,
            timeline.overlayChanges
        ) { data, changes -> data.filter { changes[it.id] !is OverlayStore.Change.Hide }.map(timeline::current) }

        null -> combine(
            flow {
                emit(runCatching { timeline.asset(args.assetId) }.getOrNull())
            },
            timeline.overlayChanges
        ) { asset, changes ->
            PagingData.from(
                listOfNotNull(
                    asset?.takeIf {
                        changes[it.id] !is OverlayStore.Change.Hide
                    }?.let(timeline::current)
                )
            )
        }
    }.cachedIn(viewModelScope)

    /** Initial page: the tile's position (timeline/snapshot order), or the asset's index in a snapshot. */
    val initialPage: Int = when (val s = source) {
        is ViewerSource.Snapshot -> s.assets.indexOfFirst { it.id == args.assetId }.coerceAtLeast(0)
        null -> 0
        else -> args.position.coerceAtLeast(0)
    }

    /** The tapped asset (first frame before pages arrive), when the grid handed it over. */
    val opening: AssetResponse? =
        sessions.opening(args.assetId)
            ?: (source as? ViewerSource.Snapshot)?.assets?.firstOrNull { it.id == args.assetId }

    /** Page count known up front (the pager exists at the right page on the first frame). */
    val expectedCount: Int = when (val s = source) {
        ViewerSource.Timeline -> timeline.layout.value.total
        is ViewerSource.Snapshot -> s.assets.size
        is ViewerSource.Ids -> s.ids.size
        null -> 1
    }

    private val _info = MutableStateFlow<ViewerInfo?>(null)
    val info: StateFlow<ViewerInfo?> = _info.asStateFlow()

    private val _message = MutableStateFlow<UiText?>(null)
    val message: StateFlow<UiText?> = _message.asStateFlow()

    fun messageShown() {
        _message.value = null
    }

    /** The page settled on [asset] at [position]: remember it for the way back to the grid. */
    fun onCurrent(asset: AssetResponse, position: Int) {
        sessions.reportPosition(asset.id, position)
        if (_info.value?.assetId != asset.id) _info.value = null
        loadSocial(asset)
    }

    // Likes and comments (shared spaces) -----------------------------------------------------------------------

    private val _social = MutableStateFlow<SocialUi?>(null)

    /** Likes and comments of the page on screen; null in Mi espacio or until they load. */
    val social: StateFlow<SocialUi?> = _social.asStateFlow()

    private var people: Pair<String, Map<Long, String>>? = null

    private fun loadSocial(asset: AssetResponse) {
        val spaceId = asset.spaceId.takeUnless { it == SpaceRef.PERSONAL_ID }
        if (_social.value?.assetId != asset.id) _social.value = null
        if (spaceId == null) return
        viewModelScope.launch {
            val loaded = runCatching { spaces.social(spaceId, asset.id) }.getOrNull() ?: return@launch
            val names = peopleOf(spaceId)
            _social.value = SocialUi(asset.id, spaceId, loaded, names)
        }
    }

    private suspend fun peopleOf(spaceId: String): Map<Long, String> {
        people?.takeIf { it.first == spaceId }?.let { return it.second }
        val names = runCatching { spaces.members(spaceId, includeFormer = true) }.getOrNull()
            ?.associate { it.userId to it.name } ?: return emptyMap()
        people = spaceId to names
        return names
    }

    private fun changeSocial(change: suspend (SocialUi) -> SpaceSocialResponse) {
        val ui = _social.value ?: return
        if (ui.busy) return
        _social.value = ui.copy(busy = true)
        viewModelScope.launch {
            val result = runCatching { change(ui) }
            val now = _social.value?.takeIf { it.assetId == ui.assetId } ?: return@launch
            _social.value = result.fold(
                onSuccess = { now.copy(social = it, busy = false, error = null) },
                onFailure = { failure ->
                    val limit = (failure as? ApiException.Http)?.status == HTTP_TOO_MANY_REQUESTS
                    now.copy(busy = false, error = if (limit) SocialError.Limit else SocialError.Other)
                }
            )
        }
    }

    fun toggleLike() = changeSocial { spaces.setLike(it.spaceId, it.assetId, !it.social.likes.likedByMe) }

    fun addComment(text: String) = changeSocial { spaces.addComment(it.spaceId, it.assetId, text) }

    fun editComment(commentId: String, text: String) =
        changeSocial { spaces.editComment(it.spaceId, commentId, text) }

    fun deleteComment(commentId: String) = changeSocial { spaces.deleteComment(it.spaceId, commentId) }

    /** Read every time the info opens: someone may have been named since. */
    private fun loadFaces(asset: AssetResponse) {
        if (asset.spaceId != SpaceRef.PERSONAL_ID) return
        viewModelScope.launch {
            val faces = runCatching { photoPeople.photoFaces(asset.id) }.getOrNull() ?: return@launch
            _info.value = _info.value?.takeIf { it.assetId == asset.id }?.copy(faces = faces) ?: return@launch
        }
    }

    fun loadInfo(asset: AssetResponse, locale: Locale, force: Boolean = false) {
        loadFaces(asset)
        if (!force && _info.value?.assetId == asset.id && _info.value?.loaded == true) return
        val keep = _info.value?.takeIf { it.assetId == asset.id }
        _info.value = keep ?: ViewerInfo(asset.id)
        viewModelScope.launch {
            coroutineScope {
                // The backend's summary first; the original's header is read here only when it is already on the phone.
                val exifJob = async {
                    asset.exif?.let { ExifSummary.from(it, locale) }
                        ?: if (asset.locallyAvailable) exif.read(asset, locale) else null
                }
                val pathJob = async { runCatching { drive.pathOf(asset.id) }.getOrNull() }
                val albumsJob = async {
                    runCatching {
                        albums.albumsContaining(asset.id, space = SpaceRef(asset.spaceId))
                    }.getOrDefault(emptyList())
                }
                val detailJob = async { runCatching { timeline.asset(asset.id) }.getOrNull() }
                val (exifValue, path, inAlbums, detail) = awaitAll(exifJob, pathJob, albumsJob, detailJob)
                @Suppress("UNCHECKED_CAST")
                if (_info.value?.assetId == asset.id) {
                    _info.value =
                        ViewerInfo(
                            asset.id,
                            exifValue as ExifSummary?,
                            path as String?,
                            inAlbums as List<AlbumResponse>,
                            _info.value?.pinned,
                            loaded = true,
                            detail = detail as AssetResponse?,
                            faces = _info.value?.faces.orEmpty()
                        )
                }
            }
        }
    }

    fun setOffline(asset: AssetResponse, pinned: Boolean) {
        viewModelScope.launch {
            try {
                val now = timeline.setOffline(asset.id, pinned)
                _info.value =
                    (_info.value?.takeIf { it.assetId == asset.id } ?: ViewerInfo(asset.id)).copy(pinned = now)
                if (now) _message.value = UiText(StringsR.string.viewer_offline_saved)
            } catch (error: ApiException) {
                _message.value = UiText(StringsR.string.common_error_generic)
            }
        }
    }

    // --- Edits (date, rotation) ----------------------------------------------------------------------------------

    private val _undo = MutableStateFlow<ViewerUndo?>(null)
    val undo: StateFlow<ViewerUndo?> = _undo.asStateFlow()

    fun undoShown() {
        _undo.value = null
    }

    private val _rotations = MutableStateFlow<Map<String, Int>>(emptyMap())

    /** Rotation overrides applied on screen right away (the page and the shared-element thumbnail), by asset id. */
    val rotations: StateFlow<Map<String, Int>> = _rotations.asStateFlow()

    private fun rotationOf(asset: AssetResponse): Int = _rotations.value[asset.id] ?: Rotation.normalize(asset.rotation)

    private fun setRotation(id: String, degrees: Int?) {
        _rotations.value = if (degrees == null) _rotations.value - id else _rotations.value + (id to degrees)
    }

    /** `Editar fecha y hora` on one photo; a relative shift is applied to its own wall time. */
    fun editDate(asset: AssetResponse, result: EditDateResult, locale: Locale) {
        val (takenLocal, offset) = when (result) {
            is EditDateResult.Set -> result.takenLocal to result.offsetMin

            is EditDateResult.Shift -> (
                asset.takenLocal?.let {
                    CaptureLine.shift(it, result.deltaMinutes)
                } ?: return
                ) to
                asset.takenOffsetMin?.toInt()
        }
        viewModelScope.launch {
            try {
                val undoable = timeline.editDate(asset.id, takenLocal, offset)
                loadInfo(asset, locale, force = true)
                _undo.value = ViewerUndo(
                    UiText(StringsR.string.viewer_date_changed),
                    dev.bento.data.optimistic({}, {}, {}, {
                        undoable.undo()
                        loadInfo(asset, locale, force = true)
                    })
                )
            } catch (error: ApiException) {
                _message.value = UiText(StringsR.string.common_error_generic)
            }
        }
    }

    /** `Girar`: a quarter turn clockwise, metadata only (synced, no re-encode). */
    fun rotate(asset: AssetResponse) {
        val before = rotationOf(asset)
        setRotation(asset.id, Rotation.next(before))
        viewModelScope.launch {
            try {
                val undoable = timeline.rotate(asset.id, Rotation.STEP)
                _undo.value = ViewerUndo(
                    UiText(StringsR.string.viewer_rotated),
                    dev.bento.data.optimistic({}, {}, {}, {
                        setRotation(asset.id, before)
                        undoable.undo()
                    })
                )
            } catch (error: ApiException) {
                setRotation(asset.id, before)
                _message.value = UiText(StringsR.string.common_error_generic)
            }
        }
    }

    // --- Editor (docs/design/photo-editor.md) ---------------------------------------------------------------------

    /**
     * The photo to edit, decoded upright at up to [EDITOR_MAX_SIDE] px on its longer side: the original file when it
     * can be read, else the preview.
     */
    suspend fun loadForEditing(asset: AssetResponse): Bitmap? {
        val original = runCatching { binary.downloadBytes(asset.id) }.getOrNull()?.let { decodeForEditing(it) }
        if (original != null) return original
        val preview = runCatching { binary.previewBytes(asset.id) }.getOrNull() ?: return null
        return decodeForEditing(preview)
    }

    /** Stores the edited copy next to the original; the grid refreshes and the snackbar confirms. */
    suspend fun saveEditedCopy(asset: AssetResponse, bytes: ByteArray, fileName: String, mimeType: String): Boolean =
        try {
            binary.saveEditedCopy(asset.id, fileName, mimeType, bytes)
            invalidations.invalidate(Topic.TIMELINE, Topic.SEARCH)
            _message.value = UiText(StringsR.string.editor_saved)
            true
        } catch (error: ApiException) {
            false
        }

    private suspend fun decodeForEditing(bytes: ByteArray): Bitmap? = withContext(Dispatchers.Default) {
        runCatching {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(bytes))) { decoder, info, _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val longest = maxOf(info.size.width, info.size.height)
                if (longest > EDITOR_MAX_SIDE) {
                    val scale = EDITOR_MAX_SIDE.toFloat() / longest
                    decoder.setTargetSize(
                        (info.size.width * scale).toInt().coerceAtLeast(1),
                        (info.size.height * scale).toInt().coerceAtLeast(1)
                    )
                }
            }
        }.getOrNull()
    }

    // --- Motion Photo --------------------------------------------------------------------------------------------

    private var motionExo: ExoPlayer? = null
    private var motionId: String? = null

    /** A second, silent player for Motion Photo clips (looped; never takes audio focus). */
    val motionPlayer: ExoPlayer
        get() = motionExo ?: ExoPlayer.Builder(context)
            .setMediaSourceFactory(
                DefaultMediaSourceFactory(
                    bentoDataSourceFactory(client) {
                        engine.state.value as? EngineState.Ready
                    }
                )
            )
            .build()
            .apply {
                volume = 0f
                repeatMode = Player.REPEAT_MODE_ALL
                trackSelectionParameters =
                    trackSelectionParameters.buildUpon().setTrackTypeDisabled(C.TRACK_TYPE_AUDIO, true).build()
            }
            .also { motionExo = it }

    /** Streams `/assets/{id}/motion` (Range) through the loopback client, which signs only the engine's origin. */
    fun playMotion(asset: AssetResponse) {
        val ready = engine.state.value as? EngineState.Ready ?: return
        if (motionId != asset.id) {
            motionId = asset.id
            motionPlayer.setMediaItem(
                MediaItem.Builder()
                    .setUri(ready.baseUrl + AssetPaths.motionUrl(asset.id))
                    .setMimeType(MimeTypes.VIDEO_MP4)
                    .setMediaId("motion:${asset.id}")
                    .build()
            )
            motionPlayer.prepare()
        }
        motionPlayer.seekTo(0)
        motionPlayer.playWhenReady = true
    }

    fun stopMotion() {
        motionExo?.pause()
    }

    // --- Video ---------------------------------------------------------------------------------------------------

    private var exo: ExoPlayer? = null

    /**
     * One player for the viewer (survives rotation and PiP), streaming `/content` or the playback copy with Range
     * through the loopback.
     */
    val player: ExoPlayer
        get() = exo ?: ExoPlayer.Builder(context)
            .setMediaSourceFactory(
                DefaultMediaSourceFactory(
                    bentoDataSourceFactory(client) {
                        engine.state.value as? EngineState.Ready
                    }
                )
            )
            .setAudioAttributes(
                AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MOVIE).build(),
                true
            )
            .setHandleAudioBecomingNoisy(true)
            .build()
            .also {
                it.addListener(playbackFallback)
                exo = it
            }

    private var playingAsset: AssetResponse? = null
    private var playingSource: VideoSource? = null

    /** Videos whose playback copy failed to load in this viewer: they play the original from then on. */
    private val failedCopies = mutableSetOf<String>()

    /** A copy that fails to load (missing, corrupt, unsupported) falls back to the original once, where it was. */
    private val playbackFallback = object : Player.Listener {
        override fun onPlayerError(error: PlaybackException) {
            val asset = playingAsset ?: return
            val next = VideoSources.fallback(playingSource) ?: return
            failedCopies += asset.id
            val current = exo ?: return
            loadVideo(asset, next, startMs = current.currentPosition, autoplay = current.playWhenReady)
        }
    }

    fun prepareVideo(asset: AssetResponse, autoplay: Boolean) {
        if (playingAsset?.id == asset.id) return
        val source = VideoSources.choose(asset.locallyAvailable, asset.playbackUrl, asset.id in failedCopies)
        loadVideo(asset, source, startMs = 0, autoplay = autoplay)
    }

    private fun loadVideo(asset: AssetResponse, source: VideoSource, startMs: Long, autoplay: Boolean) {
        playingAsset = asset
        playingSource = source
        val item = when (source) {
            VideoSource.ORIGINAL ->
                MediaItem.Builder().setUri(BentoMediaUris.asset(asset.id)).setMimeType(asset.mimeType)

            VideoSource.PLAYBACK ->
                MediaItem.Builder().setUri(BentoMediaUris.playback(asset.id)).setMimeType(MimeTypes.VIDEO_MP4)
        }
        player.setMediaItem(item.setMediaId(asset.id).build(), startMs.coerceAtLeast(0))
        player.prepare()
        player.playWhenReady = autoplay
    }

    fun stopVideo() {
        playingAsset = null
        playingSource = null
        exo?.stop()
        exo?.clearMediaItems()
    }

    override fun onCleared() {
        exo?.release()
        exo = null
        motionExo?.release()
        motionExo = null
    }
}

/** Pages over a fixed list of ids (album order), loading each asset by id; placeholders keep the count exact. */
internal class IdsPagingSource(
    private val ids: List<String>,
    private val initial: Int,
    private val fetch: suspend (String) -> AssetResponse
) : PagingSource<Int, AssetResponse>() {
    override val jumpingSupported: Boolean = true

    override suspend fun load(params: LoadParams<Int>): LoadResult<Int, AssetResponse> = try {
        val start = when (params) {
            is LoadParams.Refresh -> (params.key ?: initial).coerceIn(0, (ids.size - 1).coerceAtLeast(0))
            is LoadParams.Append -> params.key
            is LoadParams.Prepend -> (params.key - params.loadSize).coerceAtLeast(0)
        }
        val end = when (params) {
            is LoadParams.Prepend -> params.key
            else -> (start + params.loadSize).coerceAtMost(ids.size)
        }
        val assets =
            coroutineScope {
                ids.subList(start, end).map { id -> async { runCatching { fetch(id) }.getOrNull() } }.awaitAll()
            }
        LoadResult.Page(
            data = assets.filterNotNull(),
            prevKey = start.takeIf { it > 0 },
            nextKey = end.takeIf { it < ids.size },
            itemsBefore = start,
            itemsAfter = ids.size - end
        )
    } catch (error: ApiException) {
        LoadResult.Error(error)
    }

    override fun getRefreshKey(state: PagingState<Int, AssetResponse>): Int? = state.anchorPosition
}

/** Longest side the editor works at (a 12 MP photo stays sharp; memory stays bounded). */
private const val EDITOR_MAX_SIDE = 3072

private const val HTTP_TOO_MANY_REQUESTS = 429
