package dev.bento.feature.photos

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.FloatingAction
import dev.bento.designsystem.component.LocalSharedSpace
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceSlots
import dev.bento.designsystem.component.SpaceTransferAction
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

private fun customAction(label: String) = SemanticsMatcher("has custom action $label") { node ->
    node.config.getOrNull(SemanticsActions.CustomActions).orEmpty().any { it.label == label }
}

private fun androidx.compose.ui.test.SemanticsNodeInteraction.runCustomAction(label: String) {
    val action = fetchSemanticsNode().config[SemanticsActions.CustomActions].first { it.label == label }
    action.action()
}

/** [cells] reported with placeholders after them: a paged grid that has not loaded everything. */
class PartialMediaCells(private val inner: ListMediaCells) : MediaCells by inner {
    override fun positions(): PositionMap = PositionMap(0, inner.loaded(), 460)
}

/** Waits for [condition] while driving the Compose clock and the Robolectric main looper (coroutines on Main). */
fun androidx.compose.ui.test.junit4.ComposeContentTestRule.awaitCondition(
    timeoutMs: Long = 3_000,
    condition: () -> Boolean
) {
    var waited = 0L
    while (!condition()) {
        check(waited < timeoutMs) { "condition not met in $timeoutMs ms" }
        mainClock.advanceTimeBy(50)
        org.robolectric.shadows.ShadowLooper.idleMainLooper()
        waited += 50
    }
}

private fun descriptionContains(text: String) = SemanticsMatcher("description contains $text") { node ->
    node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().any { it.contains(text) }
}

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w411dp-h891dp-xxhdpi")
class MediaGridUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val cells = ListMediaCells(cellsOf(MediaSamples.library))
    private val monthCells = ListMediaCells(cellsOf(MediaSamples.library, dayHeaders = false))
    private val opened = mutableListOf<Pair<String, Int>>()

    private fun grid(selection: SelectionState = SelectionState(), state: MediaGridState = MediaGridState()) {
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                MediaGrid(
                    cellsFor = { if (it.dayHeaders) cells else monthCells },
                    state = state,
                    selection = selection,
                    layout = MediaSamples.layout,
                    callbacks = MediaGridCallbacks(onOpen = { cell, position -> opened += cell.asset.id to position })
                )
            }
        }
    }

    @Test
    fun `copying to a space stays offered with a partly loaded month and takes its server selection`() {
        val asked = mutableListOf<SpaceTransferSelection>()
        var cleared = 0
        val copy = SpaceTransferAction("Copiar a Familia", BentoIcons.Users) { selection, onStarted ->
            asked += selection
            onStarted()
        }
        val photo = MediaSamples.library.first()
        val month = SelectionRange(DateSpan.month("2024-02"), "sel_1", 40)
        var overflow = emptyList<FloatingAction>()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                CompositionLocalProvider(LocalSpaceSlots provides SpaceSlots(transferActions = listOf(copy))) {
                    val handlers = SelectionHandlers({}, {}, {}, {}, {}, {}, {}, clear = { cleared++ })
                    overflow = selectionActions(SelectionSnapshot(listOf(photo), listOf(month)), handlers).second
                }
            }
        }
        compose.runOnIdle { overflow.single { it.label == "Copiar a Familia" }.onClick() }
        val expected = SpaceTransferSelection(listOf(photo.id), selectionIds = listOf("sel_1"), count = 41)
        assertEquals(listOf(expected), asked)
        assertEquals(1, cleared)
    }

    @Test
    fun `tap opens the viewer with the photo position`() {
        grid()
        compose.onNodeWithTag(MediaTestTags.tile("p4")).performClick()
        assertEquals(listOf("p4" to 3), opened)
    }

    @Test
    fun `long-press and drag range-selects across rows without opening anything`() {
        val selection = SelectionState()
        grid(selection)
        val start = compose.onNodeWithTag(MediaTestTags.tile("p1")).fetchSemanticsNode().boundsInRoot.center
        val end = compose.onNodeWithTag(MediaTestTags.tile("p6")).fetchSemanticsNode().boundsInRoot.center
        compose.onNodeWithTag(MediaTestTags.Grid).performTouchInput {
            down(start)
            advanceEventTime(viewConfiguration.longPressTimeoutMillis + 100)
            moveTo(end)
            moveTo(end)
            up()
        }
        compose.waitForIdle()
        assertEquals((1..6).map { "p$it" }.toSet(), selection.selected.keys)
        assertTrue("the long press never opens the viewer", opened.isEmpty())
        compose.onNodeWithTag(
            MediaTestTags.tile("p3")
        ).assert(SemanticsMatcher.expectValue(SemanticsProperties.Selected, true))
    }

    @Test
    fun `TalkBack custom actions select without gestures, then taps toggle`() {
        val selection = SelectionState()
        grid(selection)
        val tile = compose.onNodeWithTag(MediaTestTags.tile("p2"))
        tile.assert(customAction("Abrir")).assert(customAction("Seleccionar"))
        compose.runOnIdle { tile.runCustomAction("Seleccionar") }
        compose.waitForIdle()
        assertEquals(setOf("p2"), selection.selected.keys)
        compose.onNodeWithTag(MediaTestTags.tile("p7")).performClick()
        assertEquals(setOf("p2", "p7"), selection.selected.keys)
        assertTrue(opened.isEmpty())
        compose.onNodeWithTag(MediaTestTags.tile("p2")).assert(customAction("Quitar selección"))
    }

    @Test
    fun `tiles read type, date, favorite and upload state`() {
        grid()
        compose.onNodeWithTag(
            MediaTestTags.tile("p2")
        ).assert(descriptionContains("Video, 0:42")).assert(descriptionContains("14 de marzo de 2024"))
        compose.onNodeWithTag(MediaTestTags.tile("p3")).assert(descriptionContains("pendiente de respaldo"))
        compose.onNodeWithTag(MediaTestTags.tile("p5")).assert(descriptionContains("no se pudo respaldar"))
        compose.onNodeWithTag(
            MediaTestTags.tile("p6")
        ).assert(descriptionContains("Foto")).assert(descriptionContains("en favoritos"))
    }

    @Test
    fun `the month header sticks once its own header scrolls away`() {
        grid()
        compose.onNodeWithTag(MediaTestTags.StickyHeader).assertDoesNotExistCompat()
        val februaryPhoto =
            cellsOf(MediaSamples.library).indexOfFirst { it is GridCell.Media && it.month == "2024-02" } + 3
        compose.onNodeWithTag(MediaTestTags.Grid).performScrollToIndex(februaryPhoto)
        compose.waitForIdle()
        compose.onNodeWithTag(MediaTestTags.StickyHeader).assertIsDisplayed()
        compose.onNodeWithText("Febrero de 2024", useUnmergedTree = true).assertIsDisplayed()
    }

    @Test
    fun `density changes through accessibility actions (no pinch needed)`() {
        val state = MediaGridState()
        grid(state = state)
        val grid = compose.onNode(customAction("Ver más fotos por fila"))
        compose.runOnIdle { grid.runCustomAction("Ver más fotos por fila") }
        compose.waitForIdle()
        assertEquals(GridDensity.Dense, state.density)
        compose.runOnIdle { grid.runCustomAction("Ver fotos más grandes") }
        compose.runOnIdle { grid.runCustomAction("Ver fotos más grandes") }
        compose.waitForIdle()
        assertEquals(GridDensity.Large, state.density)
    }

    @Test
    fun `in selection mode the month header selects the whole month`() {
        val selection = SelectionState()
        grid(selection)
        compose.runOnIdle { selection.toggle(MediaSamples.library.first()) }
        compose.onNodeWithContentDescription("Seleccionar las fotos de Marzo de 2024").performClick()
        compose.waitForIdle()
        val march = MediaSamples.library.filter { MediaFormat.dayOf(it).startsWith("2024-03") }
        assertEquals(march.map { it.id }.toSet(), selection.selected.keys)
        compose.onNodeWithContentDescription("Quitar la selección de Marzo de 2024").performClick()
        compose.waitForIdle()
        assertTrue(selection.selected.isEmpty())
    }

    @Test
    fun `the year view shows year headers with 12 micro tiles per row`() {
        val state = MediaGridState(GridDensity.Year)
        val years = ListMediaCells(cellsOf(MediaSamples.library, level = HeaderLevel.Year))
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                MediaGrid(
                    cellsFor = { if (it.headers == HeaderLevel.Year) years else cells },
                    state = state,
                    selection = SelectionState(),
                    layout = MediaSamples.layout,
                    callbacks = MediaGridCallbacks(onOpen = { cell, position -> opened += cell.asset.id to position })
                )
            }
        }
        compose.onNodeWithTag(MediaTestTags.header("year:2024")).assert(descriptionContains("Año 2024, 40 fotos"))
        compose.onAllNodesWithText("Marzo de 2024").assertCountEquals(0)
        val first = compose.onNodeWithTag(MediaTestTags.tile("p1")).fetchSemanticsNode().boundsInRoot
        val twelfth = compose.onNodeWithTag(MediaTestTags.tile("p12")).fetchSemanticsNode().boundsInRoot
        val thirteenth = compose.onNodeWithTag(MediaTestTags.tile("p13")).fetchSemanticsNode().boundsInRoot
        assertEquals("12 tiles share the first row", first.top, twelfth.top)
        assertTrue(thirteenth.top > first.top)
    }

    @Test
    fun `an estimated date is read after the date`() {
        val assets = listOf(MediaSamples.asset("e1", "2024-03-14", dateEstimated = true))
        val estimated = ListMediaCells(cellsOf(assets))
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                MediaGrid(
                    cellsFor = { estimated },
                    state = MediaGridState(),
                    selection = SelectionState(),
                    callbacks = MediaGridCallbacks(onOpen = { _, _ -> })
                )
            }
        }
        compose.onNodeWithTag(
            MediaTestTags.tile("e1")
        ).assert(descriptionContains("14 de marzo de 2024, fecha estimada"))
    }

    @Test
    fun `a rotated photo keeps its square tile, overlays and check`() {
        val assets = listOf(MediaSamples.asset("r1", "2024-03-14", rotation = 90, favorite = true))
        val rotated = ListMediaCells(cellsOf(assets))
        val selection = SelectionState().apply { toggle(assets.single()) }
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                MediaGrid(
                    cellsFor = { rotated },
                    state = MediaGridState(),
                    selection = selection,
                    callbacks = MediaGridCallbacks(onOpen = { _, _ -> })
                )
            }
        }
        val bounds = compose.onNodeWithTag(MediaTestTags.tile("r1")).fetchSemanticsNode().boundsInRoot
        assertEquals(bounds.width, bounds.height, 1f)
        compose.onNodeWithTag(
            MediaTestTags.tile("r1")
        ).assert(SemanticsMatcher.expectValue(SemanticsProperties.Selected, true))
    }

    private fun androidx.compose.ui.test.SemanticsNodeInteraction.assertDoesNotExistCompat() = assertDoesNotExist()
}

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w411dp-h891dp-xxhdpi")
class PhotosContentTest {
    @get:Rule
    val compose = createComposeRule()

    private val navigation = PhotosNavigation({ _, _ -> }, {}, {}, {}, {}, {})

    @Composable
    private fun Screen(
        harness: MediaTestHarness,
        load: PhotosLoad = PhotosLoad.Live,
        card: PhotosCard? = null,
        selection: SelectionState
    ) {
        val cells = remember { ListMediaCells(cellsOf(MediaSamples.library)) }
        CompositionLocalProvider(LocalBentoImageLoader provides fakeImageLoader(LocalContext.current)) {
            PhotosContent(
                load = load,
                cellsFor = { cells },
                layout = MediaSamples.layout,
                gridState = remember { MediaGridState() },
                card = card,
                account = AccountSummary("Ana", AvatarStatus.Idle),
                actions = harness.actions,
                snackbar = remember { BentoSnackbarHostState() },
                busy = false,
                navigation = navigation,
                onJump = {},
                onRetry = {},
                onUpload = {},
                onDismissBackupCard = {},
                selection = selection
            )
        }
    }

    private fun harness() = MediaTestHarness(
        ApplicationProvider.getApplicationContext(),
        CoroutineScope(SupervisorJob() + Dispatchers.Main)
    )

    @Test
    fun `delete offers Deshacer for 6 s and undo restores from the trash`() {
        val harness = harness()
        compose.setContent {
            BentoTheme(reducedMotion = true) { Screen(harness, selection = remember { SelectionState() }) }
        }
        val tile = compose.onNodeWithTag(MediaTestTags.tile("p4"))
        compose.runOnIdle { tile.runCustomAction("Eliminar") }
        compose.awaitCondition {
            harness.transport.calls.any {
                it.path == "/api/photos/bulk" &&
                    it.body.orEmpty().let { b -> "\"trash\"" in b && "p4" in b }
            }
        }
        compose.awaitCondition {
            compose.onAllNodesWithText("Se movió a la papelera").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Deshacer").performClick()
        compose.awaitCondition { harness.transport.count("POST /api/trash/restore") == 1 }
        assertTrue(harness.transport.calls.last { it.path == "/api/trash/restore" }.body!!.contains("p4"))
    }

    @Test
    fun `selection swaps the top bar and shows the floating action bar`() {
        val selection = SelectionState()
        compose.setContent { BentoTheme(reducedMotion = true) { Screen(harness(), selection = selection) } }
        compose.runOnIdle { selection.set(MediaSamples.library.take(3), true) }
        compose.onNodeWithTag(MediaTestTags.SelectionBar).assertIsDisplayed()
        compose.onNodeWithText("3 seleccionados", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag(dev.bento.designsystem.component.BentoTestTags.FloatingActionBar).assertIsDisplayed()
        compose.onNodeWithContentDescription("Seleccionar todo").assertIsDisplayed()
    }

    @Test
    fun `the Recuerdos card is one compact row that opens the day and can be hidden`() {
        val opened = mutableListOf<String>()
        var dismissed = 0
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                val cells = remember { ListMediaCells(cellsOf(MediaSamples.library)) }
                CompositionLocalProvider(LocalBentoImageLoader provides fakeImageLoader(LocalContext.current)) {
                    PhotosContent(
                        load = PhotosLoad.Live,
                        cellsFor = { cells },
                        layout = MediaSamples.layout,
                        gridState = remember { MediaGridState() },
                        card = null,
                        account = AccountSummary("Ana", AvatarStatus.Idle),
                        actions = null,
                        snackbar = remember { BentoSnackbarHostState() },
                        busy = false,
                        navigation = navigation,
                        onJump = {},
                        onRetry = {},
                        onUpload = {},
                        onDismissBackupCard = {},
                        memory = MediaSamples.memory,
                        onOpenMemory = { opened += it.day },
                        onDismissMemory = { dismissed++ }
                    )
                }
            }
        }
        compose.onNodeWithTag(MemoryTestTags.Card).assertIsDisplayed()
        compose.onNodeWithText("Hace 2 años · 9 fotos", useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithContentDescription("Hace 2 años · 9 fotos").performClick()
        assertEquals(listOf("2024-03-14"), opened)
        compose.onNodeWithContentDescription("Ocultar este recuerdo").performClick()
        assertEquals(1, dismissed)
    }

    @Test
    fun `select all over unloaded photos uses a server token and the bulk endpoint`() {
        val harness = harness()
        val selection = SelectionState()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                val cells = remember { ListMediaCells(cellsOf(MediaSamples.library)) }
                val partial = remember { PartialMediaCells(cells) }
                CompositionLocalProvider(LocalBentoImageLoader provides fakeImageLoader(LocalContext.current)) {
                    PhotosContent(
                        load = PhotosLoad.Live,
                        cellsFor = { partial },
                        layout = MediaSamples.layout,
                        gridState = remember { MediaGridState() },
                        card = null,
                        account = AccountSummary("Ana", AvatarStatus.Idle),
                        actions = harness.actions,
                        snackbar = remember { BentoSnackbarHostState() },
                        busy = false,
                        navigation = navigation,
                        onJump = {},
                        onRetry = {},
                        onUpload = {},
                        onDismissBackupCard = {},
                        selection = selection,
                        resolver = SelectionResolver { span ->
                            harness.timeline.select(dev.bento.data.TimelineFilter.All, span.fromLocal, span.toLocal)
                        }
                    )
                }
            }
        }
        compose.runOnIdle { selection.toggle(MediaSamples.library.first()) }
        compose.onNodeWithContentDescription("Seleccionar todo").performClick()
        compose.awaitCondition { harness.transport.count("POST /api/photos/selection") == 1 && selection.hasUnloaded }
        compose.onNodeWithText("500 seleccionados", useUnmergedTree = true).assertExists()
        compose.onNodeWithContentDescription("Eliminar").performClick()
        compose.awaitCondition { harness.transport.count("POST /api/photos/bulk") == 1 }
        val body = harness.transport.calls.last { it.path == "/api/photos/bulk" }.body!!
        assertTrue(body.contains("\"selection_id\":\"sel-1\"") && body.contains("\"trash\""))
    }

    @Test
    fun `the bulk date sheet shifts by hours`() {
        val results = mutableListOf<dev.bento.feature.photos.date.EditDateResult>()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                dev.bento.feature.photos.date.EditDateSheet(
                    mode = dev.bento.feature.photos.date.EditDateMode.Bulk(12),
                    onConfirm = { results += it },
                    onDismiss = {}
                )
            }
        }
        compose.onNodeWithText("Elige cuánto mover las fotos").assertExists()
        repeat(3) { compose.onNodeWithContentDescription("Una hora antes").performClick() }
        compose.onNodeWithText("Mover 12 fotos 3 h antes").assertExists()
        compose.onNodeWithTag(dev.bento.feature.photos.date.EditDateTestTags.Confirm).performClick()
        assertEquals(listOf(dev.bento.feature.photos.date.EditDateResult.Shift(-180)), results)
    }

    @Test
    fun `the top card and the empty state`() {
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                Screen(
                    harness(),
                    load = PhotosLoad.Empty,
                    card = PhotosCard.BackupOff,
                    selection = remember {
                        SelectionState()
                    }
                )
            }
        }
        compose.onNodeWithText("Respalda las fotos de este teléfono").assertIsDisplayed()
        compose.onNodeWithText("Tus fotos aparecerán aquí").assertIsDisplayed()
        compose.onNodeWithText("Subir fotos").assertIsDisplayed()
    }

    @Test
    fun `an empty shared space says who will see what is added`() {
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                CompositionLocalProvider(LocalSharedSpace provides SpaceLabel("space_family", "Familia", "green")) {
                    Screen(harness(), load = PhotosLoad.Empty, selection = remember { SelectionState() })
                }
            }
        }
        compose.onNodeWithText("Todavía no hay fotos en Familia").assertIsDisplayed()
        compose.onNodeWithText("Lo que añadas aquí lo verán todas las personas de Familia.").assertIsDisplayed()
        compose.onNodeWithText("Subir fotos").assertIsDisplayed()
        compose.onNodeWithText("Respaldar fotos del teléfono").assertDoesNotExist()
    }
}
