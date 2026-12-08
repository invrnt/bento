package dev.bento.feature.photos

import android.icu.text.DateFormat
import android.icu.text.DisplayContext
import android.icu.util.TimeZone
import android.icu.util.ULocale
import dev.bento.api.generated.AssetResponse
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.ZoneOffset
import java.util.Date
import java.util.Locale
import kotlin.math.abs

/**
 * Dates, durations and sizes for media, through android.icu (product/android.md §13a).
 *
 * Timeline days are the local day the photo was taken (`taken_local`, contract §3.4) and "Hoy"/"Ayer" are computed
 * against the phone's current zone. Calendar dates and naive wall times are rendered as written: they are "floating"
 * values (no instant), so they are formatted through a fixed zone that has no DST and are never shifted.
 */
object MediaFormat {
    /** A floating date/time as a [Date] whose fields read back unchanged in GMT. */
    private fun floating(date: LocalDateTime): Date = Date.from(date.toInstant(ZoneOffset.UTC))

    // Building a formatter from a skeleton runs ICU's pattern generator (milliseconds): grids bind hundreds of tiles,
    // so formatters are cached per thread (DateFormat is not thread-safe), and results per (kind, value, locale).
    private val formatters = ThreadLocal.withInitial { HashMap<String, DateFormat>() }
    private val results = java.util.concurrent.ConcurrentHashMap<String, String>()

    private fun format(skeleton: String, locale: Locale, date: Date, floatingValue: Boolean = true): String {
        val key = "$skeleton|${locale.toLanguageTag()}|$floatingValue"
        val formatter = formatters.get()!!.getOrPut(key) {
            DateFormat.getInstanceForSkeleton(skeleton, ULocale.forLocale(locale)).apply {
                // GMT has no DST: a floating value's fields read back exactly as written.
                if (floatingValue) timeZone = TimeZone.GMT_ZONE
                setContext(DisplayContext.CAPITALIZATION_FOR_BEGINNING_OF_SENTENCE)
            }
        }
        if (!floatingValue) formatter.timeZone = TimeZone.getDefault()
        return formatter.format(date)
    }

    private inline fun memo(kind: String, value: String, locale: Locale, compute: () -> String): String {
        if (results.size > MAX_MEMO) results.clear()
        return results.getOrPut("$kind|$value|${locale.toLanguageTag()}", compute)
    }

    private const val MAX_MEMO = 4_096

    /** Today in the phone's current zone ("Hoy"/"Ayer", Recuerdos). */
    fun today(): LocalDate = LocalDate.now(ZoneId.systemDefault())

    /** `0:42`, `12:05`, `1:02:03` (tabular in the UI). */
    fun duration(ms: Long): String {
        val total = (ms / 1000).coerceAtLeast(0)
        val h = total / 3600
        val m = (total % 3600) / 60
        val s = total % 60
        return if (h > 0) "%d:%02d:%02d".format(Locale.ROOT, h, m, s) else "%d:%02d".format(Locale.ROOT, m, s)
    }

    /** Month header: "Marzo de 2024" / "March 2024". [month] is `YYYY-MM`. */
    fun monthTitle(month: String, locale: Locale): String = memo("month", month, locale) {
        monthDate(month)?.let { format("MMMMy", locale, floating(it.atStartOfDay())) } ?: month
    }

    /** Fast-scroller bubble: "mar 2024". */
    fun monthShort(month: String, locale: Locale): String = memo("month-short", month, locale) {
        monthDate(month)?.let { format("MMMy", locale, floating(it.atStartOfDay())) } ?: month
    }

    /** Day sub-header: "Mar, 12 de mar" (with the year when it is not [today]'s). */
    fun dayTitle(date: String, locale: Locale, today: LocalDate = today()): String {
        val day = parseDay(date) ?: return date
        val skeleton = if (day.year == today.year) "EEEMMMd" else "EEEMMMdy"
        return memo("day-$skeleton", date.take(10), locale) { format(skeleton, locale, floating(day.atStartOfDay())) }
    }

    /** Long date for TalkBack and the info sheet: "12 de marzo de 2024". */
    fun longDate(date: String, locale: Locale): String = memo("long", date.take(10), locale) {
        parseDay(date)?.let { format("yMMMMd", locale, floating(it.atStartOfDay())) } ?: date
    }

    /** Date and time of an instant in the phone's zone: "martes, 12 de marzo de 2024, 18:04". */
    fun dateTime(iso: String, locale: Locale): String {
        val instant = runCatching { OffsetDateTime.parse(iso).toInstant() }.getOrNull()
            ?: runCatching { LocalDateTime.parse(iso).toInstant(ZoneOffset.UTC) }.getOrNull()
            ?: return iso
        return format("yMMMMEEEEdjm", locale, Date.from(instant), floatingValue = false)
    }

    /** A `taken_local` wall time exactly as lived: "martes, 12 de marzo de 2024, 18:04". */
    fun localDateTime(takenLocal: String, locale: Locale): String {
        val local = parseLocal(takenLocal) ?: return takenLocal
        return format("yMMMMEEEEdjm", locale, floating(local))
    }

    /** Wall-clock time only: "18:04" / "6:04 PM". */
    fun localTime(takenLocal: String, locale: Locale): String {
        val local = parseLocal(takenLocal) ?: return takenLocal
        return format("jm", locale, floating(local))
    }

    /** `UTC−05:00`, `UTC+05:30`, `UTC` (true minus sign; tabular in the UI). Null → "" (zone unknown). */
    fun offset(offsetMin: Int?): String {
        if (offsetMin == null) return ""
        if (offsetMin == 0) return "UTC"
        val sign = if (offsetMin < 0) "−" else "+"
        val minutes = abs(offsetMin)
        return "UTC%s%02d:%02d".format(Locale.ROOT, sign, minutes / 60, minutes % 60)
    }

    /**
     * The local calendar day a timeline item belongs to, `YYYY-MM-DD`: `taken_local` (the day the person lived),
     * else the capture/creation instant in the phone's zone.
     */
    fun dayOf(asset: AssetResponse): String {
        asset.takenLocal?.takeIf { it.length >= 10 }?.let { return it.take(10) }
        val iso = asset.takenAt ?: asset.createdAt
        return runCatching {
            OffsetDateTime.parse(iso).atZoneSameInstant(ZoneId.systemDefault()).toLocalDate().toString()
        }
            .getOrElse { iso.take(10) }
    }

    fun isVideo(asset: AssetResponse): Boolean = asset.kind == "video" || asset.mimeType.startsWith("video/")

    /** `YYYY-MM-DDTHH:MM[:SS[.ffffff]]` → wall time (seconds and fractions optional). */
    fun parseLocal(takenLocal: String): LocalDateTime? =
        runCatching { LocalDateTime.parse(takenLocal.take(26)) }.getOrNull()
            ?: runCatching { LocalDateTime.parse(takenLocal.take(19)) }.getOrNull()
            ?: parseDay(takenLocal)?.atTime(12, 0)

    private fun monthDate(month: String): LocalDate? = runCatching {
        LocalDate.parse("${month.take(7)}-01")
    }.getOrNull()

    private fun parseDay(date: String): LocalDate? = runCatching { LocalDate.parse(date.take(10)) }.getOrNull()
}
