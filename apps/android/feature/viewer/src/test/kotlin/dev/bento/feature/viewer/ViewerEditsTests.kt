package dev.bento.feature.viewer

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import dev.bento.api.AssetPaths
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.AssetSourceResponse
import dev.bento.api.generated.SpacePerson
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.SpaceSlots
import dev.bento.designsystem.theme.BentoMediaTheme
import dev.bento.feature.photos.LocalBentoImageLoader
import dev.bento.feature.photos.MediaSamples
import dev.bento.feature.photos.MediaTestHarness
import dev.bento.feature.photos.fakeImageLoader
import java.time.LocalDateTime
import java.util.Locale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper

class CaptureLineTest {
    @Test
    fun `zones read as GMT offsets, half hours included, unknown is null`() {
        assertEquals("GMT-5", CaptureLine.zone(-300))
        assertEquals("GMT+5:30", CaptureLine.zone(330))
        assertEquals("GMT-3:30", CaptureLine.zone(-210))
        assertEquals("GMT", CaptureLine.zone(0))
        assertNull(CaptureLine.zone(null))
    }

    @Test
    fun `the date line is the lived wall time plus its zone, never converted`() {
        val line = CaptureLine.format(
            "2024-03-12T21:30:00.000000",
            -300,
            "d MMM y, H:mm",
            Locale.forLanguageTag("es")
        )!!
        assertTrue(line, line.startsWith("12 mar"))
        assertTrue(line, line.endsWith("2024, 21:30 · GMT-5"))
        assertEquals(
            "12 Mar 2024, 21:30",
            CaptureLine.format("2024-03-12T21:30:00.000000", null, "d MMM y, H:mm", Locale.ENGLISH)
        )
        assertNull(CaptureLine.format("not a date", 0, "d MMM y", Locale.ENGLISH))
    }

    @Test
    fun `a shift moves the wall time and keeps the fixed-width wire form`() {
        assertEquals("2024-03-12T18:30:00.000000", CaptureLine.shift("2024-03-12T21:30:00.000000", -180))
        assertEquals("2024-03-13T00:15:00.000000", CaptureLine.shift("2024-03-12T23:45:00.000000", 30))
        assertEquals(26, CaptureLine.wire(LocalDateTime.of(2024, 1, 2, 3, 4, 5)).length)
    }

    @Test
    fun `estimated sources map to their reason`() {
        assertEquals(EstimatedSource.Filename, estimatedSource("filename"))
        assertEquals(EstimatedSource.FileMtime, estimatedSource("file_mtime"))
        assertEquals(EstimatedSource.Upload, estimatedSource("upload"))
        assertEquals(EstimatedSource.Unknown, estimatedSource(null))
    }

    @Test
    fun `rotation steps by 90 degrees, wraps, and swaps the displayed aspect on quarter turns`() {
        assertEquals(90, Rotation.next(0))
        assertEquals(0, Rotation.next(270))
        assertEquals(270, Rotation.normalize(-90))
        assertEquals(180, Rotation.normalize(540))
        val landscape = MediaSamples.asset("r1", "2024-03-12", width = 4000, height = 3000)
        assertEquals(4f / 3f, displayAspect(landscape, 0), 0.001f)
        assertEquals(3f / 4f, displayAspect(landscape, 90), 0.001f)
        assertEquals(4f / 3f, displayAspect(landscape, 180), 0.001f)
    }

    @Test
    fun `added-from lists device names, first adder first, once each`() {
        val sources = listOf(
            AssetSourceResponse(
                addedAt = "2024-03-13T00:00:00Z",
                deviceId = "d2",
                deviceName = "Portátil",
                kind = "upload"
            ),
            AssetSourceResponse(
                addedAt = "2024-03-12T00:00:00Z",
                deviceId = "d1",
                deviceName = "Pixel de Ana",
                kind = "backup"
            ),
            AssetSourceResponse(
                addedAt = "2024-03-14T00:00:00Z",
                deviceId = "d1",
                deviceName = "Pixel de Ana",
                kind = "share"
            ),
            AssetSourceResponse(addedAt = "2024-03-15T00:00:00Z", deviceId = "d3", deviceName = null, kind = "upload")
        )
        assertEquals("Pixel de Ana, Portátil", addedFrom(sources))
        assertNull(addedFrom(emptyList()))
        assertNull(addedFrom(null))
    }

    @Test
    fun `the motion clip has its own route`() {
        assertEquals("/api/assets/p1/motion", AssetPaths.motionUrl("p1"))
    }
}

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w411dp-h891dp-xxhdpi")
class ViewerEditsTest {
    @get:Rule
    val compose = createComposeRule()

    private val rotated = mutableListOf<String>()
    private var motionPlays = 0

    private val motionPhoto: AssetResponse = MediaSamples.asset("m1", "2024-03-12").copy(
        takenLocal = "2024-03-12T21:30:00.000000",
        takenOffsetMin = -300,
        dateEstimated = true,
        takenSource = "filename",
        motion = true,
        mediaSubtype = "motion_photo"
    )

    private val detail = motionPhoto.copy(
        sources = listOf(
            AssetSourceResponse(
                addedAt = "2024-03-12T21:31:00Z",
                deviceId = "d1",
                deviceName = "Pixel de Ana",
                kind = "backup"
            )
        ),
        previousVersionId = "m0"
    )

    private fun await(condition: () -> Boolean) {
        var waited = 0
        while (!condition()) {
            check(waited < 3_000) { "condition not met" }
            compose.mainClock.advanceTimeBy(50)
            ShadowLooper.idleMainLooper()
            waited += 50
        }
    }

    @Composable
    private fun Viewer(
        harness: MediaTestHarness,
        infoOpen: Boolean = false,
        photo: AssetResponse = motionPhoto,
        photoDetail: AssetResponse = detail
    ) {
        CompositionLocalProvider(
            LocalBentoImageLoader provides remember {
                fakeImageLoader(ApplicationProvider.getApplicationContext())
            }
        ) {
            BentoMediaTheme(reducedMotion = true) {
                ViewerContent(
                    items = ViewerItems.Fixed(listOf(photo)),
                    opening = photo,
                    initialPage = 0,
                    expectedCount = 1,
                    info = ViewerInfo(photo.id, loaded = true, detail = photoDetail),
                    actions = harness.actions,
                    busy = false,
                    snackbar = remember { BentoSnackbarHostState() },
                    navigation = ViewerNavigation(back = {}, openFolder = {}, openActivity = {}),
                    animatedScope = null,
                    player = { null },
                    video = VideoHooks({}, {}),
                    onCurrent = { _, _ -> },
                    onLoadInfo = {},
                    onOffline = { _, _ -> },
                    initialChrome = ViewerChrome(infoOpen = infoOpen),
                    edits = ViewerEdits(onRotate = { rotated += it.id }),
                    motion = MotionHooks(player = { null }, play = { motionPlays++ }, stop = {})
                )
            }
        }
    }

    private fun harness() = MediaTestHarness(
        ApplicationProvider.getApplicationContext(),
        CoroutineScope(SupervisorJob() + Dispatchers.Main)
    )

    @Test
    fun `the info shows the zoned date, the estimate with Editar, the adding device and the edited version`() {
        compose.setContent { Viewer(harness(), infoOpen = true) }
        await { compose.onAllNodes(hasText("GMT-5", substring = true)).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("21:30 · GMT-5", substring = true).assertExists()
        compose.onNodeWithText("Fecha estimada por el nombre del archivo · Editar").assertExists()
        compose.onNodeWithText("Añadido desde Pixel de Ana").assertExists()
        compose.onNodeWithText("Versión editada · la anterior está en la Papelera").assertExists()
    }

    @Test
    fun `in a shared space the person who added it takes the place of the device`() {
        val carlos = SpacePerson(name = "Carlos", userId = 9)
        val slots = SpaceSlots(addedBy = { Text("Añadido por ${it.name}") })
        compose.setContent {
            CompositionLocalProvider(LocalSpaceSlots provides slots) {
                Viewer(
                    harness(),
                    infoOpen = true,
                    photo = motionPhoto.copy(addedBy = carlos),
                    photoDetail = detail.copy(addedBy = carlos)
                )
            }
        }
        await { compose.onAllNodes(hasText("Añadido por Carlos")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Añadido desde", substring = true).assertDoesNotExist()
    }

    @Test
    fun `the overflow offers Editar fecha y hora and Girar, which rotates the current photo`() {
        compose.setContent { Viewer(harness()) }
        compose.onNodeWithContentDescription("Más opciones").performClick()
        compose.onNodeWithContentDescription("Editar fecha y hora").assertExists()
        compose.onNodeWithContentDescription("Girar").performClick()
        await { rotated.isNotEmpty() }
        assertEquals(listOf("m1"), rotated)
    }

    @Test
    fun `a Motion Photo shows the Movimiento toggle, which plays the clip`() {
        compose.setContent { Viewer(harness()) }
        compose.onNodeWithTag(ViewerTestTags.MotionToggle, useUnmergedTree = true).assertExists()
        val toggle = compose.onNodeWithText("Movimiento")
        toggle.assertIsDisplayed()
        toggle.assertIsOff()
        toggle.performClick()
        await { motionPlays > 0 }
        toggle.assertIsOn()
    }
}
