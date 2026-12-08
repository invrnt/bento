package dev.bento.feature.search

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

@Composable
fun OriginSheetBody(selected: OriginFilter?, onPick: (OriginFilter?) -> Unit) {
    dev.bento.feature.files.SheetBody(stringResource(StringsR.string.search_filter_origin_title)) {
        ListRow(
            headline = stringResource(StringsR.string.search_filter_any),
            leading = { BentoIcon(if (selected == null) BentoIcons.Check else BentoIcons.MonitorSmartphone, null) },
            onClick = { onPick(null) },
            selected = selected == null
        )
        OriginFilter.entries.forEach { origin ->
            ListRow(
                headline = originLabel(origin),
                leading = { BentoIcon(if (selected == origin) BentoIcons.Check else originIcon(origin), null) },
                onClick = { onPick(origin) },
                selected = selected == origin
            )
        }
    }
}

/** Dispositivo: which device added it (`device_id`); the list comes from the search facet or the vault's devices. */
@Composable
fun DeviceSheetBody(devices: List<SearchDevice>, selected: SearchDevice?, onPick: (SearchDevice?) -> Unit) {
    dev.bento.feature.files.SheetBody(stringResource(StringsR.string.search_filter_device_title)) {
        ListRow(
            headline = stringResource(StringsR.string.search_filter_any),
            leading = { BentoIcon(if (selected == null) BentoIcons.Check else BentoIcons.MonitorSmartphone, null) },
            onClick = { onPick(null) },
            selected = selected == null
        )
        val rows = deviceRows(devices, selected)
        rows.forEach { device ->
            val chosen = selected?.id == device.id
            ListRow(
                headline = deviceLabel(device),
                leading = { BentoIcon(if (chosen) BentoIcons.Check else BentoIcons.Smartphone, null) },
                onClick = { onPick(device) },
                selected = chosen
            )
        }
        if (rows.isEmpty()) {
            Text(
                stringResource(StringsR.string.search_device_none),
                color = BentoTheme.colors.inkMuted,
                style = BentoTheme.typography.metadata,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp)
            )
        }
    }
}

@Composable
fun KindSheetBody(selected: SearchKind?, onPick: (SearchKind?) -> Unit) {
    dev.bento.feature.files.SheetBody(stringResource(StringsR.string.search_filter_kind_title)) {
        ListRow(
            headline = stringResource(StringsR.string.search_filter_any),
            leading = { BentoIcon(if (selected == null) BentoIcons.Check else BentoIcons.Search, null) },
            onClick = { onPick(null) },
            selected = selected == null
        )
        SearchKind.entries.forEach { kind ->
            ListRow(
                headline = kindLabel(kind),
                leading = { BentoIcon(if (selected == kind) BentoIcons.Check else kindIcon(kind), null) },
                onClick = { onPick(kind) },
                selected = selected == kind
            )
        }
    }
}
