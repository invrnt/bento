package dev.bento.feature.search

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.Text
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoChip
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SectionHeader
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** Before typing: recents (swipe or action to remove) and suggestion chips (types, time, folders, albums). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun IdleBody(state: SearchState, actions: SearchActions) {
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 24.dp)) {
        if (state.recents.isNotEmpty()) {
            item {
                SectionHeader(
                    stringResource(StringsR.string.search_recent),
                    actionLabel = stringResource(StringsR.string.search_recent_clear),
                    onAction = actions.onClearRecents
                )
            }
            items(state.recents, key = { "recent:$it" }) { recent -> RecentRow(recent, actions) }
            item {
                Text(
                    stringResource(StringsR.string.search_recent_local),
                    color = BentoTheme.colors.inkSubtle,
                    style = BentoTheme.typography.metadata,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                )
            }
        }
        item { SectionHeader(stringResource(StringsR.string.search_suggest_types)) }
        item {
            FlowRow(
                Modifier.padding(horizontal = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                SUGGESTED_KINDS.forEach { kind ->
                    BentoChip(kindLabel(kind), { actions.onKind(kind) }, leadingIcon = kindIcon(kind))
                }
            }
        }
        item { SectionHeader(stringResource(StringsR.string.search_suggest_time)) }
        item { Box(Modifier.padding(horizontal = 16.dp)) { DateChips(state, actions) } }
        if (state.suggestions.folders.isNotEmpty()) {
            item { SectionHeader(stringResource(StringsR.string.search_suggest_folders)) }
            item {
                FlowRow(
                    Modifier.padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    state.suggestions.folders.forEach { folder ->
                        BentoChip(folder.name, { actions.onFolder(folder) }, leadingIcon = BentoIcons.FolderClosed)
                    }
                }
            }
        }
        if (state.suggestions.albums.isNotEmpty()) {
            item { SectionHeader(stringResource(StringsR.string.search_suggest_albums)) }
            item {
                FlowRow(
                    Modifier.padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    state.suggestions.albums.forEach { album ->
                        BentoChip(album.title, {
                            actions.onOpenAlbum(album.id)
                        }, leadingIcon = BentoIcons.SquareLibrary)
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RecentRow(recent: String, actions: SearchActions) {
    val dismiss = rememberSwipeToDismissBoxState()
    LaunchedEffect(dismiss.currentValue) {
        if (dismiss.currentValue !=
            androidx.compose.material3.SwipeToDismissBoxValue.Settled
        ) {
            actions.onRemoveRecent(recent)
        }
    }
    val removeLabel = stringResource(StringsR.string.search_recent_remove, recent)
    SwipeToDismissBox(dismiss, backgroundContent = {
        Box(Modifier.fillMaxSize().background(BentoTheme.colors.dangerSoft))
    }) {
        ListRow(
            headline = recent,
            modifier = Modifier.background(BentoTheme.colors.tray).semantics {
                customActions =
                    listOf(CustomAccessibilityAction(removeLabel) { actions.onRemoveRecent(recent).let { true } })
            },
            leading = { BentoIcon(BentoIcons.History, null, tint = BentoTheme.colors.inkSubtle) },
            trailing = { BentoIconButton(BentoIcons.X, removeLabel, { actions.onRemoveRecent(recent) }, dense = true) },
            onClick = { actions.onRecent(recent) }
        )
    }
}
