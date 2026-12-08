package dev.bento.data

/**
 * Files this phone keeps available offline (Archivos' pins), as Ajustes › Espacio en este teléfono lists and releases
 * them. Bound by feature:files, so settings does not depend on that feature. API failures throw like any repository
 * call (wrap them in [attempt]).
 */
interface OfflinePins {
    /** Asset ids pinned from this phone. */
    fun pinnedIds(): Set<String>

    /** The pinned file's name, for the list. */
    suspend fun filename(assetId: String): String?

    /** Unpins on the backend, then forgets the local pin. */
    suspend fun unpin(assetId: String)
}
