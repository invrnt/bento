package dev.bento.feature.collections

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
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
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.paging.LoadState
import androidx.paging.compose.collectAsLazyPagingItems
import dev.bento.api.ApiException
import dev.bento.api.BentoImage
import dev.bento.api.generated.FaceBoxResponse
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleStatusResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.data.isPet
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
import dev.bento.designsystem.component.SegmentOption
import dev.bento.designsystem.component.SegmentedButtons
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.LocalBentoImageLoader
import dev.bento.feature.photos.PagingMediaCells
import dev.bento.feature.photos.UiText
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.launch

object PeopleTestTags {
    const val Grid = "people:grid"
    const val Menu = "people:menu"
    const val Filter = "people:filter"
    const val Question = "people:question"
    fun person(id: String) = "people:person:$id"
}

// --- Face crops -------------------------------------------------------------------------------------------------

/** How much of the photo around the face the crop shows (1 = the face box only); same as the web's FaceCrop. */
private const val FACE_MARGIN = 1.6f

/** A pet's box is the whole animal, so it needs little around it. */
private const val PET_MARGIN = 1.08f

/** The room around the box of a person's face or of a whole pet. */
fun cropMargin(pet: Boolean): Float = if (pet) PET_MARGIN else FACE_MARGIN

/**
 * The square of the photo ([width] × [height] pixels) around face [box] (`[x, y, w, h]`, fractions of the photo),
 * with a [margin], kept inside the photo.
 */
fun faceCropRect(box: List<Double>, width: Float, height: Float, margin: Float = FACE_MARGIN): Rect {
    if (width <= 0f || height <= 0f) return Rect(0f, 0f, width, height)
    val x = box.getOrElse(0) { 0.0 }.toFloat()
    val y = box.getOrElse(1) { 0.0 }.toFloat()
    val w = box.getOrElse(2) { 1.0 }.toFloat()
    val h = box.getOrElse(3) { 1.0 }.toFloat()
    val side =
        minOf(maxOf(w * width, h * height) * margin, width, height).takeIf { it > 0f } ?: minOf(width, height)
    val centerX = (x + w / 2f) * width
    val centerY = (y + h / 2f) * height
    val left = (centerX - side / 2f).coerceIn(0f, width - side)
    val top = (centerY - side / 2f).coerceIn(0f, height - side)
    return Rect(left, top, left + side, top + side)
}

/** The thumbnail size that still gives the face about [pixels] pixels. */
fun faceSourceSize(box: List<Double>, pixels: Int, margin: Float = FACE_MARGIN): Int {
    val faceSide = maxOf(box.getOrElse(2) { 1.0 }, 0.01) * margin
    val needed = pixels / faceSide
    return when {
        needed <= 256 -> 256
        needed <= 512 -> 512
        else -> 1024
    }
}

/** Draws the face square of [inner] (a whole photo) to fill its bounds. */
private class FaceCropPainter(
    private val inner: Painter,
    private val box: List<Double>,
    private val margin: Float
) : Painter() {
    override val intrinsicSize: Size = Size.Unspecified

    override fun DrawScope.onDraw() {
        val source = inner.intrinsicSize
        if (source == Size.Unspecified || source.width <= 0f || source.height <= 0f) return
        val crop = faceCropRect(box, source.width, source.height, margin)
        val scale = size.width / crop.width
        clipRect {
            translate(-crop.left * scale, -crop.top * scale) {
                with(inner) { draw(Size(source.width * scale, source.height * scale)) }
            }
        }
    }
}

/**
 * A crop from the photo's thumbnail: a round face, or a [pet] as a rounded square with the whole animal, so they are
 * told apart at a glance. Decorative (the name is always next to it).
 */
@Composable
fun FaceAvatar(cover: FaceBoxResponse?, size: Dp, modifier: Modifier = Modifier, pet: Boolean = false) {
    val c = BentoTheme.colors
    val loader = LocalBentoImageLoader.current
    val shape = when {
        !pet -> CircleShape
        size < LARGE_AVATAR -> BentoShapes.md
        else -> BentoShapes.xl
    }
    Box(
        modifier.size(size).clip(shape).background(c.subtle),
        contentAlignment = Alignment.Center
    ) {
        val painter = if (cover != null && loader != null) rememberFacePainter(cover, size, cropMargin(pet)) else null
        if (painter != null) {
            androidx.compose.foundation.Image(painter, contentDescription = null, modifier = Modifier.fillMaxSize())
        } else {
            BentoIcon(if (pet) BentoIcons.PawPrint else BentoIcons.User, null, tint = c.inkSubtle, size = size / 2)
        }
    }
}

/** From this size a pet's square has the large corner radius. */
private val LARGE_AVATAR = 64.dp

@Composable
private fun rememberFacePainter(cover: FaceBoxResponse, size: Dp, margin: Float): Painter? {
    val loader = LocalBentoImageLoader.current ?: return null
    val context = LocalContext.current
    val pixels = with(androidx.compose.ui.platform.LocalDensity.current) { size.roundToPx() }
    val source = faceSourceSize(cover.box, pixels, margin)
    val request = remember(cover.assetId, source) {
        coil3.request.ImageRequest.Builder(context).data(BentoImage.thumbnail(cover.assetId)).size(source).build()
    }
    val painter = coil3.compose.rememberAsyncImagePainter(request, loader)
    val state by painter.state.collectAsStateWithLifecycle()
    val loaded = state as? coil3.compose.AsyncImagePainter.State.Success ?: return null
    return remember(loaded, cover.box, margin) { FaceCropPainter(loaded.painter, cover.box, margin) }
}

// --- Personas y mascotas ----------------------------------------------------------------------------------------

@Composable
fun PeopleRoute(navigation: CollectionsNavigation) {
    val vm: PeopleViewModel = hiltViewModel()
    val state by vm.state.collectAsStateWithLifecycle()
    val showHidden by vm.showHidden.collectAsStateWithLifecycle()
    val filter by vm.filter.collectAsStateWithLifecycle()
    val question by vm.questions.question.collectAsStateWithLifecycle()
    val answers = remember(vm) { PeopleQuestionActions(vm.questions::answer, vm.questions::later) }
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
            snackbar = snackbar,
            filter = filter,
            onFilter = vm::setFilter,
            question = question,
            answers = answers
        )
        PersonActionsHost(vm.manage, snackbar)
    }
}

/**
 * Personas y mascotas (docs/design/pets.md "Experience"): the question of the moment, then named people, pets and the
 * people to name, with name and photo count. Tapping one opens their photos; without a name it shows "Añadir nombre"
 * or "¿Cómo se llama?", which opens the name sheet.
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
    snackbar: BentoSnackbarHostState = remember { BentoSnackbarHostState() },
    filter: PeopleFilter = PeopleFilter.All,
    onFilter: (PeopleFilter) -> Unit = {},
    question: PeopleQuestion? = null,
    answers: PeopleQuestionActions = PeopleQuestionActions()
) {
    val c = BentoTheme.colors
    Box(modifier.fillMaxSize().background(c.surface)) {
        Column(Modifier.fillMaxSize()) {
            CollectionTopBar(stringResource(StringsR.string.people_title), onBack, titleMaxLines = 2)
            when (state) {
                Loadable.Loading -> LoadingState(Modifier.fillMaxSize())

                Loadable.Failed -> ErrorState(
                    stringResource(StringsR.string.people_error),
                    Modifier.fillMaxSize().padding(24.dp),
                    onRetry = onRetry
                )

                is Loadable.Ready -> {
                    val both = hasPeopleAndPets(state.value.items)
                    val shown = if (both) filter else PeopleFilter.All
                    PeopleGrid(
                        list = state.value,
                        filter = shown,
                        onFilter = onFilter.takeIf { both },
                        question = question?.takeIf { shown.shows(it.suggestion.isPet) },
                        answers = answers,
                        showHidden = showHidden,
                        onShowHidden = onShowHidden,
                        onOpen = onOpen,
                        onName = onName
                    )
                }
            }
        }
        BentoSnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).fillMaxWidth())
    }
}

/** The sections; without [onFilter] there is nothing to choose between. */
@Suppress("LongParameterList")
@Composable
private fun PeopleGrid(
    list: PeopleListResponse,
    filter: PeopleFilter,
    onFilter: ((PeopleFilter) -> Unit)?,
    question: PeopleQuestion?,
    answers: PeopleQuestionActions,
    showHidden: Boolean,
    onShowHidden: (Boolean) -> Unit,
    onOpen: (String) -> Unit,
    onName: (PersonResponse) -> Unit
) {
    val status = list.status
    val sections = remember(list.items, filter) { peopleSections(list.items, filter) }
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minSize = 104.dp),
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, bottom = 96.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.fillMaxSize().testTag(PeopleTestTags.Grid)
    ) {
        analysisLine(status)
        if (onFilter != null) line("filter") { PeopleFilterBar(filter, onFilter) }
        if (question != null) line("question") { PeopleQuestionCard(question, answers) }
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
        sections.forEach { section ->
            line("section:${section.kind}") {
                Text(
                    stringResource(section.kind.title),
                    color = BentoTheme.colors.ink,
                    style = BentoTheme.typography.sectionTitle,
                    modifier = Modifier.padding(start = 4.dp, top = 8.dp).semantics { heading() }
                )
            }
            val asksNames = section.items.any { !it.named }
            items(section.items, key = { it.id }) { person ->
                PersonCard(person, asksNames, onOpen = { onOpen(person.id) }, onName = { onName(person) })
            }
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

@Composable
private fun PeopleFilterBar(filter: PeopleFilter, onFilter: (PeopleFilter) -> Unit) {
    // The box lets the bar be narrower than the full line of the grid on wide screens.
    Box(Modifier.padding(top = 4.dp)) {
        SegmentedButtons(
            options = PeopleFilter.entries.map { SegmentOption(it, stringResource(it.label)) },
            selected = filter,
            onSelect = onFilter,
            modifier = Modifier.widthIn(max = 420.dp).fillMaxWidth().testTag(PeopleTestTags.Filter)
        )
    }
}

/**
 * "Revisando tus fotos · 120 de 2.400" while desktop still has photos to go through: faces first, then pets. A desktop
 * that does not look for pets yet has analyzed none, which is not progress.
 */
private fun LazyGridScope.analysisLine(status: PeopleStatusResponse) {
    if (!status.enabled || status.photos <= 0) return
    val (text, analyzed) = when {
        status.analyzed < status.photos -> StringsR.string.people_analyzing to status.analyzed
        status.petsAnalyzed in 1 until status.photos -> StringsR.string.people_analyzing_pets to status.petsAnalyzed
        else -> return
    }
    line("progress") {
        Text(
            stringResource(text, formatCount(analyzed), formatCount(status.photos)),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.metadata,
            modifier = Modifier.padding(start = 4.dp, top = 4.dp, bottom = 4.dp)
        )
    }
}

/** [asksNames]: someone in the section has no name, so every name takes the height of that button. */
@Composable
private fun PersonCard(person: PersonResponse, asksNames: Boolean, onOpen: () -> Unit, onName: () -> Unit) {
    val c = BentoTheme.colors
    val count = pluralCountResource(StringsR.plurals.people_photos, person.photoCount.toInt())
    val name = person.name
    val label = if (name != null) {
        stringResource(StringsR.string.people_open_named, name)
    } else {
        stringResource(
            if (person.isPet) StringsR.string.people_pet_open_unnamed else StringsR.string.people_open_unnamed,
            count
        )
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
        FaceAvatar(
            person.cover,
            96.dp,
            Modifier.padding(top = 4.dp).alpha(if (person.hidden) HIDDEN_ALPHA else 1f),
            pet = person.isPet
        )
        Box(
            Modifier.padding(top = 4.dp).heightIn(min = if (asksNames) 48.dp else 36.dp),
            contentAlignment = Alignment.Center
        ) {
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
                    stringResource(
                        if (person.isPet) StringsR.string.people_pet_ask_name else StringsR.string.people_add_name
                    ),
                    color = c.accentInk,
                    style = BentoTheme.typography.labelStrong,
                    textAlign = TextAlign.Center,
                    maxLines = 2,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .clip(BentoShapes.sm)
                        .clickable(role = Role.Button, onClick = onName)
                        .padding(horizontal = 6.dp, vertical = 8.dp)
                )
            }
        }
        Text(count, color = c.inkMuted, style = BentoTheme.typography.metadata, maxLines = 1)
    }
}

/** Someone hidden (shown with "Mostrar personas y mascotas ocultas") is dimmed. */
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
    val pet = person?.isPet == true
    CompositionLocalProvider(LocalBentoImageLoader provides vm.imageLoader) {
        if (gone) {
            Column(Modifier.fillMaxSize().background(BentoTheme.colors.surface)) {
                CollectionTopBar(stringResource(StringsR.string.people_title), navigation.back, titleMaxLines = 2)
                PersonGone(pet)
            }
            return@CompositionLocalProvider
        }
        CollectionGridScreen(
            title = name ?: unnamedLabel(pet),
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
                    if (pet) BentoIcons.X else BentoIcons.UserX,
                    notThisLabel(it),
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
            empty = { PersonGone(pet) }
        )
        PersonActionsHost(vm.manage, snackbar)
    }
}

@Composable
private fun PersonGone(pet: Boolean) {
    EmptyState(
        title = stringResource(if (pet) StringsR.string.people_pet_gone_title else StringsR.string.people_gone_title),
        body = stringResource(StringsR.string.people_gone_body),
        icon = if (pet) BentoIcons.PawPrint else BentoIcons.ScanFace,
        modifier = Modifier.fillMaxSize().padding(24.dp)
    )
}

/** "No es Luna", "No es esta mascota" or "No es esta persona". */
@Composable
private fun notThisLabel(person: PersonResponse): String {
    val name = person.name
    return when {
        name != null -> stringResource(StringsR.string.people_not_this_person, name)
        person.isPet -> stringResource(StringsR.string.people_pet_not_this)
        else -> stringResource(StringsR.string.people_not_this_person_unnamed)
    }
}

/** "Mascota sin nombre" or "Persona sin nombre". */
@Composable
private fun unnamedLabel(pet: Boolean): String =
    stringResource(if (pet) StringsR.string.people_pet_unnamed else StringsR.string.people_unnamed)

/** A person's overflow: name or rename, merge, hide or show. Hiding an unnamed pet reads "No es una mascota". */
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
                stringResource(
                    when {
                        person.hidden -> StringsR.string.people_show
                        person.isPet && !person.named -> StringsR.string.people_pet_hide
                        else -> StringsR.string.people_hide
                    }
                ),
                onHide
            )
        }
    }
}

// --- Sheets, confirmations and messages -------------------------------------------------------------------------

/** The name sheet, the merge picker and its confirmations, and the snackbar (with undo) of [model]. */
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
        // Answers come one after the other: the last one is what can be undone now.
        snackbar.current?.dismiss()
        // Its own scope: `noticeShown` ends this effect, which must not take the message away.
        scope.launch {
            if (undo == null) {
                snackbar.show(text.orEmpty())
            } else if (snackbar.showUndo(text.orEmpty(), undoLabel)) {
                try {
                    undo()
                } catch (error: ApiException) {
                    model.show(PeopleNotice(UiText(StringsR.string.common_error_generic)))
                }
            }
        }
    }
    PersonDialogs(model, dialog, busy)
}

@Composable
private fun PersonDialogs(model: PersonActionsModel, dialog: PersonDialog?, busy: Boolean) {
    when (dialog) {
        is PersonDialog.Name -> NameSheet(model, dialog.person, busy)

        is PersonDialog.SameName -> BentoSheet(
            onDismissRequest = model::dismiss,
            title = stringResource(StringsR.string.people_same_title, dialog.other.name ?: dialog.name)
        ) {
            SameNameBody(dialog, busy, onMerge = model::mergeSameName, onKeep = model::keepSameName)
        }

        is PersonDialog.Merge -> {
            val pet = dialog.person.isPet
            BentoSheet(
                onDismissRequest = model::dismiss,
                title = stringResource(
                    if (pet) StringsR.string.people_pet_merge_title else StringsR.string.people_merge_title
                )
            ) {
                MergeBody(dialog.others, pet) { model.pickMergeTarget(dialog.person, it) }
            }
        }

        is PersonDialog.ConfirmMerge -> BentoDialog(
            title = stringResource(
                StringsR.string.people_merge_confirm_title,
                dialog.person.name ?: mergeLabel(dialog.person, StringsR.string.people_pet_this),
                dialog.target.name ?: mergeLabel(dialog.target, StringsR.string.people_pet_other)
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
private fun NameSheet(model: PersonActionsModel, person: PersonResponse, busy: Boolean) {
    val title = when {
        person.named -> StringsR.string.people_rename
        person.isPet -> StringsR.string.people_pet_name_title
        else -> StringsR.string.people_add_name
    }
    BentoSheet(onDismissRequest = model::dismiss, title = stringResource(title)) {
        PersonNameBody(
            person.name.orEmpty(),
            busy,
            onNotPet = if (person.isPet && !person.named) ({ model.setHidden(person, true) }) else null
        ) { model.rename(person, it) }
    }
}

/** How "¿Unir a … con …?" calls someone without a name. */
@Composable
private fun mergeLabel(person: PersonResponse, petLabel: Int): String =
    stringResource(if (person.isPet) petLabel else StringsR.string.people_unnamed)

/** The one being named next to the one that already has the name, and the two answers. */
@Composable
internal fun SameNameBody(
    dialog: PersonDialog.SameName,
    busy: Boolean,
    onMerge: () -> Unit,
    onKeep: () -> Unit
) {
    Row(
        Modifier.fillMaxWidth().padding(bottom = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterHorizontally)
    ) {
        listOf(dialog.person, dialog.other).forEach { FaceAvatar(it.cover, 96.dp, pet = it.isPet) }
    }
    BentoButton(
        stringResource(StringsR.string.people_same_yes),
        onMerge,
        variant = BentoButtonVariant.Primary,
        loading = busy,
        modifier = Modifier.fillMaxWidth()
    )
    BentoButton(
        stringResource(StringsR.string.people_same_no),
        onKeep,
        enabled = !busy,
        modifier = Modifier.fillMaxWidth().padding(top = 8.dp)
    )
}

/** The name field; [onNotPet] offers "No es una mascota" for an animal that is not one. */
@Composable
internal fun PersonNameBody(
    current: String,
    busy: Boolean,
    onNotPet: (() -> Unit)? = null,
    onSave: (String) -> Unit
) {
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
    if (onNotPet != null) {
        BentoButton(
            stringResource(StringsR.string.people_pet_hide),
            onNotPet,
            variant = BentoButtonVariant.Ghost,
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().padding(top = 4.dp)
        )
    }
}

@Composable
private fun MergeBody(others: List<PersonResponse>?, pet: Boolean, onPick: (PersonResponse) -> Unit) {
    when {
        others == null -> LoadingState(Modifier.fillMaxWidth().heightIn(min = 120.dp))

        others.isEmpty() -> Text(
            stringResource(if (pet) StringsR.string.people_pet_merge_none else StringsR.string.people_merge_none),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body,
            modifier = Modifier.padding(vertical = 16.dp)
        )

        else -> LazyColumn(Modifier.fillMaxWidth().heightIn(max = 420.dp)) {
            items(others, key = { it.id }) { other ->
                val count = pluralCountResource(StringsR.plurals.people_photos, other.photoCount.toInt())
                ListRow(
                    headline = other.name ?: unnamedLabel(pet),
                    supporting = count,
                    leading = { FaceAvatar(other.cover, 40.dp, pet = pet) },
                    onClick = { onPick(other) }
                )
            }
        }
    }
}
