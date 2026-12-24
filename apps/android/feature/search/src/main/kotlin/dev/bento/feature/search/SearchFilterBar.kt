package dev.bento.feature.search

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoChip
import dev.bento.designsystem.component.BentoFilterChip
import dev.bento.designsystem.component.SectionHeader
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/**
 * Filter chips (Tipo, Fecha, Carpeta, Origen, Dispositivo), each opening its sheet (a dropdown for TalkBack); active
 * ones show their value and read "Tipo: Fotos", with a custom action to remove just that filter.
 */
@Composable
internal fun FilterRow(state: SearchState, actions: SearchActions) {
    val filters = state.filters
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        if (state.spaces.isNotEmpty()) {
            BentoFilterChip(
                stringResource(StringsR.string.spaces_search_all),
                selected = state.allSpaces,
                onSelectedChange = actions.onAllSpaces,
                leadingIcon = BentoIcons.Users
            )
        }
        SearchFilterChip(
            name = stringResource(StringsR.string.search_filter_kind),
            value = filters.kind?.let { kindLabel(it) },
            icon = BentoIcons.SlidersHorizontal,
            onOpen = { actions.onSheet(FilterSheet.Kind) },
            onRemove = { actions.onKind(null) }
        )
        SearchFilterChip(
            name = stringResource(StringsR.string.search_filter_date),
            value = filters.date?.let { dateLabel(it) },
            icon = BentoIcons.Calendar,
            onOpen = { actions.onSheet(FilterSheet.Date) },
            onRemove = { actions.onDate(null) }
        )
        SearchFilterChip(
            name = stringResource(StringsR.string.search_filter_folder),
            value = filters.folder?.let { stringResource(StringsR.string.search_filter_folder_value, it.name) },
            icon = BentoIcons.FolderClosed,
            onOpen = { actions.onSheet(FilterSheet.Folder) },
            onRemove = { actions.onFolder(null) }
        )
        SearchFilterChip(
            name = stringResource(StringsR.string.search_filter_origin),
            value = filters.origin?.let { originLabel(it) },
            icon = BentoIcons.MonitorSmartphone,
            onOpen = { actions.onSheet(FilterSheet.Origin) },
            onRemove = { actions.onOrigin(null) }
        )
        SearchFilterChip(
            name = stringResource(StringsR.string.search_filter_device),
            value = filters.device?.let { deviceLabel(it) },
            icon = BentoIcons.Smartphone,
            onOpen = { actions.onSheet(FilterSheet.Device) },
            onRemove = { actions.onDevice(null) }
        )
        if (filters.active) {
            BentoChip(
                stringResource(StringsR.string.search_empty_remove_filters),
                actions.onClearFilters,
                trailingIcon = BentoIcons.X
            )
        }
    }
}

@Composable
private fun SearchFilterChip(
    name: String,
    value: String?,
    icon: ImageVector,
    onOpen: () -> Unit,
    onRemove: () -> Unit
) {
    val description = value?.let { stringResource(StringsR.string.common_label_value, name, it) } ?: name
    val removeLabel = value?.let { stringResource(StringsR.string.search_filter_remove, name) }
    BentoChip(
        label = value ?: name,
        onClick = onOpen,
        leadingIcon = icon,
        selected = value != null,
        role = Role.DropdownList,
        modifier = Modifier.semantics {
            contentDescription = description
            if (removeLabel !=
                null
            ) {
                customActions = listOf(CustomAccessibilityAction(removeLabel) { onRemove().let { true } })
            }
        }
    )
}

/** ≥ 840 dp: filters as a side pane. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun FilterPane(state: SearchState, actions: SearchActions, modifier: Modifier) {
    val filters = state.filters
    LazyColumn(modifier.background(BentoTheme.colors.surface), contentPadding = PaddingValues(16.dp)) {
        item { SectionHeader(stringResource(StringsR.string.search_filters_title)) }
        if (state.spaces.isNotEmpty()) {
            item {
                BentoFilterChip(
                    stringResource(StringsR.string.spaces_search_all),
                    selected = state.allSpaces,
                    onSelectedChange = actions.onAllSpaces,
                    leadingIcon = BentoIcons.Users
                )
            }
        }
        item { SectionHeader(stringResource(StringsR.string.search_filter_kind)) }
        item {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                SearchKind.entries.forEach { kind ->
                    BentoFilterChip(kindLabel(kind), selected = filters.kind == kind, onSelectedChange = {
                        actions.onKind(if (it) kind else null)
                    })
                }
            }
        }
        item { SectionHeader(stringResource(StringsR.string.search_filter_date)) }
        item { DateChips(state, actions) }
        item { SectionHeader(stringResource(StringsR.string.search_filter_folder)) }
        item {
            BentoFilterChip(
                filters.folder?.let { stringResource(StringsR.string.search_filter_folder_value, it.name) }
                    ?: stringResource(StringsR.string.search_filter_any),
                selected = filters.folder != null,
                onSelectedChange = { actions.onSheet(FilterSheet.Folder) },
                leadingIcon = BentoIcons.FolderClosed
            )
        }
        item { SectionHeader(stringResource(StringsR.string.search_filter_origin)) }
        item {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                OriginFilter.entries.forEach { origin ->
                    BentoFilterChip(originLabel(origin), selected = filters.origin == origin, onSelectedChange = {
                        actions.onOrigin(if (it) origin else null)
                    })
                }
            }
        }
        item { SectionHeader(stringResource(StringsR.string.search_filter_device)) }
        item {
            BentoFilterChip(
                filters.device?.let { deviceLabel(it) } ?: stringResource(StringsR.string.search_filter_any),
                selected = filters.device != null,
                onSelectedChange = { actions.onSheet(FilterSheet.Device) },
                leadingIcon = BentoIcons.Smartphone
            )
        }
        if (filters.active) {
            item {
                BentoButton(
                    stringResource(StringsR.string.search_empty_remove_filters),
                    actions.onClearFilters,
                    Modifier.padding(top = 16.dp),
                    variant = BentoButtonVariant.Ghost
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DateChips(state: SearchState, actions: SearchActions) {
    val date = state.filters.date
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        BentoFilterChip(stringResource(StringsR.string.search_date_this_month), date is DateFilter.ThisMonth, {
            if (it) actions.onThisMonth() else actions.onDate(null)
        })
        BentoFilterChip(stringResource(StringsR.string.search_date_last_year), date is DateFilter.LastYear, {
            if (it) actions.onLastYear() else actions.onDate(null)
        })
        state.suggestions.years.forEach { year ->
            BentoFilterChip(year.toString(), (date as? DateFilter.Year)?.year == year, {
                if (it) actions.onYear(year) else actions.onDate(null)
            })
        }
    }
}
