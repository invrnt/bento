package dev.bento.designsystem.format

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import dev.bento.strings.R as StringsR
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

/** "Caduca en 7 días · 8 ene 2027, 23:20": how long is left, then (with [withMoment]) the exact moment. */
@Composable
public fun publicLinkExpiry(expiresAt: String, now: Instant = Instant.now(), withMoment: Boolean = true): String {
    val expires = runCatching { Instant.parse(expiresAt) }.getOrNull() ?: return ""
    val left = Duration.between(now, expires)
    val hours = ((left.toMinutes() + 59) / 60).toInt()
    val relative = when {
        left.toMinutes() < 60 -> stringResource(StringsR.string.public_link_expires_soon)

        hours < 48 -> pluralStringResource(StringsR.plurals.public_link_expires_hours, hours, hours)

        else -> {
            val days = (hours + 12) / 24
            pluralStringResource(StringsR.plurals.public_link_expires_days, days, days)
        }
    }
    if (!withMoment) return relative
    // Date and time formatted apart: JDKs disagree on the separator of the combined localized style.
    val zoned = expires.atZone(ZoneId.systemDefault())
    val moment = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM).format(zoned) + ", " +
        DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).format(zoned)
    return "$relative · $moment"
}
