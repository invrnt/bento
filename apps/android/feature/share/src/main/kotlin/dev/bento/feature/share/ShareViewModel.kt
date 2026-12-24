package dev.bento.feature.share

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.ApiException
import dev.bento.api.generated.AlbumResponse
import dev.bento.api.generated.BentoEndpoints
import dev.bento.data.CurrentSpace
import dev.bento.data.SpaceRef
import dev.bento.data.upload.PickedContent
import dev.bento.data.upload.UploadCoordinator
import dev.bento.data.upload.UploadTarget
import dev.bento.feature.files.Destination
import dev.bento.feature.files.DisplayNames
import dev.bento.feature.files.FilesPreferences
import dev.bento.feature.files.FilesRepository
import dev.bento.feature.files.FolderBrowser
import dev.bento.feature.files.recentDestinations
import javax.inject.Inject
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Writes a shared text/URL as a `.txt` note Bento then imports (the file is only a hand-off copy). */
fun interface NoteStore {
    /** Returns a URI the import can open. */
    fun write(name: String, text: String): String
}

/** Direct Share: the system share sheet offers the 4 most recent destination folders (product/android.md §4.9). */
fun interface DirectShare {
    fun publish(destinations: List<Destination>)
}

enum class SharePicker { Folder, Album }

data class ShareState(
    val loading: Boolean = true,
    val items: List<SharedDescription> = emptyList(),
    val note: String? = null,
    val noteName: String? = null,
    val destination: Destination = Destination(null, ""),
    val album: AlbumResponse? = null,
    val albums: List<AlbumResponse> = emptyList(),
    val albumsLoading: Boolean = false,
    val picker: SharePicker? = null,
    val saved: Boolean = false,
    /**
     * Photos and videos shared from a gallery go to Fotos like the gallery backup: placed by capture date, no folder
     * to choose. Picking a folder turns it off; anything else (other files, a file manager, a Direct Share folder)
     * goes to a folder as before.
     */
    val library: Boolean = false,
    /** The space it is saved to: the one of the last share, always named. A Direct Share is personal. */
    val spaceId: String = SpaceRef.PERSONAL_ID,
    val spaceName: String? = null
) {
    val readable: List<SharedDescription> get() = items.filter { it.readable }
    val unreadable: List<SharedDescription> get() = items.filterNot { it.readable }
    val count: Int get() = readable.size + if (note != null) 1 else 0
    val totalBytes: Long get() = readable.sumOf { it.sizeBytes ?: 0L } + (note?.toByteArray()?.size?.toLong() ?: 0L)
    val canAddToAlbum: Boolean get() = readable.isNotEmpty() && readable.all { it.media } && note == null
    val canSave: Boolean get() = !loading && count > 0 && !saved
}

/**
 * Share to Bento sheet: describes what arrived (readable or not), picks the destination (Fotos by date for gallery
 * photos and videos, else the last used folder or the Direct Share target), optionally an album for media, and hands
 * everything to [UploadCoordinator] on `Guardar en Bento` — which only opens descriptors, so the sheet can close right
 * away (≤ 200 ms) while the copy runs in background.
 */
@HiltViewModel
class ShareViewModel @Inject constructor(
    private val describer: ContentDescriber,
    private val uploads: UploadCoordinator,
    private val preferences: FilesPreferences,
    private val files: FilesRepository,
    private val api: BentoEndpoints,
    private val notes: NoteStore,
    private val directShare: DirectShare,
    private val current: CurrentSpace = CurrentSpace()
) : ViewModel() {
    private val _state = MutableStateFlow(ShareState())
    val state: StateFlow<ShareState> = _state.asStateFlow()
    val folderBrowser = FolderBrowser(files, preferences, viewModelScope, space = SpaceRef.PERSONAL)
    private var started = false
    private var space = SpaceRef.PERSONAL
    private var root = ""

    /** A Direct Share says nothing about where the next share goes, unless a space was chosen in it. */
    private var remembers = true

    fun start(payload: SharePayload, rootName: String, noteFallback: String) {
        if (started) return
        started = true
        root = rootName
        // Direct Share only offers folders of Mi espacio.
        if (payload.shortcutFolderId == null) setSpace(current.shareSpace) else remembers = false
        val recent = preferences.recentDestinations(space)
        val destination =
            payload.shortcutFolderId?.let { id -> recent.firstOrNull { it.id == id } ?: Destination(id, rootName) }
                ?: recent.firstOrNull()
                ?: Destination(null, rootName, space.id)
        val note = if (payload.noteOnly) payload.text else null
        _state.update {
            it.copy(
                destination = destination,
                note = note,
                noteName = note?.let { text ->
                    DisplayNames.note(payload.subject?.takeIf { s -> s.isNotBlank() } ?: text, noteFallback)
                }
            )
        }
        if (payload.shortcutFolderId != null &&
            recent.none { it.id == payload.shortcutFolderId }
        ) {
            resolveName(payload.shortcutFolderId)
        }
        viewModelScope.launch {
            val described = withContext(Dispatchers.IO) { payload.items.map { describer.describe(it) } }
            _state.update { it.copy(loading = false, items = described, library = goesToFotos(payload, described)) }
        }
    }

    /** Only photos and videos from a gallery, with no folder asked for (Direct Share) and no note. */
    private fun goesToFotos(payload: SharePayload, described: List<SharedDescription>): Boolean {
        if (payload.fromFiles || payload.shortcutFolderId != null || payload.noteOnly) return false
        val readable = described.filter { it.readable }
        return readable.isNotEmpty() && readable.all { it.media }
    }

    private fun resolveName(folderId: String) = viewModelScope.launch {
        val asked = space
        val name = try {
            files.listing(folderId, space = asked).breadcrumbs.lastOrNull()?.name
        } catch (error: ApiException) {
            null
        }
        // Another space or folder may have been chosen meanwhile.
        if (name == null || asked.id != space.id) return@launch
        _state.update { if (it.destination.id == folderId) it.copy(destination = Destination(folderId, name)) else it }
    }

    fun showPicker(picker: SharePicker?) {
        _state.update { it.copy(picker = picker) }
        when (picker) {
            SharePicker.Folder -> folderBrowser.open(_state.value.destination.id)
            SharePicker.Album -> loadAlbums()
            null -> Unit
        }
    }

    /** "Guardar en: …": the folder and the album belong to the space, so both start over in [next]. */
    fun setSpace(next: SpaceRef) {
        if (next.id == space.id) {
            space = next
            _state.update { it.copy(spaceName = next.name) }
            return
        }
        space = next
        remembers = true
        folderBrowser.bind(next)
        _state.update {
            it.copy(
                spaceId = next.id,
                spaceName = next.name,
                destination = preferences.recentDestinations(next).firstOrNull()
                    ?: Destination(null, root, next.id),
                album = null,
                albums = emptyList(),
                albumsLoading = false
            )
        }
    }

    private fun loadAlbums() {
        if (_state.value.albums.isNotEmpty()) return
        val asked = space
        _state.update { it.copy(albumsLoading = true) }
        viewModelScope.launch {
            val albums = try {
                api.listAlbums(limit = MAX_ALBUMS, space = files.wire(asked)).items
            } catch (error: ApiException) {
                emptyList()
            }
            if (asked.id == space.id) _state.update { it.copy(albums = albums, albumsLoading = false) }
        }
    }

    /** A folder of the space being saved to: the picker does not know which one that is. */
    fun setDestination(destination: Destination) = _state.update {
        it.copy(destination = destination.copy(spaceId = space.id), picker = null, library = false)
    }

    fun setAlbum(album: AlbumResponse?) = _state.update { it.copy(album = album, picker = null) }

    /**
     * `Guardar en Bento`: registers every stream now (the grants of the sending app are alive while the sheet is) and
     * returns; unreadable ones are recorded for Activity with their names. Returns false when there is nothing to save.
     */
    fun save(): Boolean {
        val state = _state.value
        if (!state.canSave) return false
        if (remembers && current.enabled) current.shareSpace = space
        val picked =
            state.items.map {
                PickedContent(
                    it.uri,
                    displayName = it.name,
                    mimeType = it.mimeType,
                    sizeBytes = it.sizeBytes,
                    dateTakenMs = it.dateTakenMs
                )
            } +
                listOfNotNull(
                    state.note?.let { text ->
                        val name = state.noteName ?: "nota.txt"
                        PickedContent(
                            notes.write(name, text),
                            displayName = name,
                            mimeType = "text/plain",
                            sizeBytes = text.toByteArray().size.toLong()
                        )
                    }
                )
        if (state.library) {
            // No folder: the engine places each item in Fotos by its capture date (EXIF, else MediaStore).
            uploads.submit(picked, UploadTarget(folderId = null, albumId = state.album?.id, space = space))
        } else {
            uploads.submit(picked, UploadTarget(state.destination.id, state.album?.id, space))
            preferences.rememberDestination(state.destination)
            runCatching { directShare.publish(personalTargets()) }
        }
        _state.update { it.copy(saved = true) }
        return true
    }

    /** The system's share sheet shows a bare folder name, so only folders of Mi espacio are offered there. */
    private fun personalTargets(): List<Destination> =
        preferences.recentDestinations(SpaceRef.PERSONAL).take(DIRECT_SHARE_TARGETS)

    companion object {
        const val DIRECT_SHARE_TARGETS = 4
        private const val MAX_ALBUMS = 50L
    }
}
