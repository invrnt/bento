package dev.bento.feature.files

import dev.bento.data.OfflinePins

/** [OfflinePins] over the pins API ([FilesRepository]) and the local pin list ([FilesPreferences]). */
class FilesOfflinePins(private val files: FilesRepository, private val preferences: FilesPreferences) : OfflinePins {
    override fun pinnedIds(): Set<String> = preferences.pinned.value

    override suspend fun filename(assetId: String): String? = files.asset(assetId).filename

    override suspend fun unpin(assetId: String) {
        files.setPinned(assetId, false)
        preferences.setPinned(assetId, false)
    }
}
