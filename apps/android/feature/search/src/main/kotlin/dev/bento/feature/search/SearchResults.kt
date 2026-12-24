package dev.bento.feature.search

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import coil3.compose.rememberAsyncImagePainter
import dev.bento.api.BentoImage
import dev.bento.api.generated.SearchItemResponse
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.Badge
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconSize
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.FileKind
import dev.bento.designsystem.component.KindIcon
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SectionHeader
import dev.bento.designsystem.component.Thumbnail
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.files.LocalBentoImageLoader
import dev.bento.strings.R as StringsR

@Composable
internal fun NoResults(state: SearchState, actions: SearchActions) {
    val withFilters = state.filters.active
    EmptyState(
        title = if (state.query.isNotBlank()) {
            stringResource(StringsR.string.search_empty_title, state.query.trim())
        } else {
            stringResource(StringsR.string.search_empty_title_filters)
        },
        body = stringResource(
            if (withFilters) StringsR.string.search_empty_body_filters else StringsR.string.search_empty_body
        ),
        icon = BentoIcons.Search,
        modifier = Modifier.fillMaxSize().padding(24.dp),
        action = {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                if (canSearchEverywhere(state)) {
                    BentoButton(
                        stringResource(StringsR.string.search_empty_everywhere),
                        actions.onEverywhere,
                        variant = BentoButtonVariant.Primary
                    )
                }
                if (withFilters) {
                    BentoButton(
                        stringResource(StringsR.string.search_empty_remove_filters),
                        actions.onClearFilters
                    )
                }
            }
        }
    )
}

@Composable
internal fun Results(state: SearchState, actions: SearchActions) {
    val groups = state.grouped
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 24.dp)) {
        if (state.indexing) {
            item {
                Callout(
                    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    tone = CalloutTone.Info,
                    body = stringResource(StringsR.string.search_indexing),
                    icon = BentoIcons.Sparkles
                )
            }
        }
        groups.forEach { (group, items) -> group(group, items, state, actions) }
        if (state.nextCursor != null) {
            item {
                BentoButton(
                    stringResource(StringsR.string.search_load_more),
                    actions.onLoadMore,
                    Modifier.fillMaxWidth().padding(16.dp),
                    variant = BentoButtonVariant.Ghost,
                    loading = state.loadingMore
                )
            }
        }
    }
}

private fun LazyListScope.group(
    group: ResultGroup,
    items: List<SearchItemResponse>,
    state: SearchState,
    actions: SearchActions
) {
    val title = groupTitleRes(group)
    item(key = "header:$group") { SectionHeader(stringResource(title)) }
    if (group == ResultGroup.Photos) {
        item(key = "strip") {
            LazyRow(
                contentPadding = PaddingValues(horizontal = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                items(items, key = { "${it.type}:${it.id}" }) { item -> PhotoHit(item, state, actions) }
            }
        }
    } else {
        items(items, key = { "${it.type}:${it.id}" }) { item -> ResultRow(item, state, actions) }
    }
}

@Composable
private fun PhotoHit(item: SearchItemResponse, state: SearchState, actions: SearchActions) {
    val loader = LocalBentoImageLoader.current
    val space = spaceText(item, state)
    val label = listOfNotNull(stringResource(photoHitLabelRes(item), item.title), space).joinToString()
    val painter = if (loader != null &&
        item.assetId != null
    ) {
        rememberAsyncImagePainter(BentoImage.thumbnail(item.assetId!!), loader)
    } else {
        null
    }
    val location = remember(item) { fileLocation(item) }
    val locationLabel = stringResource(openLocationLabelRes(item))
    var menu by remember { mutableStateOf(false) }
    Box(
        Modifier.size(112.dp).padding(2.dp).semantics(mergeDescendants = true) {
            locationAction(location, locationLabel, actions)
        }
    ) {
        Thumbnail(
            painter = painter,
            contentDescription = label,
            modifier = Modifier.fillMaxSize().clickableHit(
                onLongClick = location?.let { { menu = true } }
            ) { actions.onOpen(item) },
            placeholder = {
                Box(Modifier.fillMaxSize().background(BentoTheme.colors.subtle)) {
                    KindIcon(FileKind.Image, Modifier.align(Alignment.Center))
                }
            }
        )
        if (space != null) {
            Badge(space, Modifier.align(Alignment.BottomStart).padding(4.dp).clearAndSetSemantics {})
        }
        if (location != null) LocationMenu(menu, locationLabel, { menu = false }) { actions.onOpenLocation(location) }
    }
}

/** "En Familia" on the hits of `Todos mis espacios`; null when every hit is from the space on screen. */
@Composable
private fun spaceText(item: SearchItemResponse, state: SearchState): String? {
    if (!state.allSpaces) return null
    val name = when (item.spaceId) {
        SpaceRef.PERSONAL_ID -> stringResource(StringsR.string.spaces_personal)
        else -> state.spaces[item.spaceId] ?: stringResource(StringsR.string.spaces_unnamed)
    }
    return stringResource(StringsR.string.spaces_search_result, name)
}

@OptIn(ExperimentalFoundationApi::class)
private fun Modifier.clickableHit(onLongClick: (() -> Unit)?, onClick: () -> Unit): Modifier =
    clip(BentoShapes.xs).combinedClickable(onLongClick = onLongClick, onClick = onClick)

/** TalkBack reaches "Abrir ubicación" as a custom action (the long press has no label of its own). */
private fun SemanticsPropertyReceiver.locationAction(location: FileLocation?, label: String, actions: SearchActions) {
    if (location == null) return
    customActions = listOf(
        CustomAccessibilityAction(label) {
            actions.onOpenLocation(location)
            true
        }
    )
}

/** The long-press menu of a result: "Abrir ubicación del archivo" (or "de la carpeta"). */
@Composable
private fun LocationMenu(expanded: Boolean, label: String, onDismiss: () -> Unit, onOpenLocation: () -> Unit) {
    val c = BentoTheme.colors
    DropdownMenu(expanded = expanded, onDismissRequest = onDismiss, containerColor = c.raised) {
        DropdownMenuItem(
            text = { Text(label, color = c.ink, style = BentoTheme.typography.body) },
            leadingIcon = { BentoIcon(BentoIcons.Folder, null, tint = c.kindFolder) },
            onClick = {
                onDismiss()
                onOpenLocation()
            },
            modifier = Modifier.testTag(OPEN_LOCATION_TAG)
        )
    }
}

/** Test tag of the "Abrir ubicación" menu entry. */
const val OPEN_LOCATION_TAG = "search-open-location"

@Composable
private fun ResultRow(item: SearchItemResponse, state: SearchState, actions: SearchActions) {
    val query = state.query
    val c = BentoTheme.colors
    val kind = resultKind(item)
    val reasons = MatchReasons.of(item)
    val reasonText = reasons.map { reasonLabel(it, item, query) }.distinct().joinToString(" · ")
    val snippet = snippetOf(item)
    val typeLabel = resultTypeLabelRes(item)
    val supporting = listOfNotNull(
        if (typeLabel !=
            null
        ) {
            stringResource(typeLabel)
        } else {
            resultSubtitle(item)
        },
        spaceText(item, state)
    ).joinToString(" · ")
    val location = remember(item) { fileLocation(item) }
    val locationLabel = stringResource(openLocationLabelRes(item))
    var menu by remember { mutableStateOf(false) }
    Column(
        Modifier.fillMaxWidth()
    ) {
        Box {
            ListRow(
                headline = item.title,
                supporting = supporting.ifEmpty { null },
                leading = { KindIcon(kind) },
                onClick = { actions.onOpen(item) },
                onLongClick = location?.let { { menu = true } },
                modifier = Modifier.semantics(mergeDescendants = true) {
                    locationAction(location, locationLabel, actions)
                }
            )
            if (location != null) {
                LocationMenu(menu, locationLabel, { menu = false }) { actions.onOpenLocation(location) }
            }
        }
        Row(
            Modifier.fillMaxWidth().padding(start = 70.dp, end = 16.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            BentoIcon(BentoIcons.Sparkles, null, tint = c.accent, size = BentoIconSize.Dense)
            Text(
                highlighted(reasonText, query, c.accentInk),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
        }
        if (snippet != null) {
            Text(
                snippetText(snippet, c.ink),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().padding(
                    start = 70.dp,
                    end = 16.dp,
                    bottom = 8.dp
                ).testTag(SNIPPET_TAG)
            )
        }
    }
}

/** Test tag of a result's snippet line. */
const val SNIPPET_TAG = "search-snippet"

/** The backend's excerpt with its matched ranges in bold ink (the ranges come from the server, not the query). */
fun snippetText(snippet: Snippet, color: androidx.compose.ui.graphics.Color): AnnotatedString = buildAnnotatedString {
    append(snippet.text)
    snippet.ranges.forEach { range ->
        addStyle(
            SpanStyle(fontWeight = FontWeight.SemiBold, color = color),
            range.first,
            range.last + 1
        )
    }
}

@Composable
private fun reasonLabel(reason: MatchReason, item: SearchItemResponse, query: String): String {
    val copy = reasonCopy(reason, item)
    val fragment = query.trim()
    val page = copy.page
    return when {
        page != null -> stringResource(copy.res, page, fragment)
        copy.quotesQuery -> stringResource(copy.res, fragment)
        else -> stringResource(copy.res)
    }
}

/** Bold + accent ink on every fragment of [text] that matches the query (accent-insensitive). */
fun highlighted(text: String, query: String, color: androidx.compose.ui.graphics.Color): AnnotatedString {
    val ranges = highlights(text, query)
    if (ranges.isEmpty()) return AnnotatedString(text)
    return buildAnnotatedString {
        append(text)
        ranges.forEach { range ->
            addStyle(
                SpanStyle(fontWeight = FontWeight.SemiBold, color = color),
                range.first,
                range.last + 1
            )
        }
    }
}
