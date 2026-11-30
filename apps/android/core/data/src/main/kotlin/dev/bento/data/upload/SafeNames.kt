package dev.bento.data.upload

import java.text.Normalizer

/**
 * Names that come from other apps (share sheet, SAF, photo picker, document trees) are untrusted. They are cleaned
 * before they reach the backend with the same rules as its upload sanitizer (`application/ingestion/metadata.py`): no
 * path components, no control or bidi-override characters, no leading/trailing dots or spaces, Windows reserved stems
 * prefixed, at most [MAX_LENGTH] characters (extension kept). The backend sanitizes again; this keeps logs, Activity rows
 * and folder paths clean. Archivos' `DisplayNames` builds its folder/scan/note names on [clean].
 */
object SafeNames {
    const val MAX_LENGTH = 255
    private val control = Regex("[\\p{Cntrl}\\u200B-\\u200F\\u202A-\\u202E\\u2066-\\u2069\\uFEFF]")
    private val reserved = setOf("CON", "PRN", "AUX", "NUL") + (1..9).flatMap { listOf("COM$it", "LPT$it") }

    /** A file name: only the last path component survives. */
    fun file(raw: String?, fallback: String = "archivo"): String {
        val lastSegment = raw.orEmpty().replace('\\', '/').substringAfterLast('/')
        return clean(lastSegment, fallback)
    }

    fun clean(value: String, fallback: String): String {
        var name = Normalizer.normalize(value, Normalizer.Form.NFC).replace(control, "").trim().trim('.').trim()
        if (name.isEmpty() || name == "..") name = fallback
        if (name.substringBefore('.').uppercase() in reserved) name = "_$name"
        if (name.length > MAX_LENGTH) {
            val dot = name.lastIndexOf('.')
            val ext = if (dot > 0 && name.length - dot <= 16) name.substring(dot) else ""
            name = name.substring(0, MAX_LENGTH - ext.length) + ext
        }
        return name
    }
}
