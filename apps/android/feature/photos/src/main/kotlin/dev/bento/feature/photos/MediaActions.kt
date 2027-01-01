package dev.bento.feature.photos

import android.content.Intent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import dev.bento.api.ApiException
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.PhotoBulkRequest
import dev.bento.api.generated.TelegramChatResponse
import dev.bento.data.AlbumsRepository
import dev.bento.data.DriveRepository
import dev.bento.data.PhotoBulkActions
import dev.bento.data.TelegramMediaRepository
import dev.bento.data.TimelineRepository
import dev.bento.data.Undoable
import dev.bento.data.whileSlow
import dev.bento.feature.photos.date.EditDateResult
import dev.bento.strings.R as StringsR
import java.io.IOException
import javax.inject.Inject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch

/** A string to resolve in the UI (resources stay out of view models). */
@Immutable
data class UiText(val res: Int, val args: List<Any> = emptyList(), val plural: Boolean = false, val quantity: Int = 0) {
    @Composable
    fun resolve(): String = if (plural) {
        pluralStringResource(res, quantity, *args.toTypedArray())
    } else {
        stringResource(res, *args.toTypedArray())
    }

    fun resolve(context: android.content.Context): String =
        if (plural) {
            context.resources.getQuantityString(
                res,
                quantity,
                *args.toTypedArray()
            )
        } else {
            context.getString(res, *args.toTypedArray())
        }
}

/** One-off UI effects of media actions. */
sealed interface MediaEvent {
    /** Snackbar with `Deshacer` for 6 s (product/android.md §1.5). */
    data class Undo(val message: UiText, val undo: Undoable) : MediaEvent

    data class Message(val message: UiText) : MediaEvent

    /** System chooser for share / open with / use as. */
    data class Launch(val intent: Intent, val chooserTitle: Int) : MediaEvent

    /** The trashed items left the current screen (the viewer moves on). */
    data class Trashed(val ids: List<String>) : MediaEvent

    /**
     * Show the plaintext disclosure for [kind]; then [MediaActions.confirmDisclosure] or
     * [MediaActions.cancelDisclosure].
     */
    data class Disclose(val kind: Disclosure) : MediaEvent
}

/** Plaintext disclosure kinds (shown the first time per kind; Telegram always shows its line in the chat sheet). */
enum class Disclosure(val body: Int) {
    Share(StringsR.string.common_plaintext_share),
    OpenWith(StringsR.string.common_plaintext_open_with),
    SaveToPhone(StringsR.string.common_plaintext_save_to_phone)
}

/**
 * The media actions shared by Fotos, the viewer and Colecciones: optimistic favorites and trash with undo, albums,
 * moves, plaintext exports and Telegram sends. One instance per view model ([bind] gives it the VM scope).
 */
class MediaActions @Inject constructor(
    private val timeline: TimelineRepository,
    private val albums: AlbumsRepository,
    private val drive: DriveRepository,
    private val telegram: TelegramMediaRepository,
    private val exporter: MediaExporter,
    private val prefs: MediaPreferences
) {
    private var pendingExport: (() -> Unit)? = null
    private lateinit var scope: CoroutineScope
    private val _events = Channel<MediaEvent>(Channel.BUFFERED)
    val events: Flow<MediaEvent> = _events.receiveAsFlow()
    private val _busy = MutableStateFlow(false)

    /** True while a decrypted copy is being prepared (the UI shows "Preparando una copia…"). */
    val busy: StateFlow<Boolean> = _busy.asStateFlow()

    fun bind(scope: CoroutineScope): MediaActions = apply { this.scope = scope }

    fun favorite(assets: List<AssetResponse>, favorite: Boolean) = run {
        val undo = timeline.setFavorite(assets, favorite)
        if (assets.size > 1) {
            send(
                MediaEvent.Undo(
                    UiText(
                        if (favorite) {
                            StringsR.string.photos_favorites_added
                        } else {
                            StringsR.string.photos_favorites_removed
                        }
                    ),
                    undo
                )
            )
        }
    }

    fun trash(ids: List<String>) = run {
        val undo = if (ids.size == 1) timeline.trash(ids.single()) else timeline.trash(ids)
        send(MediaEvent.Trashed(ids))
        val message = if (ids.size == 1) {
            UiText(StringsR.string.photos_trashed_one)
        } else {
            UiText(StringsR.plurals.photos_trashed_many, listOf(ids.size), plural = true, quantity = ids.size)
        }
        send(MediaEvent.Undo(message, undo))
    }

    fun addToAlbum(albumId: String, title: String, ids: List<String>) = run {
        send(MediaEvent.Undo(UiText(StringsR.string.photos_added_to_album, listOf(title)), albums.addAll(albumId, ids)))
    }

    fun createAlbum(title: String, ids: List<String>) = run {
        val album = albums.createWith(title, ids)
        send(MediaEvent.Message(UiText(StringsR.string.photos_added_to_album, listOf(album.title))))
    }

    fun move(assets: List<AssetResponse>, folderId: String?, folderName: String) = run {
        val undos = assets.map { drive.move(it.id, folderId, it.folderId) }
        val combined = undos.singleOrNull() ?: dev.bento.data.optimistic({}, {}, {}, { undos.forEach { it.undo() } })
        send(MediaEvent.Undo(UiText(StringsR.string.photos_moved_to_folder, listOf(folderName)), combined))
    }

    // --- Selections that include unloaded photos (server tokens, `POST /photos/bulk`) --------------------------------

    /** Favorite / unfavorite a selection; explicit-only selections stay on the per-photo optimistic path. */
    fun favorite(selection: SelectionSnapshot, favorite: Boolean) {
        if (!selection.hasUnloaded) return favorite(selection.explicit, favorite)
        run {
            val undo =
                bulk(
                    selection,
                    PhotoBulkRequest(action = if (favorite) PhotoBulkActions.FAVORITE else PhotoBulkActions.UNFAVORITE)
                )
            sendUndo(
                UiText(
                    if (favorite) StringsR.string.photos_favorites_added else StringsR.string.photos_favorites_removed
                ),
                undo
            )
        }
    }

    fun trash(selection: SelectionSnapshot) {
        if (!selection.hasUnloaded) return trash(selection.explicitIds)
        run {
            val undo = bulk(selection, PhotoBulkRequest(action = PhotoBulkActions.TRASH))
            send(MediaEvent.Trashed(selection.explicitIds))
            sendUndo(
                UiText(
                    StringsR.plurals.photos_trashed_many,
                    listOf(selection.count),
                    plural = true,
                    quantity = selection.count
                ),
                undo
            )
        }
    }

    fun addToAlbum(albumId: String, title: String, selection: SelectionSnapshot) {
        if (!selection.hasUnloaded) return addToAlbum(albumId, title, selection.explicitIds)
        run {
            val undo = bulk(selection, PhotoBulkRequest(action = PhotoBulkActions.ADD_TO_ALBUM, albumId = albumId))
            sendUndo(UiText(StringsR.string.photos_added_to_album, listOf(title)), undo)
        }
    }

    fun createAlbum(title: String, selection: SelectionSnapshot) {
        if (!selection.hasUnloaded) return createAlbum(title, selection.explicitIds)
        run {
            val album = albums.createWith(title, emptyList())
            bulk(selection, PhotoBulkRequest(action = PhotoBulkActions.ADD_TO_ALBUM, albumId = album.id))
            send(MediaEvent.Message(UiText(StringsR.string.photos_added_to_album, listOf(album.title))))
        }
    }

    fun move(selection: SelectionSnapshot, folderId: String?, folderName: String) {
        if (!selection.hasUnloaded) return move(selection.explicit, folderId, folderName)
        run {
            val undo = bulk(selection, PhotoBulkRequest(action = PhotoBulkActions.MOVE, folderId = folderId))
            sendUndo(UiText(StringsR.string.photos_moved_to_folder, listOf(folderName)), undo)
        }
    }

    /** `Editar fecha y hora` for a selection: shift every capture time, or set them all to one moment. */
    fun editDates(selection: SelectionSnapshot, result: EditDateResult) = run {
        val request = when (result) {
            is EditDateResult.Shift -> PhotoBulkRequest(
                action = PhotoBulkActions.SHIFT_DATE,
                deltaMinutes = result.deltaMinutes.toLong()
            )

            is EditDateResult.Set -> PhotoBulkRequest(
                action = PhotoBulkActions.SET_DATE,
                takenLocal = result.takenLocal,
                offsetMin = result.offsetMin?.toLong()
            )
        }
        val undo = bulk(selection, request)
        sendUndo(
            UiText(
                StringsR.plurals.photos_edit_date_done,
                listOf(selection.count),
                plural = true,
                quantity = selection.count
            ),
            undo
        )
    }

    /**
     * One bulk call per server token (a token covers one span; the server unions a token with explicit ids), the
     * explicit ids riding on the first; a single undo reverts them all.
     */
    private suspend fun bulk(selection: SelectionSnapshot, base: PhotoBulkRequest): Undoable {
        val requests = if (selection.ranges.isEmpty()) {
            listOf(base.copy(assetIds = selection.explicitIds))
        } else {
            selection.ranges.mapIndexed { i, range ->
                base.copy(
                    selectionId = range.selectionId,
                    assetIds = if (i ==
                        0
                    ) {
                        selection.explicitIds
                    } else {
                        emptyList()
                    }
                )
            }
        }
        val undos = requests.map { timeline.bulk(it) }
        return undos.singleOrNull() ?: dev.bento.data.optimistic(
            applyLocal = {},
            rollbackLocal = {},
            remote = {},
            inverse = if (undos.all { it.canUndo }) ({ undos.asReversed().forEach { it.undo() } }) else null
        )
    }

    /** `Deshacer` only when the server can revert it (set_date, move and token adds cannot). */
    private fun sendUndo(message: UiText, undo: Undoable) {
        send(if (undo.canUndo) MediaEvent.Undo(message, undo) else MediaEvent.Message(message))
    }

    fun rename(asset: AssetResponse, name: String) = run {
        timeline.rename(asset, name)
    }

    /** Runs [action] after the plaintext disclosure for [kind] (skipped when the person chose not to see it again). */
    fun export(kind: Disclosure, action: () -> Unit) {
        scope.launch {
            if (prefs.disclosureHidden(kind)) {
                action()
            } else {
                pendingExport = action
                send(MediaEvent.Disclose(kind))
            }
        }
    }

    fun confirmDisclosure(kind: Disclosure, hideNextTime: Boolean) {
        val action = pendingExport ?: return
        pendingExport = null
        scope.launch {
            if (hideNextTime) prefs.hideDisclosure(kind)
            action()
        }
    }

    fun cancelDisclosure() {
        pendingExport = null
    }

    fun share(assets: List<AssetResponse>) = runBusy {
        val uris = assets.map { exporter.temporaryCopy(it) }
        send(
            MediaEvent.Launch(
                exporter.shareIntent(
                    uris,
                    assets.map {
                        it.mimeType
                    }
                ),
                StringsR.string.viewer_chooser_share
            )
        )
    }

    fun openWith(asset: AssetResponse) = runBusy {
        send(
            MediaEvent.Launch(
                exporter.viewIntent(exporter.temporaryCopy(asset), asset.mimeType),
                StringsR.string.viewer_chooser_open_with
            )
        )
    }

    fun useAs(asset: AssetResponse) = runBusy {
        send(
            MediaEvent.Launch(
                exporter.attachIntent(exporter.temporaryCopy(asset), asset.mimeType),
                StringsR.string.viewer_chooser_use_as
            )
        )
    }

    fun saveToPhone(assets: List<AssetResponse>) = runBusy {
        assets.forEach { exporter.saveToPhone(it) }
        send(MediaEvent.Message(UiText(StringsR.string.photos_saved_to_phone)))
    }

    /**
     * The sheet closes right away, so say the send is on its way: a first send uploads the file, minutes for a long
     * video. [light] sends each video's lighter playback copy (photos and documents go as they are).
     */
    fun sendTelegram(assets: List<AssetResponse>, chat: TelegramChatResponse, light: Boolean = false) = runBusy {
        val sending = UiText(StringsR.string.common_telegram_sending, listOf(chat.title))
        val reused = whileSlow({ send(MediaEvent.Message(sending)) }) {
            assets.map { telegram.send(it.id, chat.id, light = light && MediaFormat.isVideo(it)).reused }
        }
        val sent = if (reused.all { it }) {
            StringsR.string.common_telegram_sent_instantly
        } else {
            StringsR.string.photos_sent_telegram
        }
        send(MediaEvent.Message(UiText(sent, listOf(chat.title))))
    }

    /** A plain message in the screen's snackbar (e.g. a sheet that finished on its own). */
    fun message(text: UiText) = send(MediaEvent.Message(text))

    private fun send(event: MediaEvent) {
        _events.trySend(event)
    }

    private fun run(block: suspend () -> Unit) {
        scope.launch {
            try {
                block()
            } catch (error: ApiException) {
                send(MediaEvent.Message(UiText(StringsR.string.common_error_generic)))
            }
        }
    }

    private fun runBusy(block: suspend () -> Unit) {
        scope.launch {
            _busy.value = true
            try {
                block()
            } catch (error: ApiException) {
                send(MediaEvent.Message(UiText(StringsR.string.common_error_generic)))
            } catch (error: IOException) {
                send(MediaEvent.Message(UiText(StringsR.string.common_error_generic)))
            } catch (error: IllegalStateException) {
                send(MediaEvent.Message(UiText(StringsR.string.common_error_generic)))
            } finally {
                _busy.value = false
            }
        }
    }
}

/** Starts a chooser for a [MediaEvent.Launch] (the plaintext disclosure was already shown). */
@Composable
fun rememberLauncher(): (MediaEvent.Launch) -> Unit {
    val context = LocalContext.current
    val resources = androidx.compose.ui.platform.LocalResources.current
    return { event ->
        val title = resources.getString(event.chooserTitle)
        runCatching {
            context.startActivity(Intent.createChooser(event.intent, title).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }
}
