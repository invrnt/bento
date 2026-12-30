package dev.bento.feature.collections

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.paging.LoadState
import androidx.paging.compose.collectAsLazyPagingItems
import dev.bento.api.BentoImage
import dev.bento.api.generated.FaceBoxResponse
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleStatusResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoDialog
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.LocalBentoImageLoader
import dev.bento.feature.photos.PagingMediaCells
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.launch

object PeopleTestTags {
    const val Grid = "people:grid"
    const val Menu = "people:menu"
    fun person(id: String) = "people:person:$id"
}

// --- Face crops -------------------------------------------------------------------------------------------------

/** How much of the photo around the face the crop shows (1 = the face box only); same as the web's FaceCrop. */
private const val FACE_MARGIN = 1.6f

/**
 * The square of the photo ([width] × [height] pixels) around face [box] (`[x, y, w, h]`, fractions of the photo),
 * with a margin, kept inside the photo.
 */
fun faceCropRect(box: List<Double>, width: Float, height: Float): Rect {
    if (width <= 0f || height <= 0f) return Rect(0f, 0f, width, height)
    val x = box.getOrElse(0) { 0.0 }.toFloat()
    val y = box.getOrElse(1) { 0.0 }.toFloat()
    val w = box.getOrElse(2) { 1.0 }.toFloat()
    val h = box.getOrElse(3) { 1.0 }.toFloat()
    val side =
        minOf(maxOf(w * width, h * height) * FACE_MARGIN, width, height).takeIf { it > 0f } ?: minOf(width, height)
    val centerX = (x + w / 2f) * width
    val centerY = (y + h / 2f) * height
    val left = (centerX - side / 2f).coerceIn(0f, width - side)
    val top = (centerY - side / 2f).coerceIn(0f, height - side)
    return Rect(left, top, left + side, top + side)
}

/** The thumbnail size that still gives the face about [pixels] pixels. */
fun faceSourceSize(box: List<Double>, pixels: Int): Int {
    val faceSide = maxOf(box.getOrElse(2) { 1.0 }, 0.01) * FACE_MARGIN
    val needed = pixels / faceSide
    return when {
        needed <= 256 -> 256
        needed <= 512 -> 512
        else -> 1024
    }
}

/** Draws the face square of [inner] (a whole photo) to fill its bounds. */
private class FaceCropPainter(private val inner: Painter, private val box: List<Double>) : Painter() {
    override val intrinsicSize: Size = Size.Unspecified

    override fun DrawScope.onDraw() {
        val source = inner.intrinsicSize
        if (source == Size.Unspecified || source.width <= 0f || source.height <= 0f) return
        val crop = faceCropRect(box, source.width, source.height)
        val scale = size.width / crop.width
        clipRect {
            translate(-crop.left * scale, -crop.top * scale) {
                with(inner) { draw(Size(source.width * scale, source.height * scale)) }
            }
        }
    }
}

/** A round face crop from the photo's thumbnail; decorative (the person's name is always next to it). */
@Composable
fun FaceAvatar(cover: FaceBoxResponse?, size: Dp, modifier: Modifier = Modifier) {
    val c = BentoTheme.colors
    val loader = LocalBentoImageLoader.current
    Box(
        modifier.size(size).clip(CircleShape).background(c.subtle),
        contentAlignment = Alignment.Center
    ) {
        val painter = if (cover != null && loader != null) rememberFacePainter(cover, size) else null
        if (painter != null) {
            androidx.compose.foundation.Image(painter, contentDescription = null, modifier = Modifier.fillMaxSize())
        } else {
            BentoIcon(BentoIcons.User, null, tint = c.inkSubtle, modifier = Modifier.size(size / 2))
        }
    }
}

@Composable
private fun rememberFacePainter(cover: FaceBoxResponse, size: Dp): Painter? {
    val loader = LocalBentoImageLoader.current ?: return null
    val context = LocalContext.current
    val pixels = with(androidx.compose.ui.platform.LocalDensity.current) { size.roundToPx() }
    val source = faceSourceSize(cover.box, pixels)
    val request = remember(cover.assetId, source) {
        coil3.request.ImageRequest.Builder(context).data(BentoImage.thumbnail(cover.assetId)).size(source).build()
    }
    val painter = coil3.compose.rememberAsyncImagePainter(request, loader)
    val state by painter.state.collectAsStateWithLifecycle()
    val loaded = state as? coil3.compose.AsyncImagePainter.State.Success ?: return null
    return remember(loaded, cover.box) { FaceCropPainter(loaded.painter, cover.box) }
}

// --- Personas ---------------------------------------------------------------------------------------------------

@Composable
fun PeopleRoute(navigation: CollectionsNavigation) {
    val vm: PeopleViewModel = hiltViewModel()
    val state by vm.state.collectAsStateWithLifecycle()
    val showHidden by vm.showHidden.collectAsStateWithLifecycle()
    val snackbar = remember { BentoSnackbarHostState() }
    CompositionLocalProvider(LocalBentoImageLoader provides vm.imageLoader) {
        PeopleContent(
            state = state,
            showHidden = showHidden,
            onShowHidden = vm::setShowHidden,
            onOpen = navigation.openPerson,
            onBack = navigation.back,
            onRetry = vm::load,
            onName = vm.manage::requestName,
            snackbar = snackbar
        )
        PersonActionsHost(vm.manage, snackbar)
    }
}

/**
 * Personas: named people first, then the groups to name, as round face crops with name and photo count. Tapping a
 * person opens their photos; an unnamed group shows "Añadir nombre", which opens the name sheet.
 */
@Composable
fun PeopleContent(
    state: Loadable<PeopleListResponse>,
    showHidden: Boolean,
    onShowHidden: (Boolean) -> Unit,
    onOpen: (String) -> Unit,
    onBack: () -> Unit,
    onRetry: () -> Unit,
    onName: (PersonResponse) -> Unit,
    modifier: Modifier = Modifier,
    snackbar: BentoSnackbarHostState = remember { BentoSnackbarHostState() }
) {
    val c = BentoTheme.colors
    Box(modifier.fillMaxSize().background(c.surface)) {
        Column(Modifier.fillMaxSize()) {
            CollectionTopBar(stringResource(StringsR.string.people_title), onBack)
            when (state) {
                Loadable.Loading -> LoadingState(Modifier.fillMaxSize())

                Loadable.Failed -> ErrorState(
                    stringResource(StringsR.string.people_error),
                    Modifier.fillMaxSize().padding(24.dp),
                    onRetry = onRetry
                )

                is Loadable.Ready -> PeopleGrid(state.value, showHidden, onShowHidden, onOpen, onName)
            }
        }
        BentoSnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).fillMaxWidth())
    }
}

@Composable
private fun PeopleGrid(
    list: PeopleListResponse,
    showHidden: Boolean,
    onShowHidden: (Boolean) -> Unit,
    onOpen: (String) -> Unit,
    onName: (PersonResponse) -> Unit
) {
    val status = list.status
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minSize = 104.dp),
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, bottom = 96.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.fillMaxSize().testTag(PeopleTestTags.Grid)
    ) {
        analysisLine(status)
        if (list.items.isEmpty()) {
            line("empty") {
                val off = !status.enabled
                EmptyState(
                    title = stringResource(
                        if (off) StringsR.string.people_off_title else StringsR.string.people_empty_title
                    ),
                    body = stringResource(
                        if (off) StringsR.string.people_off_body else StringsR.string.people_empty_body
                    ),
                    icon = BentoIcons.ScanFace,
                    modifier = Modifier.padding(vertical = 24.dp)
                )
            }
        }
        items(list.items.size, key = { list.items[it].id }) { index ->
            val person = list.items[index]
            PersonCard(person, onOpen = { onOpen(person.id) }, onName = { onName(person) })
        }
        if (list.items.isNotEmpty() || showHidden) {
            line("hidden") {
                SwitchRow(
                    title = stringResource(StringsR.string.people_show_hidden),
                    checked = showHidden,
                    onCheckedChange = onShowHidden,
                    modifier = Modifier.padding(top = 8.dp)
                )
            }
        }
    }
}

private fun LazyGridScope.line(key: String, content: @Composable () -> Unit) =
    item(key = key, span = { GridItemSpan(maxLineSpan) }) { content() }

/** "Revisando tus fotos · 120 de 2.400" while desktop still has photos to go through. */
private fun LazyGridScope.analysisLine(status: PeopleStatusResponse) {
    if (!status.enabled || status.photos <= 0 || status.analyzed >= status.photos) return
    line("progress") {
        Text(
            stringResource(StringsR.string.people_analyzing, formatCount(status.analyzed), formatCount(status.photos)),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.metadata,
            modifier = Modifier.padding(start = 4.dp, top = 4.dp, bottom = 4.dp)
        )
    }
}

@Composable
private fun PersonCard(person: PersonResponse, onOpen: () -> Unit, onName: () -> Unit) {
    val c = BentoTheme.colors
    val count = pluralCountResource(StringsR.plurals.people_photos, person.photoCount.toInt())
    val name = person.name
    val label = if (name != null) {
        stringResource(StringsR.string.people_open_named, name)
    } else {
        stringResource(StringsR.string.people_open_unnamed, count)
    }
    Column(
        Modifier
            .clip(BentoShapes.lg)
            .clickable(onClickLabel = label, role = Role.Button, onClick = onOpen)
            .padding(4.dp)
            .testTag(PeopleTestTags.person(person.id))
            .semantics(mergeDescendants = true) {},
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        FaceAvatar(person.cover, 96.dp, Modifier.padding(top = 4.dp).alpha(if (person.hidden) HIDDEN_ALPHA else 1f))
        Box(Modifier.padding(top = 4.dp).heightIn(min = 36.dp), contentAlignment = Alignment.Center) {
            if (name != null) {
                Text(
                    name,
                    color = c.ink,
                    style = BentoTheme.typography.labelStrong,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            } else {
                Text(
                    stringResource(StringsR.string.people_add_name),
                    color = c.accentInk,
                    style = BentoTheme.typography.labelStrong,
                    textAlign = TextAlign.Center,
                    maxLines = 2,
                    modifier = Modifier
                        .clip(BentoShapes.sm)
                        .clickable(role = Role.Button, onClick = onName)
                        .padding(horizontal = 6.dp, vertical = 8.dp)
                )
            }
        }
        Text(count, color = c.inkMuted, style = BentoTheme.typography.metadata, maxLines = 1)
    }
}

/** A hidden person (shown with "Mostrar personas ocultas") is dimmed. */
private const val HIDDEN_ALPHA = 0.45f

// --- A person's page --------------------------------------------------------------------------------------------

@Composable
fun PersonRoute(personId: String, navigation: CollectionsNavigation) {
    val vm = hiltViewModel<PersonViewModel, PersonViewModel.Factory>(key = "person:$personId") { it.create(personId) }
    val state by vm.state.collectAsStateWithLifecycle()
    val gone by vm.gone.collectAsStateWithLifecycle()
    val items = vm.cells.collectAsLazyPagingItems()
    val monthItems = vm.monthCells.collectAsLazyPagingItems()
    val live = remember(items) { PagingMediaCells(items) }
    val liveMonth = remember(monthItems) { PagingMediaCells(monthItems) }
    val refresh = items.loadState.refresh
    val snackbar = remember { BentoSnackbarHostState() }
    val person = (state as? Loadable.Ready)?.value
    val name = person?.name
    CompositionLocalProvider(LocalBentoImageLoader provides vm.imageLoader) {
        if (gone) {
            Column(Modifier.fillMaxSize().background(BentoTheme.colors.surface)) {
                CollectionTopBar(stringResource(StringsR.string.people_title), navigation.back)
                EmptyState(
                    title = stringResource(StringsR.string.people_gone_title),
                    body = stringResource(StringsR.string.people_gone_body),
                    icon = BentoIcons.ScanFace,
                    modifier = Modifier.fillMaxSize().padding(24.dp)
                )
            }
            return@CompositionLocalProvider
        }
        CollectionGridScreen(
            title = name ?: stringResource(StringsR.string.people_unnamed),
            cellsFor = { if (it.dayHeaders) live else liveMonth },
            isEmpty = items.itemCount == 0 && refresh is LoadState.NotLoading,
            loading = state is Loadable.Loading || (items.itemCount == 0 && refresh is LoadState.Loading),
            failed = state is Loadable.Failed || (items.itemCount == 0 && refresh is LoadState.Error),
            actions = vm.actions,
            snackbar = snackbar,
            onBack = navigation.back,
            onOpen = { id, position -> openFromSnapshot(vm.sessions, live, id, position, navigation) },
            onRetry = {
                vm.load()
                items.retry()
            },
            pageAction = person?.let {
                PageAction(
                    BentoIcons.UserX,
                    if (name != null) {
                        stringResource(StringsR.string.people_not_this_person, name)
                    } else {
                        stringResource(StringsR.string.people_not_this_person_unnamed)
                    },
                    vm::notThisPerson
                )
            },
            topActions = {
                if (person != null) {
                    PersonMenu(
                        person,
                        onName = { vm.manage.requestName(person) },
                        onMerge = { vm.manage.requestMerge(person) },
                        onHide = { vm.manage.setHidden(person, !person.hidden) }
                    )
                }
            },
            empty = {
                EmptyState(
                    title = stringResource(StringsR.string.people_gone_title),
                    body = stringResource(StringsR.string.people_gone_body),
                    icon = BentoIcons.ScanFace,
                    modifier = Modifier.fillMaxSize().padding(24.dp)
                )
            }
        )
        PersonActionsHost(vm.manage, snackbar)
    }
}

/** A person's overflow: name or rename, merge, hide or show. */
@Composable
fun PersonMenu(person: PersonResponse, onName: () -> Unit, onMerge: () -> Unit, onHide: () -> Unit) {
    val c = BentoTheme.colors
    var open by remember { mutableStateOf(false) }
    Box {
        BentoIconButton(
            BentoIcons.EllipsisVertical,
            stringResource(StringsR.string.people_more),
            { open = true },
            modifier = Modifier.testTag(PeopleTestTags.Menu)
        )
        DropdownMenu(expanded = open, onDismissRequest = {
            open = false
        }, shape = BentoShapes.lg, containerColor = c.raised) {
            @Composable
            fun item(icon: ImageVector, label: String, onClick: () -> Unit) = DropdownMenuItem(
                text = { Text(label, color = c.ink, style = BentoTheme.typography.body) },
                leadingIcon = { BentoIcon(icon, null, tint = c.ink) },
                onClick = {
                    open = false
                    onClick()
                },
                modifier = Modifier.heightIn(min = 48.dp)
            )
            item(
                BentoIcons.PencilLine,
                stringResource(if (person.named) StringsR.string.people_rename else StringsR.string.people_add_name),
                onName
            )
            item(BentoIcons.Combine, stringResource(StringsR.string.people_merge), onMerge)
            item(
                if (person.hidden) BentoIcons.Eye else BentoIcons.EyeOff,
                stringResource(if (person.hidden) StringsR.string.people_show else StringsR.string.people_hide),
                onHide
            )
        }
    }
}

// --- Sheets, confirmations and messages -------------------------------------------------------------------------

/** The name sheet, the merge picker and its confirmation, and the snackbar (with undo) of [model]. */
@Composable
fun PersonActionsHost(model: PersonActionsModel, snackbar: BentoSnackbarHostState) {
    val dialog by model.dialog.collectAsStateWithLifecycle()
    val busy by model.busy.collectAsStateWithLifecycle()
    val notice by model.notice.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val undoLabel = stringResource(StringsR.string.common_action_undo)
    val text = notice?.text?.resolve()
    LaunchedEffect(notice) {
        val shown = notice ?: return@LaunchedEffect
        model.noticeShown()
        val undo = shown.undo
        if (undo == null) {
            snackbar.show(text.orEmpty())
        } else if (snackbar.showUndo(text.orEmpty(), undoLabel)) {
            scope.launch { runCatching { undo() } }
        }
    }
    when (val current = dialog) {
        is PersonDialog.Name -> BentoSheet(
            onDismissRequest = model::dismiss,
            title = stringResource(
                if (current.person.named) StringsR.string.people_rename else StringsR.string.people_add_name
            )
        ) {
            PersonNameBody(current.person.name.orEmpty(), busy) { model.rename(current.person, it) }
        }

        is PersonDialog.Merge -> BentoSheet(
            onDismissRequest = model::dismiss,
            title = stringResource(StringsR.string.people_merge_title)
        ) {
            MergeBody(current.others) { model.pickMergeTarget(current.person, it) }
        }

        is PersonDialog.ConfirmMerge -> BentoDialog(
            title = stringResource(
                StringsR.string.people_merge_confirm_title,
                current.person.name ?: stringResource(StringsR.string.people_unnamed),
                current.target.name ?: stringResource(StringsR.string.people_unnamed)
            ),
            consequence = stringResource(StringsR.string.people_merge_confirm_body),
            confirmLabel = stringResource(StringsR.string.people_merge_action),
            onConfirm = model::confirmMerge,
            onDismissRequest = model::dismiss,
            icon = BentoIcons.Combine,
            confirmEnabled = !busy
        )

        null -> Unit
    }
}

@Composable
internal fun PersonNameBody(current: String, busy: Boolean, onSave: (String) -> Unit) {
    val name = rememberTextFieldState(current)
    var error by remember { mutableStateOf<String?>(null) }
    val missing = stringResource(StringsR.string.people_name_required)
    BentoTextField(
        state = name,
        label = stringResource(StringsR.string.people_name),
        error = error,
        modifier = Modifier.fillMaxWidth()
    )
    BentoButton(
        stringResource(StringsR.string.common_action_save),
        {
            val value = name.text.toString().trim()
            if (value.isEmpty()) error = missing else onSave(value)
        },
        variant = BentoButtonVariant.Primary,
        loading = busy,
        modifier = Modifier.fillMaxWidth().padding(top = 12.dp)
    )
}

@Composable
private fun MergeBody(others: List<PersonResponse>?, onPick: (PersonResponse) -> Unit) {
    when {
        others == null -> LoadingState(Modifier.fillMaxWidth().heightIn(min = 120.dp))

        others.isEmpty() -> Text(
            stringResource(StringsR.string.people_merge_none),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body,
            modifier = Modifier.padding(vertical = 16.dp)
        )

        else -> LazyColumn(Modifier.fillMaxWidth().heightIn(max = 420.dp)) {
            items(others, key = { it.id }) { other ->
                val count = pluralCountResource(StringsR.plurals.people_photos, other.photoCount.toInt())
                ListRow(
                    headline = other.name ?: stringResource(StringsR.string.people_unnamed),
                    supporting = count,
                    leading = { FaceAvatar(other.cover, 40.dp) },
                    onClick = { onPick(other) }
                )
            }
        }
    }
}
