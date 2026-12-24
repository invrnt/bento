package dev.bento.data

import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.BentoInterfacesHttpRoutesTelegramImportRequest
import dev.bento.api.generated.ImportResponse
import dev.bento.api.generated.ShareRequest
import dev.bento.api.generated.ShareResponse
import dev.bento.api.generated.TelegramChatResponse
import dev.bento.api.generated.TelegramMediaResponse
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull

/** Importado de Telegram and Enviar por Telegram: chats, a chat's media, import jobs, sending a copy. */
class TelegramMediaRepository(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations,
    private val spaces: CurrentSpace = CurrentSpace()
) {
    /** Mensajes guardados first (the backend lists them first), then recent chats. */
    suspend fun chats(
        query: String? = null
    ): List<TelegramChatResponse> = api.listChats(query = query?.ifBlank { null }).items

    suspend fun media(chatId: Long, cursor: String? = null, kind: String = "all"): CursorPage<TelegramMediaResponse> {
        val page = api.listImportMedia(chatId = chatId, cursor = cursor, kind = kind)
        return CursorPage(page.items, page.nextCursor)
    }

    /** Imports in background (a job); [messageIds] null with [all] imports the whole chat's media. */
    suspend fun import(chatId: Long, messageIds: List<Long>?, all: Boolean): ImportResponse =
        api.importMedia(
            BentoInterfacesHttpRoutesTelegramImportRequest(
                all = all,
                chatId = chatId,
                messageIds = messageIds,
                spaceId = spaces.wire()
            )
        )
            .also { invalidations.invalidate(Topic.TIMELINE, Topic.DRIVE, Topic.ACTIVITY) }

    /**
     * Enviar por Telegram: sends a plaintext copy to [chatId] (the UI always states it first). [light] sends a video's
     * playback copy. Answers once it is in the chat; `reused` when Telegram's copy of an earlier send went again.
     */
    suspend fun send(assetId: String, chatId: Long, caption: String? = null, light: Boolean = false): ShareResponse =
        api.shareAsset(
            assetId,
            ShareRequest(caption = caption, chatId = chatId, version = if (light) PLAYBACK else ORIGINAL)
        )

    private companion object {
        const val ORIGINAL = "original"
        const val PLAYBACK = "playback"
    }
}

/** One backed-up phone folder (Del teléfono) from `GET /backup/sources` (untyped in the schema). */
data class PhoneFolder(
    val id: String,
    val label: String,
    val kind: String,
    val enabled: Boolean,
    val state: String,
    val filesTotal: Int,
    val filesDone: Int,
    val filesPending: Int,
    val lastScanAt: String?,
    val error: String?
)

/** Live backup + upload progress snapshot for the Photos first-backup state and top progress banner. */
data class BackupLiveProgress(
    val enabledFolders: Int = 0,
    val scanning: Boolean = false,
    val filesDone: Int = 0,
    val filesTotal: Int = 0,
    val filesPending: Int = 0,
    val uploadsActive: Int = 0,
    val uploadsQueued: Int = 0,
    val bytesDone: Long = 0L,
    val bytesTotal: Long = 0L,
    val etaSeconds: Long? = null,
    val uploadedToday: Int = 0,
    val paused: Boolean = false,
    val effectivePaused: Boolean = false,
    val waitReason: String? = null
) {
    val uploadsCount: Int get() = uploadsActive + uploadsQueued
    val totalPending: Int get() = maxOf(filesPending, uploadsCount)
    val isWaiting: Boolean get() = paused || effectivePaused || waitReason != null
    val active: Boolean get() = scanning || totalPending > 0
    val fraction: Float?
        get() = when {
            bytesTotal > 0L -> (bytesDone.toFloat() / bytesTotal.toFloat()).coerceIn(0f, 1f)
            filesTotal > 0 && filesDone > 0 -> (filesDone.toFloat() / filesTotal.toFloat()).coerceIn(0f, 1f)
            else -> null
        }
}

class PhoneFoldersRepository(private val api: BentoEndpoints) {
    suspend fun folders(): List<PhoneFolder> = api.listBackupSources().items.map { it.toPhoneFolder() }

    /** With partial media access (Android 14 "Seleccionar fotos"), how many photos Bento can see; null otherwise. */
    suspend fun partialAccessVisible(): Int? {
        if (!api.backupStatus().partialAccess) return null
        return folders().filter { it.kind == "media_store" }.sumOf { it.filesTotal }
    }

    /** Combines backup sources, backup status/policy, and active upload stats for live UX feedback. */
    suspend fun backupLiveProgress(): BackupLiveProgress {
        val sources = api.listBackupSources().items.filter { it.kind == "media_store" && it.enabled }
        val status = runCatching { api.backupStatus() }.getOrNull()
        val policy = runCatching { api.getBackupPolicy() }.getOrNull()
        val uploads = runCatching { api.getActivity() as? JsonObject }.getOrNull()?.get("uploads") as? JsonObject
        val uploadsActive = uploads.int("active") ?: 0
        val uploadsQueued = uploads.int("queued") ?: 0
        val bytesDone = uploads.long("bytes_done") ?: 0L
        val bytesTotal = uploads.long("bytes_total") ?: 0L
        val etaSeconds = uploads.long("eta_seconds")
        val (filesDone, filesTotal) = uploadedFiles(uploads, sources)
        val sourcePending = sources.sumOf { it.filesPending.toInt() }
        val statusPending = status?.pending?.toInt() ?: 0
        val idleQueues = sourcePending == 0 && uploadsActive + uploadsQueued == 0
        val scanning =
            sources.any { it.lastScanAt == null } || (sources.isNotEmpty() && statusPending > 0 && idleQueues)
        val waitReason = status?.waiting?.entries?.firstOrNull { it.value > 0L }?.key
        val effectiveBytesTotal = if (bytesTotal > 0L) bytesTotal else sources.sumOf { it.bytesPending }

        return BackupLiveProgress(
            enabledFolders = sources.size,
            scanning = scanning,
            filesDone = filesDone,
            filesTotal = filesTotal,
            filesPending = maxOf(sourcePending, statusPending),
            uploadsActive = uploadsActive,
            uploadsQueued = uploadsQueued,
            bytesDone = bytesDone,
            bytesTotal = effectiveBytesTotal,
            etaSeconds = etaSeconds,
            uploadedToday = status?.uploadedToday?.toInt() ?: 0,
            paused = policy?.paused == true,
            effectivePaused = policy?.effectivePaused == true,
            waitReason = waitReason
        )
    }
}

private fun JsonObject?.int(key: String): Int? = (this?.get(key) as? JsonPrimitive)?.intOrNull

private fun JsonObject?.long(key: String): Long? = (this?.get(key) as? JsonPrimitive)?.longOrNull

/**
 * Files that reached Telegram out of the current batch (the same numbers as the transfer notification); older engines
 * without them fall back to the folders' prepared counts.
 */
private fun uploadedFiles(uploads: JsonObject?, sources: List<BackupSourceResponse>): Pair<Int, Int> {
    val batch = uploads.int("files_total")
    return if (batch != null && batch > 0) {
        (uploads.int("files_done") ?: 0) to batch
    } else {
        sources.sumOf { it.filesDone.toInt() } to sources.sumOf { it.filesTotal.toInt() }
    }
}

internal fun BackupSourceResponse.toPhoneFolder(): PhoneFolder = PhoneFolder(
    id = id,
    label = label.ifBlank { path.substringAfterLast('/') },
    kind = kind,
    enabled = enabled,
    state = state,
    filesTotal = filesTotal.toInt(),
    filesDone = filesDone.toInt(),
    filesPending = filesPending.toInt(),
    lastScanAt = lastScanAt,
    error = error
)

/** A document (not a photo or video) anywhere in Drive, for Colecciones › Documentos. */
data class DocumentEntry(
    val id: String,
    val name: String,
    val path: String,
    val mimeType: String,
    val sizeBytes: Long,
    val createdAt: String?
)

/**
 * Documentos: a thin list from `GET /drive/tree` (the backend has no kind filter yet), capped at [maxNodes]
 * nodes; `truncated` tells the UI to say so. Newest first.
 */
class DocumentsRepository(private val api: BentoEndpoints, private val spaces: CurrentSpace = CurrentSpace()) {
    data class Result(val items: List<DocumentEntry>, val truncated: Boolean)

    suspend fun documents(maxNodes: Int = 2_000): Result = parseDocuments(
        api.driveTree(
            depth = MAX_TREE_DEPTH.toLong(),
            includeAssets = true,
            maxNodes = maxNodes.toLong(),
            space = spaces.wire()
        )
    )

    companion object {
        /**
         * The engine rejects `GET /drive/tree` with a validation error above this depth (`MAX_TREE_DEPTH` in
         * bento-application's drive_paths.rs), so asking for more fails the whole list.
         */
        const val MAX_TREE_DEPTH = 20
    }
}

internal fun parseDocuments(element: JsonElement): DocumentsRepository.Result {
    val root = element as? JsonObject ?: return DocumentsRepository.Result(emptyList(), false)
    val out = ArrayList<DocumentEntry>()
    fun walk(node: JsonObject) {
        if (node.string("kind") == "asset") {
            val mime = node.string("mime_type").orEmpty()
            if (!mime.startsWith("image/") && !mime.startsWith("video/")) {
                out += DocumentEntry(
                    id = node.string("id") ?: return,
                    name = node.string("name").orEmpty(),
                    path = node.string("path").orEmpty(),
                    mimeType = mime,
                    sizeBytes = (node["size_bytes"] as? JsonPrimitive)?.longOrNull ?: 0L,
                    createdAt = node.string("created_at")
                )
            }
        }
        (node["children"] as? JsonArray)?.filterIsInstance<JsonObject>()?.forEach(::walk)
    }
    (root["root"] as? JsonObject)?.let(::walk)
    val truncated = (root["truncated"] as? JsonPrimitive)?.booleanOrNull ?: false
    return DocumentsRepository.Result(out.sortedByDescending { it.createdAt.orEmpty() }, truncated)
}

private fun JsonObject.string(key: String): String? = (this[key] as? JsonPrimitive)?.takeIf {
    it.isString
}?.contentOrNull

private fun JsonObject.int(key: String): Int = (this[key] as? JsonPrimitive)?.intOrNull ?: 0
