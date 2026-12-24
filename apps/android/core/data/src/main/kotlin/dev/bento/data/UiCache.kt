package dev.bento.data

import java.io.File
import java.security.MessageDigest
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement

/**
 * Instant-start view cache (architecture/android-runtime.md §8): each top-level destination stores its
 * first screen (≤ [MAX_ITEMS] DTOs) in `filesDir/bento/ui-cache/<key>.json` after a successful load and
 * renders it on cold start, before the engine is ready. It is a view cache, not a catalog: everything is
 * dropped when the vault changes ([bindVault]), on sign-out ([clear]) or when [schemaVersion] (the DTO
 * snapshot) changes. A shared space keeps its own files (`<key>--<hash of the space>.json`); the personal ones keep
 * their names.
 */
class UiCache(
    private val directory: File,
    private val schemaVersion: String,
    private val json: Json = Json { ignoreUnknownKeys = true }
) {
    @Serializable
    private data class Envelope(
        val schema: String,
        val vault: String?,
        val savedAtMs: Long,
        val items: JsonElement,
        /** Null for Mi espacio (and for files written before shared spaces existed). */
        val space: String? = null
    )

    private val marker = File(directory, "vault.id")

    /** The vault the cached screens belong to (null before the first successful vault status). */
    @Synchronized
    fun currentVault(): String? = marker.takeIf { it.exists() }?.readText()?.trim()?.ifEmpty { null }

    /** Record the active vault; a different vault than the cached one clears every entry. */
    @Synchronized
    fun bindVault(vaultId: String?) {
        if (vaultId == currentVault()) return
        clear()
        directory.mkdirs()
        marker.writeText(vaultId.orEmpty())
    }

    @Synchronized
    fun <T> write(
        key: String,
        items: List<T>,
        serializer: KSerializer<T>,
        nowMs: Long = System.currentTimeMillis(),
        space: SpaceRef = SpaceRef.PERSONAL
    ) {
        val payload = json.encodeToJsonElement(ListSerializer(serializer), items.take(MAX_ITEMS))
        directory.mkdirs()
        val target = file(key, space)
        val tmp = File(directory, ".${target.name}.tmp")
        val envelope = Envelope(schemaVersion, currentVault(), nowMs, payload, space.sharedId)
        tmp.writeText(json.encodeToString(Envelope.serializer(), envelope))
        tmp.renameTo(target)
    }

    /** Cached items, or null when missing, from another vault, or from another schema version. */
    @Synchronized
    fun <T> read(key: String, serializer: KSerializer<T>, space: SpaceRef = SpaceRef.PERSONAL): List<T>? {
        val target = file(key, space)
        if (!target.exists()) return null
        val envelope = runCatching { json.decodeFromString(Envelope.serializer(), target.readText()) }.getOrNull()
        val valid = envelope != null && envelope.schema == schemaVersion && envelope.vault == currentVault() &&
            envelope.space == space.sharedId
        if (envelope == null || !valid) {
            target.delete()
            return null
        }
        return runCatching { json.decodeFromJsonElement(ListSerializer(serializer), envelope.items) }.getOrElse {
            target.delete()
            null
        }
    }

    /** Sign-out, reset, vault change. */
    @Synchronized
    fun clear() {
        directory.listFiles()?.forEach { it.delete() }
    }

    /** Drops the cached screens of every shared space that is not in [spaceIds] (left, removed, deleted). */
    @Synchronized
    fun retainSpaces(spaceIds: Collection<String>) {
        val kept = spaceIds.map { SPACE_SEPARATOR + spaceHash(it) + SUFFIX }
        directory.listFiles()
            ?.filter { file -> SPACE_SEPARATOR in file.name && kept.none { file.name.endsWith(it) } }
            ?.forEach { it.delete() }
    }

    private fun file(key: String, space: SpaceRef): File {
        require(key.matches(Regex("[a-z0-9_-]{1,64}")) && SPACE_SEPARATOR !in key) { "bad cache key" }
        val suffix = space.sharedId?.let { SPACE_SEPARATOR + spaceHash(it) }.orEmpty()
        return File(directory, "$key$suffix$SUFFIX")
    }

    private fun spaceHash(spaceId: String): String = MessageDigest.getInstance("SHA-256")
        .digest(spaceId.toByteArray())
        .take(HASH_BYTES)
        .joinToString("") { "%02x".format(it) }

    companion object {
        const val MAX_ITEMS = 300
        private const val SPACE_SEPARATOR = "--"
        private const val SUFFIX = ".json"
        private const val HASH_BYTES = 12
    }
}
