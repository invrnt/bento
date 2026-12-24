package dev.bento.feature.spaces

import dev.bento.api.generated.SpaceTransferResponse
import dev.bento.data.SpaceValues

/** Values of `SpaceTransferResponse.state` (contract §7). */
internal object SpaceTransferStates {
    const val RUNNING = "running"
    const val COMPLETED = "completed"
}

internal val SpaceTransferResponse.isRunning: Boolean get() = state == SpaceTransferStates.RUNNING

enum class TransferBusy { Cancelling, Undoing }

/** Where "Ver" leads: the folder it went to, else Fotos or Archivos. */
data class TransferPlace(val folderId: String?, val files: Boolean)

/** What a group of transfers is doing, told as one. */
enum class TransferPhase {
    Copying,

    /** A move whose copies are all there: the originals wait for the upload to end. */
    Uploading,
    Cancelling,
    Undoing,
    Completed,
    Failed,
    Cancelled,
    Undone
}

/** One copy or move as the person asked for it; [parts] has several when it took several requests. */
data class TransferGroup(
    val key: String,
    val parts: List<SpaceTransferResponse>,
    val busy: TransferBusy? = null,
    val problem: TransferProblem? = null,
    val place: TransferPlace? = null
) {
    val isMove: Boolean get() = parts.first().mode == SpaceValues.MOVE
    val sourceId: String get() = parts.first().sourceSpaceId
    val targetId: String get() = parts.first().targetSpaceId
    val total: Int = parts.sumOf { it.total }.toInt()
    val copied: Int = parts.sumOf { it.copied }.toInt()
    val done: Int = parts.sumOf { it.done }.toInt()
    val failed: Int = parts.sumOf { it.failed }.toInt()
    val cancelled: Int = parts.sumOf { it.cancelled }.toInt()
    val isRunning: Boolean = parts.any { it.isRunning }

    /** Whenever the engine says so: also while it copies or is being cancelled. Only moves leave something to undo. */
    val undoable: Boolean = isMove && parts.any { it.undoable }
    private val undone: List<SpaceTransferResponse> = parts.filter { it.undoneAt != null }

    val phase: TransferPhase = when {
        isRunning -> running()
        undone.isNotEmpty() -> TransferPhase.Undone
        cancelled > 0 -> TransferPhase.Cancelled
        failed > 0 && done == 0 -> TransferPhase.Failed
        else -> TransferPhase.Completed
    }

    private fun running(): TransferPhase = when {
        undone.isNotEmpty() -> TransferPhase.Undoing
        cancelled > 0 -> TransferPhase.Cancelling
        isMove && copied > 0 && copied + failed >= total -> TransferPhase.Uploading
        else -> TransferPhase.Copying
    }

    val canCancel: Boolean get() = phase == TransferPhase.Copying

    /** How many an undo put back: neither what had not left nor what stayed in the target. */
    val returned: Int get() = undone.sumOf { (it.total - it.failed - it.cancelled).coerceAtLeast(0) }.toInt()

    /** What an undo left where it was: its failures, and the parts it could not reach. */
    val notReturned: Int
        get() = undone.sumOf { it.failed }.toInt() + parts.filter { it.undoneAt == null }.sumOf { it.done }.toInt()

    /** 0..1 while files are being copied or uploaded; null when nothing honest can be said (an undo, a cancel). */
    val progress: Float?
        get() = when {
            total <= 0 -> null
            phase == TransferPhase.Copying -> (copied + failed).toFloat() / total
            phase == TransferPhase.Uploading -> (done + failed).toFloat() / total
            else -> null
        }?.coerceIn(0f, 1f)

    /** Everything went as asked: the card can leave by itself. */
    val wentWell: Boolean
        get() = problem == null && failed == 0 &&
            (phase == TransferPhase.Completed || (phase == TransferPhase.Undone && notReturned == 0))

    /** The failure codes with how many of each; [exact] when the engine listed them all (it stops at 100). */
    val failures: Map<String, Int> get() = parts.flatMap { it.failures }.groupingBy { it.code }.eachCount()
    val exact: Boolean get() = parts.all { it.failures.size >= it.failed }

    /** Nobody can say so once an original was not found, or with failures the engine did not list. */
    val originalsStay: Boolean get() = failed > 0 && exact && failures.keys.none { it in ORIGINAL_LOST }

    private companion object {
        val ORIGINAL_LOST = setOf("asset_not_found", "space_not_found")
    }
}

/** Every transfer this phone knows about. */
data class TransfersState(
    val items: List<SpaceTransferResponse> = emptyList(),
    val keys: Map<String, String> = emptyMap(),
    /** Groups with a card over the screens. */
    val shown: Set<String> = emptySet(),
    val busy: Map<String, TransferBusy> = emptyMap(),
    val problems: Map<String, TransferProblem> = emptyMap(),
    val places: Map<String, TransferPlace> = emptyMap()
) {
    val groups: List<TransferGroup> = items.groupBy { keys[it.id] ?: it.id }.map { (key, parts) ->
        TransferGroup(key, parts, busy[key], problems[key], places[key])
    }
    val cards: List<TransferGroup> get() = groups.filter { it.key in shown }

    /** The moves of the last 7 days that can still be undone. */
    val undoable: List<TransferGroup> get() = groups.filter { it.undoable }

    /** Whether the engine's events may change something here; retrying in Actividad reopens what failed. */
    val following: Boolean get() = groups.any { it.isRunning || (it.key in shown && it.failed > 0) }

    fun group(key: String): TransferGroup? = groups.firstOrNull { it.key == key }

    /** With what the engine says now. A card comes back when its transfer starts running or ends. */
    internal fun following(news: List<SpaceTransferResponse>, gone: Set<String>): TransfersState {
        val fresh = news.associateBy { it.id }
        val kept = items.filter { it.id !in gone }.map { fresh[it.id] ?: it }
        val known = kept.map { it.id }.toSet()
        val next = copy(items = (kept + news.filter { it.id !in known }).sortedByDescending { it.createdAt })
        val turned = next.groups.filter { it.isRunning != (group(it.key)?.isRunning ?: false) }.map { it.key }
        return next.copy(shown = shown + turned)
    }
}
