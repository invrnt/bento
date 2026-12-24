package dev.bento.feature.spaces

import android.annotation.SuppressLint
import android.content.SharedPreferences
import dev.bento.api.ApiException
import dev.bento.api.generated.SpaceTransferRequest
import dev.bento.api.generated.SpaceTransferResponse
import dev.bento.api.generated.SpaceTransferStartResponse
import dev.bento.data.ApiProblem
import dev.bento.data.Invalidations
import dev.bento.data.Outcome
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesRepository
import dev.bento.data.TimelineFilter
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.attempt
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.feature.files.Destination
import java.time.Instant
import java.util.concurrent.atomic.AtomicInteger
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull

/** Why the engine refused a transfer, its cancel or its undo, with what its text needs. */
data class TransferProblem(val code: String, val reason: String? = null, val max: Long? = null) {
    val expired: Boolean get() = code == "selection_not_found"
    val tooMany: Boolean get() = code == "validation_failed" && reason in TOO_MANY

    companion object {
        fun from(error: ApiException): TransferProblem {
            val details = (error as? ApiException.Http)?.details
            return TransferProblem(
                code = ApiProblem.from(error).code,
                reason = (details?.get("reason") as? JsonPrimitive)?.contentOrNull,
                max = (details?.get("max") as? JsonPrimitive)?.longOrNull
            )
        }

        private val TOO_MANY = setOf("too_many_ids", "too_many_items")
    }
}

/** One request: a server selection, or ids. The engine takes one selection at most and never both. */
data class TransferPart(
    val selectionId: String? = null,
    val assetIds: List<String> = emptyList(),
    val folderIds: List<String> = emptyList()
)

/**
 * A copy or a move being confirmed. The source is fixed when it is asked for, so a later switch never changes it.
 * [folder] is a real folder of the target; null leaves each item where the engine files it (photos by date).
 */
data class TransferDraft(
    val mode: String,
    val source: SpaceRef,
    val targets: List<SpaceRef>,
    val selection: SpaceTransferSelection,
    val target: SpaceRef? = targets.singleOrNull(),
    val folder: Destination? = null,
    val sending: Boolean = false,
    val problem: TransferProblem? = null,
    /** What is left to send, once the first try began. */
    val left: List<TransferPart>? = null,
    /** Transfers already accepted; the first one names the group. */
    val sent: List<String> = emptyList(),
    /** When the first try began (epoch ms); it names the draft in [TransferMemory]. */
    val startedAt: Long = 0
) {
    val isMove: Boolean get() = mode == SpaceValues.MOVE
    val canSend: Boolean get() = target != null && !sending

    /** Where it goes can only change while nothing went. */
    val canChange: Boolean get() = !sending && sent.isEmpty()

    /** Sending the same again would be refused again: only a new selection helps. */
    val mustSelectAgain: Boolean get() = problem?.let { it.expired || it.tooMany } == true
}

/**
 * Exactly what [SpaceTransferSelection] stands for: one request per server selection and one for what was picked by
 * hand. Each one is taken as it is: building a single selection out of several could take in photos that arrived since.
 */
internal fun SpaceTransferSelection.parts(): List<TransferPart> = selectionIds.map { TransferPart(selectionId = it) } +
    listOfNotNull(
        TransferPart(assetIds = assetIds, folderIds = folderIds).takeIf {
            assetIds.isNotEmpty() || folderIds.isNotEmpty()
        }
    )

/** What outlives the app being closed. */
data class TransferRecord(
    /** Which transfers were started as one: a transfer id to the id of the first of its group. */
    val groups: Map<String, String> = emptyMap(),
    /** What was still to be sent; empty unless something is being sent or the app was closed meanwhile. */
    val unsent: List<UnsentPart> = emptyList()
)

/** Keeps the [TransferRecord], always whole: its two halves only make sense together. */
interface TransferMemory {
    var record: TransferRecord
}

class InMemoryTransferMemory(override var record: TransferRecord = TransferRecord()) : TransferMemory

class SharedTransferMemory(private val prefs: SharedPreferences) : TransferMemory {
    override var record: TransferRecord
        get() = TransferRecord(
            groups = lines(GROUPS).filter { it.size == 2 }.associate { (id, key) -> id to key },
            unsent = lines(UNSENT).mapNotNull(::unsentPart)
        )

        // On disk before the request leaves: nobody can say later that the app was about to be closed.
        @SuppressLint("ApplySharedPref")
        set(value) {
            prefs.edit()
                .putStringSet(GROUPS, value.groups.map { (id, key) -> "$id=$key" }.toSet())
                .putStringSet(UNSENT, value.unsent.map(::line).toSet())
                .commit()
        }

    private fun lines(key: String): List<List<String>> = prefs.getStringSet(key, null).orEmpty().map { it.split('=') }

    private fun line(part: UnsentPart): String =
        listOf(part.at, part.left, part.mode, part.sourceId, part.targetId, part.group.orEmpty()).joinToString("=")

    private fun unsentPart(fields: List<String>): UnsentPart? {
        if (fields.size != UNSENT_FIELDS) return null
        val next = fields.iterator()
        return UnsentPart(
            at = next.next().toLongOrNull() ?: return null,
            left = next.next().toIntOrNull() ?: return null,
            mode = next.next(),
            sourceId = next.next(),
            targetId = next.next(),
            group = next.next().ifEmpty { null }
        )
    }

    private companion object {
        const val GROUPS = "transfer_groups"
        const val UNSENT = "transfer_unsent"
        const val UNSENT_FIELDS = 6
    }
}

/**
 * Copies and moves between spaces, for the whole app: what is being confirmed, sent, followed, cancelled and undone.
 * It lives as long as the process, so none of it depends on the screen or the space it started from; the engine carries
 * on by itself and [refresh] finds it again after a restart.
 *
 * It follows the engine's events, only while something is running or can be retried, one request at a time.
 */
class SpaceTransfers(
    private val spaces: SpacesRepository,
    private val timeline: TimelineRepository,
    invalidations: Invalidations,
    private val scope: CoroutineScope,
    private val memory: TransferMemory,
    /** Where a screen is told that its selection went. */
    private val main: CoroutineContext = Dispatchers.Main.immediate
) {
    private val _state = MutableStateFlow(TransfersState(keys = memory.record.groups))
    val state: StateFlow<TransfersState> = _state.asStateFlow()
    private val _draft = MutableStateFlow<TransferDraft?>(null)
    val draft: StateFlow<TransferDraft?> = _draft.asStateFlow()

    @Volatile private var onStarted: (() -> Unit)? = null

    /** What a closed app left without sending, until the first list tells which of it the engine did take. */
    private var interrupted: List<UnsentPart> = memory.record.unsent

    /** Grows with every answer to an action: a list that was asked for before it is already old. */
    private val answers = AtomicInteger()
    private val requests = Channel<Unit>(Channel.CONFLATED)

    init {
        scope.launch {
            for (request in requests) {
                load()
                delay(GAP_MS)
            }
        }
        invalidations.topics.onEach { topics ->
            if (Topic.ACTIVITY in topics && _state.value.following) refresh()
        }.launchIn(scope)
    }

    /** Reads what is running or can be undone; never anything without shared spaces. */
    fun refresh() {
        if (spaces.visible.value) requests.trySend(Unit)
    }

    // Confirming and sending --------------------------------------------------------------------------------------

    fun ask(draft: TransferDraft, onStarted: () -> Unit) {
        if (_draft.value?.sending == true) return
        this.onStarted = onStarted
        _draft.value = draft
    }

    fun chooseTarget(target: SpaceRef) = _draft.update { draft ->
        // A folder belongs to one space.
        if (draft == null || !draft.canChange || draft.target?.id == target.id) {
            draft
        } else {
            draft.copy(target = target, folder = null, problem = null)
        }
    }

    /** Null goes back to no folder. The top of Archivos is not one, so it is never taken as a choice. */
    fun chooseFolder(folder: Destination?) = _draft.update { draft ->
        val belongs = folder == null || (folder.id != null && folder.spaceId == draft?.target?.id)
        if (draft == null || !draft.canChange || !belongs) draft else draft.copy(folder = folder, problem = null)
    }

    /** Closes the question. Once it is being sent it stays: closing it would look like cancelling. */
    fun close() {
        val draft = _draft.value ?: return
        if (draft.sending) return
        _draft.value = null
        // Part of it went: what is still selected no longer says what is left.
        if (draft.sent.isNotEmpty()) {
            onStarted?.invoke()
            // Said in the question that is being closed.
            scope.launch { remember { it.without(draft.startedAt) } }
        }
        onStarted = null
    }

    /** The app was closed: a question nobody answered goes away, one that is being sent goes on. */
    fun leave() {
        onStarted = null
        _draft.update { draft -> draft?.takeIf { it.sending || it.sent.isNotEmpty() } }
    }

    /** `Copiar` / `Mover`, or trying again with what is left. */
    fun send() {
        val asked = _draft.value?.takeIf { it.canSend } ?: return
        if (asked.mustSelectAgain) return
        val draft = asked.copy(
            sending = true,
            problem = null,
            left = asked.left ?: asked.selection.parts(),
            startedAt = asked.startedAt.takeIf { it > 0 } ?: System.currentTimeMillis()
        )
        if (_draft.compareAndSet(asked, draft)) scope.launch { deliver(draft) }
    }

    private suspend fun deliver(asked: TransferDraft) {
        var draft = asked
        remember { it.with(draft) }
        try {
            asked.left.orEmpty().forEach { part ->
                val answer = spaces.transfer(request(draft, part))
                draft = draft.copy(left = draft.left.orEmpty().drop(1), sent = draft.sent + answer.transferId)
                accepted(draft, answer)
            }
            _draft.value = null
            withContext(main) {
                onStarted?.invoke()
                onStarted = null
            }
        } catch (error: ApiException) {
            if (draft.sent.isEmpty()) remember { it.without(draft.startedAt) }
            _draft.value = draft.copy(sending = false, problem = TransferProblem.from(error))
            // Without an answer nobody knows whether it was accepted: the list does.
            refresh()
        }
    }

    private suspend fun request(draft: TransferDraft, part: TransferPart): SpaceTransferRequest {
        val byIds = part.selectionId == null && part.assetIds.size + part.folderIds.size <= MAX_IDS
        val selection = when {
            byIds -> null
            part.selectionId != null -> part.selectionId
            else -> timeline.select(TimelineFilter.All, null, null, part.assetIds, draft.source).selectionId
        }
        return SpaceTransferRequest(
            assetIds = part.assetIds.takeIf { byIds && it.isNotEmpty() },
            folderIds = part.folderIds.ifEmpty { null },
            mode = draft.mode,
            selectionId = selection,
            targetFolderId = draft.folder?.id,
            targetSpaceId = requireNotNull(draft.target).id
        )
    }

    private fun accepted(draft: TransferDraft, answer: SpaceTransferStartResponse) {
        val key = draft.sent.first()
        answers.incrementAndGet()
        _state.update { state ->
            state.copy(
                items = state.items.replacing(draft.running(answer)),
                keys = if (draft.sent.size > 1) state.keys + (answer.transferId to key) else state.keys,
                shown = state.shown + key,
                places = state.places + (key to TransferPlace(draft.folder?.id, draft.selection.fromFiles))
            )
        }
        remember { it.with(draft).copy(groups = _state.value.keys) }
        refresh()
    }

    private fun remember(change: (TransferRecord) -> TransferRecord) = synchronized(memory) {
        val record = memory.record
        val next = change(record)
        if (next != record) memory.record = next
    }

    private fun TransferRecord.without(at: Long) = copy(unsent = unsent.filter { it.at != at })

    /** With what [draft] still has to send; nothing once all of it went. */
    private fun TransferRecord.with(draft: TransferDraft): TransferRecord {
        val left = draft.left.orEmpty().size
        val rest = without(draft.startedAt)
        if (left == 0) return rest
        val part = UnsentPart(
            at = draft.startedAt,
            left = left,
            mode = draft.mode,
            sourceId = draft.source.id,
            targetId = requireNotNull(draft.target).id,
            group = draft.sent.firstOrNull()
        )
        return rest.copy(unsent = rest.unsent + part)
    }

    /** The transfer as it starts, until the list brings the engine's own. */
    private fun TransferDraft.running(answer: SpaceTransferStartResponse) = SpaceTransferResponse(
        cancelled = 0,
        copied = 0,
        createdAt = Instant.now().toString(),
        done = 0,
        failed = 0,
        failures = emptyList(),
        finishedAt = null,
        id = answer.transferId,
        mode = mode,
        sourceSpaceId = source.id,
        state = RUNNING,
        targetAlbumId = null,
        targetSpaceId = requireNotNull(target).id,
        total = answer.accepted,
        undoable = false,
        undoneAt = null
    )

    // Following ---------------------------------------------------------------------------------------------------

    fun dismiss(key: String) {
        val told = _state.value.unsent.filter { it.key == key }
        _state.update {
            it.copy(shown = it.shown - key, problems = it.problems - key, unsent = it.unsent - told.toSet())
        }
        if (told.isNotEmpty()) {
            scope.launch { remember { record -> told.fold(record) { next, part -> next.without(part.at) } } }
        }
    }

    /** Stops what has not started; what is on its way ends. */
    fun cancel(key: String) = act(key, TransferBusy.Cancelling, { it.isRunning && it.undoneAt == null }) {
        spaces.cancelTransfer(it)
    }

    /** Puts everything back, also while it is still copying. */
    fun undo(key: String) = act(key, TransferBusy.Undoing, { it.undoable }) { spaces.undoTransfer(it) }

    private fun act(
        key: String,
        busy: TransferBusy,
        concerns: (SpaceTransferResponse) -> Boolean,
        call: suspend (transferId: String) -> SpaceTransferResponse
    ) {
        val group = _state.value.group(key)?.takeIf { it.busy == null } ?: return
        _state.update { it.copy(busy = it.busy + (key to busy), problems = it.problems - key, shown = it.shown + key) }
        scope.launch {
            var problem: TransferProblem? = null
            group.parts.filter(concerns).forEach { part ->
                val answer = try {
                    call(part.id)
                } catch (error: ApiException) {
                    problem = TransferProblem.from(error)
                    // Forgotten after 7 days: it stays on screen only to say so.
                    part.copy(state = part.settled(), undoable = false).takeIf { problem?.code == NOT_FOUND }
                }
                answers.incrementAndGet()
                if (answer != null) _state.update { it.copy(items = it.items.replacing(answer)) }
            }
            _state.update { state ->
                val problems = problem?.let { state.problems + (key to it) } ?: state.problems
                state.copy(busy = state.busy - key, problems = problems)
            }
            refresh()
        }
    }

    private fun SpaceTransferResponse.settled(): String = if (isRunning) SpaceTransferStates.COMPLETED else state

    private suspend fun load() {
        if (!spaces.visible.value) return
        val asked = answers.get()
        val listed = (attempt { spaces.transfers() } as? Outcome.Ok)?.value ?: return
        val ids = listed.map { it.id }.toSet()
        // The list only has what runs or can be undone; the end of the others is asked for one by one.
        val missing = _state.value.items.filter { it.id !in ids && (it.isRunning || it.undoable) }
        val found = mutableListOf<SpaceTransferResponse>()
        val gone = mutableSetOf<String>()
        for (item in missing) {
            when (val answer = attempt { spaces.transferDetail(item.id) }) {
                is Outcome.Ok -> found += answer.value
                is Outcome.Err -> if (answer.problem.code == NOT_FOUND) gone += item.id
            }
        }
        if (answers.get() != asked) {
            // Something was started, cancelled or undone meanwhile: this answer does not know.
            refresh()
            return
        }
        val before = interrupted
        interrupted = emptyList()
        _state.update { state -> state.following(listed + found, gone).interrupted(before, listed, state.items) }
        val known = _state.value.items.map { it.id }.toSet()
        remember { record ->
            val told = before.fold(record) { next, part -> next.without(part.at) }
            told.copy(
                groups = _state.value.keys.filterKeys { it in known },
                unsent = told.unsent + _state.value.unsent.filter { part -> before.any { it.at == part.at } }
            )
        }
    }

    private companion object {
        const val RUNNING = SpaceTransferStates.RUNNING
        const val NOT_FOUND = "space_transfer_not_found"

        /** Ids of one request, files and folders together. */
        const val MAX_IDS = 2_000

        /** Least time between two reads of the list, however many events arrive. */
        const val GAP_MS = 700L
    }
}

private fun List<SpaceTransferResponse>.replacing(item: SpaceTransferResponse): List<SpaceTransferResponse> =
    if (any { it.id == item.id }) map { if (it.id == item.id) item else it } else listOf(item) + this
