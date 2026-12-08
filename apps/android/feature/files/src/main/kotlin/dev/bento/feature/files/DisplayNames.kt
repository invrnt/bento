package dev.bento.feature.files

import dev.bento.data.upload.SafeNames

/**
 * Untrusted names from other apps, cleaned with the shared upload sanitizer ([SafeNames], core/data): file names,
 * Drive folder segments, scan and note names.
 */
object DisplayNames {
    const val MAX_LENGTH = SafeNames.MAX_LENGTH

    /** A file name: only the last path component survives. */
    fun file(raw: String?, fallback: String = "archivo"): String = SafeNames.file(raw, fallback)

    /** One folder segment of a Drive path (a `/` inside a name never creates a level). */
    fun folder(
        raw: String?,
        fallback: String = "carpeta"
    ): String = clean(raw.orEmpty().replace('/', '_').replace('\\', '_'), fallback)

    private fun clean(value: String, fallback: String): String = SafeNames.clean(value, fallback)

    /** "Escaneo 2026-11-24 10.41.pdf" (product/android.md §4.5). */
    fun scan(prefix: String, at: java.time.LocalDateTime): String =
        "%s %04d-%02d-%02d %02d.%02d.pdf".format(prefix, at.year, at.monthValue, at.dayOfMonth, at.hour, at.minute)

    /** A note named from its first line ("Lista de compras.txt"), for text/URLs shared alone (§4.9). */
    fun note(text: String, fallback: String): String {
        val firstLine = text.lineSequence().map { it.trim() }.firstOrNull { it.isNotEmpty() }.orEmpty()
        val stem = firstLine.replace(Regex("^https?://", RegexOption.IGNORE_CASE), "")
            .replace('/', ' ').replace('\\', ' ').take(NOTE_STEM).trim().removeSuffix(".txt").trim()
        return clean(if (clean(stem, "").isEmpty()) "$fallback.txt" else "$stem.txt", "$fallback.txt")
    }

    private const val NOTE_STEM = 60
}
