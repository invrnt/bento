package dev.bento.feature.photos.date

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SegmentOption
import dev.bento.designsystem.component.SegmentedButtons
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.MediaFormat
import dev.bento.strings.R as StringsR
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import kotlin.math.abs

/** What `Editar fecha y hora` edits (program §4): one photo (viewer) or a selection (Fotos multi-select). */
@Immutable
sealed interface EditDateMode {
    /** One photo: its current `taken_local` and `taken_offset_min` seed the pickers (null → now, the phone's zone). */
    data class Single(val takenLocal: String?, val offsetMin: Int?) : EditDateMode

    /** [count] photos: shift them all (`Mover 12 fotos 3 h antes`) or set them to one moment. */
    data class Bulk(val count: Int) : EditDateMode
}

/** The person's choice; never touches the original file (index-only, synced, reversible with undo). */
@Immutable
sealed interface EditDateResult {
    /** One moment: `taken_local` (`YYYY-MM-DDTHH:MM:SS`) and its UTC offset in minutes. */
    data class Set(val takenLocal: String, val offsetMin: Int?) : EditDateResult

    /** Move every capture time by [deltaMinutes] (negative = earlier). */
    data class Shift(val deltaMinutes: Int) : EditDateResult
}

enum class EditDateKind { Shift, Set }

/** Pure helpers for the sheet (JVM tested). */
object EditDateMath {
    const val MAX_SHIFT_DAYS = 3_650
    const val MAX_SHIFT_HOURS = 23
    const val OFFSET_STEP_MIN = 15
    const val MIN_OFFSET_MIN = -12 * 60
    const val MAX_OFFSET_MIN = 14 * 60

    private val LOCAL: DateTimeFormatter = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss")

    /** The fixed-width wall time the API takes (`2024-03-12T18:04:00`). */
    fun takenLocal(date: LocalDate, time: LocalTime): String = LocalDateTime.of(date, time.withNano(0)).format(LOCAL)

    fun shiftMinutes(days: Int, hours: Int): Int = days * 24 * 60 + hours * 60

    /** The phone's current UTC offset in minutes (DST-aware). */
    fun deviceOffsetMin(at: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): Int =
        zone.rules.getOffset(at).totalSeconds / 60

    fun stepOffset(offsetMin: Int, steps: Int): Int = (offsetMin + steps * OFFSET_STEP_MIN).coerceIn(
        MIN_OFFSET_MIN,
        MAX_OFFSET_MIN
    )

    /** |delta| split into whole days and hours, for "2 días y 3 h". */
    fun parts(deltaMinutes: Int): Pair<Int, Int> {
        val total = abs(deltaMinutes)
        return total / (24 * 60) to (total % (24 * 60)) / 60
    }

    /** Material date pickers speak UTC midnight milliseconds. */
    fun pickerMillis(date: LocalDate): Long = date.atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli()

    fun fromPickerMillis(millis: Long): LocalDate = Instant.ofEpochMilli(millis).atZone(ZoneOffset.UTC).toLocalDate()
}

/** Sheet state: shift amounts and the moment to set, seeded from [mode]. */
@Stable
class EditDateState(val mode: EditDateMode, deviceOffsetMin: Int, now: LocalDateTime = LocalDateTime.now()) {
    private val initial: LocalDateTime =
        (mode as? EditDateMode.Single)?.takenLocal?.let(MediaFormat::parseLocal) ?: now.withNano(0)

    var kind: EditDateKind by mutableStateOf(if (mode is EditDateMode.Bulk) EditDateKind.Shift else EditDateKind.Set)
    var days: Int by mutableIntStateOf(0)
    var hours: Int by mutableIntStateOf(0)
    var date: LocalDate by mutableStateOf(initial.toLocalDate())
    var time: LocalTime by mutableStateOf(initial.toLocalTime().withNano(0))
    var offsetMin: Int by mutableIntStateOf((mode as? EditDateMode.Single)?.offsetMin ?: deviceOffsetMin)

    val deltaMinutes: Int get() = EditDateMath.shiftMinutes(days, hours)

    fun stepDays(by: Int) {
        days = (days + by).coerceIn(-EditDateMath.MAX_SHIFT_DAYS, EditDateMath.MAX_SHIFT_DAYS)
    }

    fun stepHours(by: Int) {
        hours = (hours + by).coerceIn(-EditDateMath.MAX_SHIFT_HOURS, EditDateMath.MAX_SHIFT_HOURS)
    }

    fun stepOffset(by: Int) {
        offsetMin = EditDateMath.stepOffset(offsetMin, by)
    }

    /** The result to confirm, or null while nothing would change (shift of 0). */
    fun result(): EditDateResult? = when (kind) {
        EditDateKind.Shift -> deltaMinutes.takeIf { it != 0 }?.let { EditDateResult.Shift(it) }
        EditDateKind.Set -> EditDateResult.Set(EditDateMath.takenLocal(date, time), offsetMin)
    }
}

@Composable
fun rememberEditDateState(
    mode: EditDateMode
): EditDateState = remember(mode) { EditDateState(mode, EditDateMath.deviceOffsetMin()) }

object EditDateTestTags {
    const val Sheet = "edit-date:sheet"
    const val Summary = "edit-date:summary"
    const val Confirm = "edit-date:confirm"
    const val DateRow = "edit-date:date"
    const val TimeRow = "edit-date:time"
}

/**
 * `Editar fecha y hora` (program §4), shared by Fotos (bulk, selection overflow) and the viewer (single): a selection
 * shifts by ±days/±hours or is set to one date + time + zone; one photo is set. Material 3 date and time pickers
 * (accessible by TalkBack and keyboard). [onConfirm] receives the choice; the caller applies it with undo.
 */
@Composable
fun EditDateSheet(
    mode: EditDateMode,
    onConfirm: (EditDateResult) -> Unit,
    onDismiss: () -> Unit,
    state: EditDateState = rememberEditDateState(mode)
) {
    var picker by remember { mutableStateOf<Picker?>(null) }
    BentoSheet(
        onDismissRequest = onDismiss,
        title = stringResource(StringsR.string.photos_edit_date_title),
        modifier = Modifier.testTag(EditDateTestTags.Sheet)
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (mode is EditDateMode.Bulk) {
                SegmentedButtons(
                    options = listOf(
                        SegmentOption(EditDateKind.Shift, stringResource(StringsR.string.photos_edit_date_mode_shift)),
                        SegmentOption(EditDateKind.Set, stringResource(StringsR.string.photos_edit_date_mode_set))
                    ),
                    selected = state.kind,
                    onSelect = { state.kind = it },
                    modifier = Modifier.fillMaxWidth()
                )
            }
            when (state.kind) {
                EditDateKind.Shift -> ShiftFields(state, (mode as? EditDateMode.Bulk)?.count ?: 1)

                EditDateKind.Set -> SetFields(state, onPickDate = { picker = Picker.Date }, onPickTime = {
                    picker =
                        Picker.Time
                })
            }
            val result = state.result()
            Row(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                BentoButton(
                    stringResource(StringsR.string.common_action_cancel),
                    onDismiss,
                    variant = BentoButtonVariant.Secondary,
                    modifier = Modifier.weight(1f)
                )
                BentoButton(
                    stringResource(StringsR.string.common_action_save),
                    { result?.let(onConfirm) },
                    variant = BentoButtonVariant.Primary,
                    enabled = result != null,
                    modifier = Modifier.weight(1f).testTag(EditDateTestTags.Confirm)
                )
            }
        }
    }
    when (picker) {
        Picker.Date -> DateDialog(state.date, onPick = { state.date = it }, onDismiss = { picker = null })
        Picker.Time -> TimeDialog(state.time, onPick = { state.time = it }, onDismiss = { picker = null })
        null -> Unit
    }
}

private enum class Picker { Date, Time }

@Composable
private fun ShiftFields(state: EditDateState, count: Int) {
    Stepper(
        label = stringResource(StringsR.string.photos_edit_date_days),
        value = signed(state.days),
        decreaseLabel = stringResource(StringsR.string.photos_edit_date_days_less),
        increaseLabel = stringResource(StringsR.string.photos_edit_date_days_more),
        onStep = state::stepDays
    )
    Stepper(
        label = stringResource(StringsR.string.photos_edit_date_hours),
        value = signed(state.hours),
        decreaseLabel = stringResource(StringsR.string.photos_edit_date_hours_less),
        increaseLabel = stringResource(StringsR.string.photos_edit_date_hours_more),
        onStep = state::stepHours
    )
    val delta = state.deltaMinutes
    val summary = if (delta == 0) {
        stringResource(StringsR.string.photos_edit_date_shift_none)
    } else {
        pluralCountResource(StringsR.plurals.photos_edit_date_shift, count, deltaText(delta))
    }
    Text(
        summary,
        color = if (delta == 0) BentoTheme.colors.inkMuted else BentoTheme.colors.ink,
        style = BentoTheme.typography.body,
        modifier = Modifier
            .fillMaxWidth()
            .testTag(EditDateTestTags.Summary)
            .semantics { liveRegion = LiveRegionMode.Polite }
    )
}

/** "2 días y 3 h antes" / "3 h después". */
@Composable
private fun deltaText(deltaMinutes: Int): String {
    val (days, hours) = EditDateMath.parts(deltaMinutes)
    val dayText = if (days >
        0
    ) {
        pluralStringResource(StringsR.plurals.photos_edit_date_days_amount, days, days)
    } else {
        null
    }
    val hourText = if (hours > 0) stringResource(StringsR.string.photos_edit_date_hours_amount, hours) else null
    val amount = when {
        dayText != null && hourText != null -> stringResource(StringsR.string.photos_edit_date_and, dayText, hourText)
        else -> dayText ?: hourText.orEmpty()
    }
    val direction = if (deltaMinutes <
        0
    ) {
        StringsR.string.photos_edit_date_earlier
    } else {
        StringsR.string.photos_edit_date_later
    }
    return stringResource(direction, amount)
}

private fun signed(value: Int): String = when {
    value > 0 -> "+$value"
    value < 0 -> "−${-value}"
    else -> "0"
}

@Composable
private fun SetFields(state: EditDateState, onPickDate: () -> Unit, onPickTime: () -> Unit) {
    val locale = LocalConfiguration.current.locales[0]
    val c = BentoTheme.colors
    val local = EditDateMath.takenLocal(state.date, state.time)
    ListRow(
        headline = MediaFormat.longDate(state.date.toString(), locale),
        supporting = stringResource(StringsR.string.photos_edit_date_date),
        leading = { BentoIcon(BentoIcons.Calendar, null, tint = c.inkMuted) },
        onClick = onPickDate,
        onClickLabel = stringResource(StringsR.string.photos_edit_date_change),
        modifier = Modifier.testTag(EditDateTestTags.DateRow)
    )
    ListRow(
        headline = MediaFormat.localTime(local, locale),
        supporting = stringResource(StringsR.string.photos_edit_date_time),
        leading = { BentoIcon(BentoIcons.Timer, null, tint = c.inkMuted) },
        onClick = onPickTime,
        onClickLabel = stringResource(StringsR.string.photos_edit_date_change),
        modifier = Modifier.testTag(EditDateTestTags.TimeRow)
    )
    Stepper(
        label = stringResource(StringsR.string.photos_edit_date_zone),
        value = MediaFormat.offset(state.offsetMin),
        decreaseLabel = stringResource(StringsR.string.photos_edit_date_zone_less),
        increaseLabel = stringResource(StringsR.string.photos_edit_date_zone_more),
        onStep = state::stepOffset
    )
}

/** Label, then `‹ value ›`; the value is read with the label, the buttons carry their own labels. */
@Composable
private fun Stepper(label: String, value: String, decreaseLabel: String, increaseLabel: String, onStep: (Int) -> Unit) {
    val c = BentoTheme.colors
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 4.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            label,
            color = c.ink,
            style = BentoTheme.typography.body,
            modifier = Modifier.weight(1f).semantics { contentDescription = "$label, $value" }
        )
        BentoIconButton(BentoIcons.ChevronLeft, decreaseLabel, { onStep(-1) })
        Text(
            value,
            color = c.ink,
            style = BentoTheme.typography.bodyStrong.copy(fontFeatureSettings = "tnum"),
            textAlign = TextAlign.Center,
            modifier = Modifier.widthIn(min = 72.dp).clearAndSetSemantics {}
        )
        BentoIconButton(BentoIcons.ChevronRight, increaseLabel, { onStep(1) })
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DateDialog(initial: LocalDate, onPick: (LocalDate) -> Unit, onDismiss: () -> Unit) {
    val picker = rememberDatePickerState(initialSelectedDateMillis = EditDateMath.pickerMillis(initial))
    DatePickerDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            BentoButton(
                stringResource(StringsR.string.photos_edit_date_pick),
                {
                    picker.selectedDateMillis?.let { onPick(EditDateMath.fromPickerMillis(it)) }
                    onDismiss()
                },
                variant = BentoButtonVariant.Ghost
            )
        },
        dismissButton = {
            BentoButton(
                stringResource(StringsR.string.common_action_cancel),
                onDismiss,
                variant = BentoButtonVariant.Ghost
            )
        }
    ) {
        DatePicker(state = picker)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TimeDialog(initial: LocalTime, onPick: (LocalTime) -> Unit, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val picker = rememberTimePickerState(
        initialHour = initial.hour,
        initialMinute = initial.minute,
        is24Hour = android.text.format.DateFormat.is24HourFormat(context)
    )
    AlertDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            BentoButton(
                stringResource(StringsR.string.photos_edit_date_pick),
                {
                    onPick(LocalTime.of(picker.hour, picker.minute))
                    onDismiss()
                },
                variant = BentoButtonVariant.Ghost
            )
        },
        dismissButton = {
            BentoButton(
                stringResource(StringsR.string.common_action_cancel),
                onDismiss,
                variant = BentoButtonVariant.Ghost
            )
        },
        title = { Text(stringResource(StringsR.string.photos_edit_date_time)) },
        text = { TimePicker(state = picker) }
    )
}
