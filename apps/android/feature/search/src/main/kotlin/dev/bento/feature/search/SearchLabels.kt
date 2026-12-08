package dev.bento.feature.search

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

@Composable
internal fun kindLabel(kind: SearchKind): String = stringResource(kindLabelRes(kind))

@Composable
internal fun originLabel(origin: OriginFilter): String = stringResource(originLabelRes(origin))

internal fun originIcon(origin: OriginFilter) = when (origin) {
    OriginFilter.ThisPhone -> BentoIcons.Smartphone
    OriginFilter.OtherDevices -> BentoIcons.Laptop
    OriginFilter.Telegram -> BentoIcons.Send
}

@Composable
internal fun dateLabel(date: DateFilter): String = when (date) {
    is DateFilter.ThisMonth -> stringResource(StringsR.string.search_date_this_month)

    is DateFilter.LastYear -> stringResource(StringsR.string.search_date_last_year)

    is DateFilter.Year -> date.year.toString()

    is DateFilter.Range -> {
        val format = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM)
        stringResource(StringsR.string.search_date_range, date.from.format(format), date.to.format(format))
    }
}

@Composable
internal fun deviceLabel(device: SearchDevice): String =
    device.name ?: stringResource(StringsR.string.search_device_unnamed)

internal fun kindIcon(kind: SearchKind) = when (kind) {
    SearchKind.Photos -> BentoIcons.Images
    SearchKind.Videos -> BentoIcons.Play
    SearchKind.Pdf, SearchKind.Documents -> BentoIcons.FileText
    SearchKind.Sheets -> BentoIcons.FileSpreadsheet
    SearchKind.Folders -> BentoIcons.FolderClosed
    SearchKind.Albums -> BentoIcons.SquareLibrary
}
