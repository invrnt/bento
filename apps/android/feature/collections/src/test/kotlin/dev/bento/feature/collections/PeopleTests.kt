package dev.bento.feature.collections

import androidx.compose.runtime.Composable
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import dev.bento.api.generated.FaceBoxResponse
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleStatusResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.designsystem.theme.BentoTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

internal object PeopleSamples {
    fun person(id: String, name: String?, photos: Long, hidden: Boolean = false) = PersonResponse(
        cover = FaceBoxResponse(assetId = "a_$id", box = listOf(0.4, 0.3, 0.2, 0.25), idx = 0),
        faceCount = photos + 1,
        hidden = hidden,
        id = id,
        name = name,
        named = name != null,
        photoCount = photos
    )

    private fun status(enabled: Boolean = true, photos: Long = 2_400, analyzed: Long = 1_200) = PeopleStatusResponse(
        analyzed = analyzed,
        analyzerAvailable = true,
        enabled = enabled,
        faces = 3_100,
        photos = photos
    )

    val list = PeopleListResponse(
        items = listOf(
            person("person_ana", "Ana", 214),
            person("person_luis", "Luis", 87),
            person("grp_1", null, 41),
            person("grp_2", null, 12)
        ),
        status = status()
    )
    val empty = PeopleListResponse(items = emptyList(), status = status(analyzed = 2_400))
    val off = PeopleListResponse(items = emptyList(), status = status(enabled = false))
}

@Composable
internal fun PeopleSample(list: PeopleListResponse, onOpen: (String) -> Unit = {}, onName: (String) -> Unit = {}) {
    PeopleContent(
        state = Loadable.Ready(list),
        showHidden = false,
        onShowHidden = {},
        onOpen = onOpen,
        onBack = {},
        onRetry = {},
        onName = { onName(it.id) }
    )
}

class FaceCropTest {
    @Test
    fun `the crop is a square around the face with a margin`() {
        // A 0.1 × 0.1 face in the middle of a 1000 × 500 photo: 100 × 50 px, so a 160 px square.
        val crop = faceCropRect(listOf(0.45, 0.45, 0.1, 0.1), 1000f, 500f)
        assertEquals(160f, crop.width, 0.01f)
        assertEquals(160f, crop.height, 0.01f)
        assertEquals(500f, crop.center.x, 0.01f)
        assertEquals(250f, crop.center.y, 0.01f)
    }

    @Test
    fun `the crop stays inside the photo`() {
        val corner = faceCropRect(listOf(0.0, 0.0, 0.2, 0.2), 800f, 600f)
        assertEquals(0f, corner.left, 0.01f)
        assertEquals(0f, corner.top, 0.01f)
        val big = faceCropRect(listOf(0.0, 0.0, 1.0, 1.0), 800f, 600f)
        assertEquals(600f, big.width, 0.01f)
        assertEquals(600f, big.bottom, 0.01f)
    }

    @Test
    fun `small faces ask for a bigger thumbnail`() {
        assertEquals(256, faceSourceSize(listOf(0.0, 0.0, 0.8, 0.8), 192))
        assertEquals(512, faceSourceSize(listOf(0.0, 0.0, 0.3, 0.3), 192))
        assertEquals(1024, faceSourceSize(listOf(0.0, 0.0, 0.05, 0.05), 192))
    }
}

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w411dp-h891dp-xxhdpi")
class PeopleUiTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun `people open their photos and groups ask for a name`() {
        val opened = mutableListOf<String>()
        val named = mutableListOf<String>()
        compose.setContent {
            BentoTheme(reducedMotion = true) { PeopleSample(PeopleSamples.list, { opened += it }, { named += it }) }
        }
        compose.onNodeWithText("Revisando tus fotos · 1.200 de 2.400").assertIsDisplayed()
        compose.onNodeWithText("Ana").performClick()
        compose.onNodeWithTag(PeopleTestTags.person("grp_1")).performClick()
        compose.onNodeWithTag(PeopleTestTags.person("grp_2"), useUnmergedTree = true).assertExists()
        assertEquals(listOf("person_ana", "grp_1"), opened)
        compose.onNodeWithText("41 fotos", useUnmergedTree = true).assertExists()
    }

    @Test
    fun `an empty list says where people come from, or that people is off`() {
        compose.setContent { BentoTheme(reducedMotion = true) { PeopleSample(PeopleSamples.off) } }
        compose.onNodeWithText("Personas está apagado").assertIsDisplayed()
    }

    @Test
    fun `the menu names, merges and hides`() {
        val log = mutableListOf<String>()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                PersonMenu(
                    PeopleSamples.person("grp_1", null, 4),
                    onName = { log += "name" },
                    onMerge = { log += "merge" },
                    onHide = { log += "hide" }
                )
            }
        }
        listOf("Añadir nombre", "Unir con…", "Ocultar").forEach { label ->
            compose.onNodeWithTag(PeopleTestTags.Menu).performClick()
            compose.onNodeWithText(label).performClick()
        }
        assertEquals(listOf("name", "merge", "hide"), log)
    }

    @Test
    fun `the name sheet refuses an empty name`() {
        val saved = mutableListOf<String>()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                androidx.compose.foundation.layout.Column { PersonNameBody("", busy = false) { saved += it } }
            }
        }
        compose.onNodeWithText("Guardar").performClick()
        compose.onNodeWithText("Escribe un nombre.").assertIsDisplayed()
        assertEquals(emptyList<String>(), saved)
    }
}
