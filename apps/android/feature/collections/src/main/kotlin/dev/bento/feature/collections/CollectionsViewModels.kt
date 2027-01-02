package dev.bento.feature.collections

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.paging.PagingData
import androidx.paging.cachedIn
import androidx.paging.filter
import androidx.paging.map
import coil3.ImageLoader
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.ApiException
import dev.bento.api.generated.AlbumResponse
import dev.bento.api.generated.TelegramMediaResponse
import dev.bento.api.generated.TrashItemResponse
import dev.bento.data.AlbumsRepository
import dev.bento.data.CurrentSpace
import dev.bento.data.DocumentsRepository
import dev.bento.data.Invalidations
import dev.bento.data.Outcome
import dev.bento.data.SessionRepository
import dev.bento.data.SpacesRepository
import dev.bento.data.TelegramMediaRepository
import dev.bento.data.TimelineEntry
import dev.bento.data.TimelineFilter
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.TrashRepository
import dev.bento.data.attempt
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.feature.photos.AccountSummary
import dev.bento.feature.photos.GridCell
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.UiText
import dev.bento.feature.photos.ViewerSessions
import dev.bento.feature.photos.toGridCells
import dev.bento.strings.R as StringsR
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** Generic load state for list screens. */
sealed interface Loadable<out T> {
    data object Loading : Loadable<Nothing>

    data class Ready<T>(val value: T) : Loadable<T>

    data object Failed : Loadable<Nothing>
}

@HiltViewModel
class CollectionsViewModel @Inject constructor(
    albums: AlbumsRepository,
    private val session: SessionRepository,
    val imageLoader: ImageLoader
) : ViewModel() {
    val albums: Flow<PagingData<AlbumResponse>> = albums.albums().cachedIn(viewModelScope)
    private val _account = MutableStateFlow(AccountSummary(null, AvatarStatus.Idle))
    val account: StateFlow<AccountSummary> = _account.asStateFlow()

    init {
        viewModelScope.launch {
            runCatching { session.account() }.onSuccess { a ->
                _account.value =
                    AccountSummary(
                        a.account?.displayName,
                        if (a.step ==
                            "authorized"
                        ) {
                            AvatarStatus.Idle
                        } else {
                            AvatarStatus.Attention
                        }
                    )
            }
        }
    }
}

/**
 * Album detail (product/android.md §4.8): the album's photos as a positional grid (`filter=album:<id>`, newest first,
 * with day headers) plus its metadata; add/remove with undo, rename, cover, delete.
 */
@HiltViewModel(assistedFactory = AlbumViewModel.Factory::class)
class AlbumViewModel @AssistedInject constructor(
    @Assisted val albumId: String,
    private val albums: AlbumsRepository,
    timeline: TimelineRepository,
    invalidations: Invalidations,
    val actions: MediaActions,
    val imageLoader: ImageLoader,
    val sessions: ViewerSessions
) : ViewModel() {
    @AssistedFactory
    interface Factory {
        fun create(albumId: String): AlbumViewModel
    }

    private val _state = MutableStateFlow<Loadable<AlbumResponse>>(Loadable.Loading)

    /** The album's metadata (title, cover, ids); the photos come from [cells]. */
    val state: StateFlow<Loadable<AlbumResponse>> = _state.asStateFlow()

    /** Photos removed from the album here, hidden until the album pager reloads. */
    private val removed = MutableStateFlow<Set<String>>(emptySet())

    private val pages: Flow<PagingData<TimelineEntry>> =
        combine(timeline.positionalTimeline(TimelineFilter.Album(albumId)).cachedIn(viewModelScope), removed) {
                data,
                gone
            ->
            if (gone.isEmpty()) data else data.filter { it !is TimelineEntry.Photo || it.asset.id !in gone }
        }
    val cells: Flow<PagingData<GridCell>> = pages.map { it.toGridCells(dayHeaders = true) }.cachedIn(viewModelScope)
    val monthCells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(dayHeaders = false)
    }.cachedIn(viewModelScope)

    /** Which album sheet or dialog is open (rename, delete confirmation). */
    private val _dialog = MutableStateFlow<AlbumDialog?>(null)
    val dialog: StateFlow<AlbumDialog?> = _dialog.asStateFlow()

    private val _message = MutableStateFlow<UiText?>(null)
    val message: StateFlow<UiText?> = _message.asStateFlow()

    /** True once the album is deleted: the screen leaves. */
    private val _deleted = MutableStateFlow(false)
    val deleted: StateFlow<Boolean> = _deleted.asStateFlow()

    private val _busy = MutableStateFlow(false)
    val busy: StateFlow<Boolean> = _busy.asStateFlow()

    init {
        actions.bind(viewModelScope)
        load()
        invalidations.topics.filter { Topic.ALBUMS in it }.onEach { load() }.launchIn(viewModelScope)
    }

    /** One metadata call (title, cover); the photos page in through the album filter (no per-photo fetch). */
    fun load() {
        if (_deleted.value) return
        viewModelScope.launch {
            _state.value = try {
                val album = albums.album(albumId)
                removed.value = removed.value.filterTo(HashSet()) { it in album.assetIds }
                Loadable.Ready(album)
            } catch (error: ApiException) {
                if (_state.value is Loadable.Ready) _state.value else Loadable.Failed
            }
        }
    }

    fun remove(ids: List<String>, onUndo: (UiText, dev.bento.data.Undoable) -> Unit) {
        removed.value = removed.value + ids
        viewModelScope.launch {
            try {
                val undos = ids.map { albums.remove(albumId, it) }
                val combined =
                    undos.singleOrNull() ?: dev.bento.data.optimistic({}, {}, {}, { undos.forEach { it.undo() } })
                onUndo(UiText(StringsR.string.collections_album_removed), combined)
            } catch (error: ApiException) {
                removed.value = removed.value - ids.toSet()
            }
        }
    }

    fun showDialog(dialog: AlbumDialog?) {
        _dialog.value = dialog
    }

    fun messageShown() {
        _message.value = null
    }

    /** Renames everywhere; an empty name is refused before any call. */
    fun rename(title: String) {
        val name = title.trim()
        if (name.isEmpty() || _busy.value) return
        val current = (_state.value as? Loadable.Ready)?.value ?: return
        if (name == current.title) {
            _dialog.value = null
            return
        }
        _busy.value = true
        viewModelScope.launch {
            try {
                _state.value = Loadable.Ready(albums.rename(albumId, name))
                _dialog.value = null
                _message.value = UiText(StringsR.string.collections_album_renamed)
            } catch (error: ApiException) {
                _message.value = UiText(StringsR.string.common_error_generic)
            } finally {
                _busy.value = false
            }
        }
    }

    /** The cover is kept on this phone only (the album syncs, its cover does not). */
    fun setCover(assetId: String) {
        if (_state.value !is Loadable.Ready) return
        viewModelScope.launch {
            try {
                _state.value = Loadable.Ready(albums.setCover(albumId, assetId))
                _message.value = UiText(StringsR.string.collections_album_cover_set)
            } catch (error: ApiException) {
                _message.value = UiText(StringsR.string.common_error_generic)
            }
        }
    }

    /** Deletes the album (confirmed in [AlbumDialog.Delete]); the photos stay in Fotos. */
    fun delete() {
        if (_busy.value) return
        _busy.value = true
        viewModelScope.launch {
            try {
                albums.delete(albumId)
                _dialog.value = null
                _deleted.value = true
            } catch (error: ApiException) {
                _dialog.value = null
                _message.value = UiText(StringsR.string.common_error_generic)
            } finally {
                _busy.value = false
            }
        }
    }
}

/** Album actions that need a sheet or a confirmation. */
enum class AlbumDialog { Rename, Delete, PublicLink }

/** "Elige fotos": the whole timeline as a picker (Nuevo álbum, Añadir fotos). */
@HiltViewModel
class LibraryPickerViewModel @Inject constructor(
    timeline: TimelineRepository,
    val actions: MediaActions,
    val imageLoader: ImageLoader
) : ViewModel() {
    val layout = timeline.layout
    val cells: Flow<PagingData<GridCell>> = timeline.sharedPositional.map {
        it.toGridCells(dayHeaders = true)
    }.cachedIn(viewModelScope)
    val monthCells: Flow<PagingData<GridCell>> = timeline.sharedPositional.map {
        it.toGridCells(dayHeaders = false)
    }.cachedIn(viewModelScope)
    private val jump: (Int) -> Unit = { position -> timeline.jumpTo(position) }

    init {
        actions.bind(viewModelScope)
    }

    fun jumpTo(position: Int) = jump(position)
}

/** Library rows of Colecciones backed by a timeline filter. */
enum class MediaFilter(val timeline: TimelineFilter) {
    Favorites(TimelineFilter.Favorites),
    Videos(TimelineFilter.Videos),
    Screenshots(TimelineFilter.Screenshots)
}

/**
 * Favoritos / Videos / Capturas: the positional timeline filtered on the backend
 * (`filter=favorites|videos|screenshots`).
 */
@HiltViewModel(assistedFactory = FilteredViewModel.Factory::class)
class FilteredViewModel @AssistedInject constructor(
    @Assisted val filter: MediaFilter,
    timeline: TimelineRepository,
    val actions: MediaActions,
    val imageLoader: ImageLoader,
    val sessions: ViewerSessions
) : ViewModel() {
    @AssistedFactory
    interface Factory {
        fun create(filter: MediaFilter): FilteredViewModel
    }

    private val pages = timeline.positionalTimeline(filter.timeline).cachedIn(viewModelScope)
    val cells: Flow<PagingData<GridCell>> = pages.map { it.toGridCells(dayHeaders = true) }.cachedIn(viewModelScope)
    val monthCells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(dayHeaders = false)
    }.cachedIn(viewModelScope)

    init {
        actions.bind(viewModelScope)
    }
}

@HiltViewModel
class DocumentsViewModel @Inject constructor(
    private val documents: DocumentsRepository,
    val actions: MediaActions,
    private val timeline: TimelineRepository
) :
    ViewModel() {
    private val _state = MutableStateFlow<Loadable<DocumentsRepository.Result>>(Loadable.Loading)
    val state: StateFlow<Loadable<DocumentsRepository.Result>> = _state.asStateFlow()

    init {
        actions.bind(viewModelScope)
        load()
    }

    fun load() {
        viewModelScope.launch {
            _state.value = try {
                Loadable.Ready(documents.documents())
            } catch (error: ApiException) {
                Loadable.Failed
            }
        }
    }

    /** Opens a document with another app (decrypted copy, after the disclosure). */
    fun open(id: String) {
        viewModelScope.launch {
            val asset = runCatching { timeline.asset(id) }.getOrNull() ?: return@launch
            actions.export(dev.bento.feature.photos.Disclosure.OpenWith) { actions.openWith(asset) }
        }
    }
}

/** One chat's media for Importar de Telegram: kind filter, select all, import in background. */
@HiltViewModel(assistedFactory = TelegramMediaViewModel.Factory::class)
class TelegramMediaViewModel @AssistedInject constructor(
    @Assisted val chatId: Long,
    private val telegram: TelegramMediaRepository
) : ViewModel() {
    @AssistedFactory
    interface Factory {
        fun create(chatId: Long): TelegramMediaViewModel
    }

    data class MediaUi(
        val items: List<TelegramMediaResponse>,
        val nextCursor: String?,
        val loadingMore: Boolean = false
    )

    private val _state = MutableStateFlow<Loadable<MediaUi>>(Loadable.Loading)
    val state: StateFlow<Loadable<MediaUi>> = _state.asStateFlow()
    private val _kind = MutableStateFlow("all")
    val kind: StateFlow<String> = _kind.asStateFlow()
    private val _selected = MutableStateFlow<Set<Long>>(emptySet())
    val selected: StateFlow<Set<Long>> = _selected.asStateFlow()
    private val _done = MutableStateFlow(false)
    val done: StateFlow<Boolean> = _done.asStateFlow()

    init {
        load()
    }

    fun setKind(kind: String) {
        if (kind == _kind.value) return
        _kind.value = kind
        _selected.value = emptySet()
        load()
    }

    fun toggle(id: Long) {
        _selected.value = if (id in _selected.value) _selected.value - id else _selected.value + id
    }

    fun selectAll() {
        val items = (_state.value as? Loadable.Ready)?.value?.items.orEmpty()
        _selected.value = if (_selected.value.size == items.size) emptySet() else items.map { it.messageId }.toSet()
    }

    fun loadMore() {
        val ready = (_state.value as? Loadable.Ready)?.value ?: return
        val cursor = ready.nextCursor ?: return
        if (ready.loadingMore) return
        _state.value = Loadable.Ready(ready.copy(loadingMore = true))
        viewModelScope.launch {
            runCatching { telegram.media(chatId, cursor, _kind.value) }.onSuccess { page ->
                _state.value = Loadable.Ready(MediaUi(ready.items + page.items, page.nextCursor))
            }.onFailure { _state.value = Loadable.Ready(ready.copy(loadingMore = false)) }
        }
    }

    fun import() {
        val ids = _selected.value.toList()
        if (ids.isEmpty()) return
        viewModelScope.launch {
            runCatching { telegram.import(chatId, ids, all = false) }.onSuccess { _done.value = true }
        }
    }

    private fun load() {
        _state.value = Loadable.Loading
        viewModelScope.launch {
            _state.value = try {
                val page = telegram.media(chatId, null, _kind.value)
                Loadable.Ready(MediaUi(page.items, page.nextCursor))
            } catch (error: ApiException) {
                Loadable.Failed
            }
        }
    }
}

/** A trash entry. */
data class TrashItem(
    val id: String,
    val type: String,
    val name: String,
    val sizeBytes: Long,
    val deletedAt: String?,
    val purgeAt: String?,
    val hasThumbnail: Boolean,
    /** Shared spaces only: who sent it to the trash, and the user id of who added it. */
    val deletedBy: String? = null,
    val addedBy: Long? = null
) {
    companion object {
        fun from(item: TrashItemResponse): TrashItem = TrashItem(
            id = item.id,
            type = item.type,
            name = item.name,
            sizeBytes = item.sizeBytes,
            deletedAt = item.deletedAt,
            purgeAt = item.purgeAt,
            hasThumbnail = item.thumbnailUrl != null,
            deletedBy = item.deletedBy?.name,
            addedBy = item.addedBy?.userId
        )

        /** Whole days left before [purgeAt] (0 = today), from [nowMs]. */
        fun daysLeft(purgeAt: String?, nowMs: Long): Int? {
            val instant =
                purgeAt?.let { runCatching { java.time.OffsetDateTime.parse(it).toInstant() }.getOrNull() }
                    ?: return null
            val millis = instant.toEpochMilli() - nowMs
            return (millis / 86_400_000L).toInt().coerceAtLeast(0)
        }
    }
}

@HiltViewModel
class TrashViewModel @Inject constructor(
    private val trash: TrashRepository,
    private val timeline: TimelineRepository,
    private val spaces: SpacesRepository,
    current: CurrentSpace,
    val imageLoader: ImageLoader
) : ViewModel() {
    /** The space this trash belongs to, whatever is on screen when an answer arrives. */
    private val space = current.value
    val items: Flow<PagingData<TrashItem>> = trash.items().map { data -> data.map { TrashItem.from(it) } }
        .cachedIn(viewModelScope)
    private val _summary = MutableStateFlow<TrashRepository.Summary?>(null)
    val summary: StateFlow<TrashRepository.Summary?> = _summary.asStateFlow()
    private val _shared = MutableStateFlow(SharedTrash.of(space, spaces.state.value))

    /** Null in Mi espacio. */
    val shared: StateFlow<SharedTrash?> = _shared.asStateFlow()
    private var people: Job? = null
    private var counting: Job? = null
    private val _message = MutableStateFlow<UiText?>(null)
    val message: StateFlow<UiText?> = _message.asStateFlow()

    init {
        if (!space.isPersonal) loadShared()
    }

    private fun loadShared() {
        spaces.state.onEach { state ->
            _shared.update { known ->
                SharedTrash.of(space, state)?.keeping(known)
            }
        }.launchIn(viewModelScope)
        people = askPeople()
    }

    private fun askPeople(): Job = viewModelScope.launch {
        val members = (attempt { spaces.members(space.id) } as? Outcome.Ok)?.value
        _shared.update { it?.knowing(members) }
    }

    /** Waits for the list of people, and asks for it again when it could not be read. */
    private suspend fun knowsMine(): Boolean {
        fun known() = _shared.value?.knowsMine == true
        if (known()) return true
        people?.join()
        if (!known()) people = askPeople().also { it.join() }
        return known()
    }

    fun messageShown() {
        _message.value = null
    }

    fun loadSummary() {
        counting?.cancel()
        counting = viewModelScope.launch {
            if (space.isPersonal) {
                _summary.value = (attempt { trash.summary(space) } as? Outcome.Ok)?.value
            } else {
                countShared()
            }
        }
    }

    /** What goes and what stays depends on whose each item is, so people come first and then the items. */
    private suspend fun countShared() {
        // Another person may have changed it since: an old count never stands for this one.
        _summary.value = null
        _shared.update { it?.copy(stays = null, countFailed = false) }
        val total = if (knowsMine()) {
            (attempt { trash.summary(space, SHARED_PAGES, ::isTheirs) } as? Outcome.Ok)?.value
        } else {
            null
        }
        _summary.value = total
        _shared.update { it?.copy(stays = total?.stays, countFailed = total == null) }
    }

    private fun isTheirs(item: TrashItemResponse): Boolean = _shared.value?.canPurge(item.addedBy?.userId) == false

    private val _undo = MutableStateFlow<Pair<UiText, dev.bento.data.Undoable>?>(null)

    /** Restoring is reversible too (product/android.md §1.5): `Deshacer` sends it back to the trash. */
    val undo: StateFlow<Pair<UiText, dev.bento.data.Undoable>?> = _undo.asStateFlow()

    fun undoShown() {
        _undo.value = null
    }

    fun restore(ids: List<String>) {
        viewModelScope.launch {
            try {
                val undoable = dev.bento.data.optimistic({
                }, {}, remote = { trash.restore(ids) }, inverse = { timeline.trash(ids) })
                _undo.value = UiText(StringsR.string.collections_trash_restored) to undoable
            } catch (error: ApiException) {
                _message.value = UiText(StringsR.string.common_error_generic)
            }
        }
    }

    fun purge(ids: List<String>) = run(StringsR.string.collections_trash_purged) { trash.purge(ids) }

    fun empty() = run(StringsR.string.collections_trash_emptied) { trash.empty(space) }

    /** [block] returns how many items stayed because they are not this person's to delete. */
    private fun run(done: Int, block: suspend () -> Int) {
        viewModelScope.launch {
            _message.value = when (val result = attempt { block() }) {
                is Outcome.Ok -> if (result.value > 0) keptText(result.value) else UiText(done)

                is Outcome.Err -> if (result.problem.code == PURGE_NOT_ALLOWED) {
                    keptText(1)
                } else {
                    UiText(StringsR.string.common_error_generic)
                }
            }
        }
    }

    private fun keptText(count: Int) =
        UiText(StringsR.plurals.spaces_trash_kept, listOf(count.toString()), plural = true, quantity = count)

    private companion object {
        const val PURGE_NOT_ALLOWED = "space_purge_not_allowed"

        /** Of 200 items: the question names every item that goes. */
        const val SHARED_PAGES = 1_000
    }
}
