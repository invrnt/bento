package dev.bento.feature.collections

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import dev.bento.api.generated.FaceBoxResponse
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleStatusResponse
import dev.bento.api.generated.PeopleSuggestionResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.data.Invalidations
import dev.bento.data.PeopleRepository
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.UiText
import dev.bento.strings.R as StringsR
import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

internal object PeopleSamples {
    fun person(
        id: String,
        name: String?,
        photos: Long,
        hidden: Boolean = false,
        kind: String = "person"
    ) = PersonResponse(
        cover = FaceBoxResponse(assetId = "a_$id", box = listOf(0.4, 0.3, 0.2, 0.25), idx = 0),
        faceCount = photos + 1,
        hidden = hidden,
        id = id,
        kind = kind,
        name = name,
        named = name != null,
        photoCount = photos
    )

    val luna = person("person_luna", "Luna", 128, kind = "dog")
    val sol = person("person_sol", "Sol", 64, kind = "cat")

    fun suggestion(id: String, vararg candidates: PersonResponse) = PeopleSuggestionResponse(
        candidates = candidates.toList(),
        faces = listOf("a_$id:1000", "b_$id:1001"),
        id = id,
        kind = "dog",
        photoCount = 12,
        samples = (0L until 4L).map {
            FaceBoxResponse(assetId = "s${it}_$id", box = listOf(0.2, 0.2, 0.5, 0.6), idx = 1000 + it)
        }
    )

    val question = PeopleQuestion(suggestion("grp_9", luna), position = 1, total = 3)

    fun status(
        enabled: Boolean = true,
        photos: Long = 2_400,
        analyzed: Long = 1_200,
        petsAnalyzed: Long = 0
    ) = PeopleStatusResponse(
        analyzed = analyzed,
        analyzerAvailable = true,
        enabled = enabled,
        faces = 3_100,
        pets = 190,
        petsAnalyzed = petsAnalyzed,
        petsAvailable = false,
        photos = photos
    )

    val list = PeopleListResponse(
        items = listOf(
            person("person_ana", "Ana", 214),
            person("person_luis", "Luis", 87),
            luna,
            person("grp_1", null, 41),
            person("grp_3", null, 23, kind = "cat"),
            person("grp_2", null, 12)
        ),
        status = status()
    )
    val empty = PeopleListResponse(items = emptyList(), status = status(analyzed = 2_400))
    val off = PeopleListResponse(items = emptyList(), status = status(enabled = false))
}

@Composable
internal fun PeopleSample(
    list: PeopleListResponse,
    onOpen: (String) -> Unit = {},
    onName: (String) -> Unit = {},
    question: PeopleQuestion? = null,
    answers: PeopleQuestionActions = PeopleQuestionActions()
) {
    var filter by remember { mutableStateOf(PeopleFilter.All) }
    PeopleContent(
        state = Loadable.Ready(list),
        showHidden = false,
        onShowHidden = {},
        onOpen = onOpen,
        onBack = {},
        onRetry = {},
        onName = { onName(it.id) },
        filter = filter,
        onFilter = { filter = it },
        question = question,
        answers = answers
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
    fun `a pet's crop is the whole animal`() {
        // A 400 × 300 px animal: its longer side and a little room, centered on it.
        val crop = faceCropRect(listOf(0.3, 0.3, 0.4, 0.3), 1000f, 1000f, cropMargin(pet = true))
        assertEquals(432f, crop.width, 0.01f)
        assertEquals(500f, crop.center.x, 0.01f)
        assertEquals(450f, crop.center.y, 0.01f)
        val edge = faceCropRect(listOf(0.7, 0.0, 0.3, 0.3), 1000f, 1000f, cropMargin(pet = true))
        assertEquals(1000f, edge.right, 0.01f)
        assertEquals(0f, edge.top, 0.01f)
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
        compose.onNodeWithText("Personas y mascotas está apagado").assertIsDisplayed()
    }

    @Test
    fun `people and pets have their sections, and the filter chooses`() {
        val named = mutableListOf<String>()
        compose.setContent {
            BentoTheme(reducedMotion = true) { PeopleSample(PeopleSamples.list, onName = { named += it }) }
        }
        compose.onNodeWithText("¿Cómo se llama?").performClick()
        assertEquals(listOf("grp_3"), named)
        compose.onNodeWithTag(PeopleTestTags.Grid).performScrollToNode(hasText("Personas sin nombre"))
        compose.onNodeWithText("Personas sin nombre").assertIsDisplayed()
        compose.onNodeWithTag(PeopleTestTags.Grid).performScrollToIndex(0)
        filterOption("Mascotas").performClick()
        compose.onNodeWithText("Luna").assertIsDisplayed()
        compose.onNodeWithText("Ana").assertDoesNotExist()
        compose.onNodeWithText("Personas sin nombre").assertDoesNotExist()
        filterOption("Personas").performClick()
        compose.onNodeWithText("Ana").assertIsDisplayed()
        compose.onNodeWithText("Luna").assertDoesNotExist()
    }

    private fun filterOption(label: String) =
        compose.onNode(hasText(label) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton))

    @Test
    fun `without pets there is nothing to filter`() {
        val people = PeopleSamples.list.copy(items = PeopleSamples.list.items.filter { it.kind == "person" })
        compose.setContent { BentoTheme(reducedMotion = true) { PeopleSample(people) } }
        compose.onNodeWithTag(PeopleTestTags.Filter).assertDoesNotExist()
        compose.onNodeWithText("Mascotas").assertDoesNotExist()
        compose.onNodeWithText("Ana").assertIsDisplayed()
    }

    @Test
    fun `pets are looked for after the faces`() {
        val list = PeopleSamples.list.copy(status = PeopleSamples.status(analyzed = 2_400, petsAnalyzed = 300))
        compose.setContent { BentoTheme(reducedMotion = true) { PeopleSample(list) } }
        compose.onNodeWithText("Buscando mascotas en tus fotos · 300 de 2.400").assertIsDisplayed()
    }

    @Test
    fun `a question is answered with yes, no or not now, and hides with the people filter`() {
        val log = mutableListOf<String>()
        val answers = PeopleQuestionActions({ asked, same -> log += "${asked.id}:${same?.name}" }, { log += "later" })
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                PeopleSample(PeopleSamples.list, question = PeopleSamples.question, answers = answers)
            }
        }
        compose.onNodeWithText("¿Es Luna?").assertIsDisplayed()
        compose.onNodeWithContentDescription("Pregunta 1 de 3").assertIsDisplayed()
        compose.onNodeWithText("Sí, es Luna").performClick()
        compose.onNodeWithContentDescription("No, no es Luna").performClick()
        compose.onNodeWithText("Ahora no").performClick()
        assertEquals(listOf("grp_9:Luna", "grp_9:null", "later"), log)
        filterOption("Personas").performClick()
        compose.onNodeWithTag(PeopleTestTags.Question).assertDoesNotExist()
    }

    @Test
    fun `two candidates have a button each and a way to say neither`() {
        val log = mutableListOf<String?>()
        val suggestion = PeopleSamples.suggestion("grp_8", PeopleSamples.luna, PeopleSamples.sol)
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                PeopleQuestionCard(
                    PeopleQuestion(suggestion, position = 1, total = 1),
                    PeopleQuestionActions({ _, same -> log += same?.name })
                )
            }
        }
        compose.onNodeWithText("¿Quién es?").assertIsDisplayed()
        listOf("Luna", "Sol", "Ninguna").forEach { compose.onNodeWithText(it).performClick() }
        assertEquals(listOf("Luna", "Sol", null), log)
        compose.onNodeWithText("1 de 1").assertDoesNotExist()
    }

    @Test
    fun `a message stays until it is undone`() {
        var undone = 0
        val people = PeopleRepository(FakeApiTransport().endpoints(), Invalidations())
        val model = PersonActionsModel(people, CoroutineScope(SupervisorJob() + Dispatchers.Main))
        compose.setContent {
            val snackbar = remember { BentoSnackbarHostState() }
            BentoTheme(reducedMotion = true) {
                BentoSnackbarHost(snackbar)
                PersonActionsHost(model, snackbar)
            }
        }
        compose.runOnIdle { model.show(PeopleNotice(UiText(StringsR.string.people_merged)) { undone++ }) }
        compose.onNodeWithText("Unidas").assertIsDisplayed()
        compose.onNodeWithText("Deshacer").performClick()
        compose.waitForIdle()
        assertEquals(1, undone)
    }

    @Test
    fun `an unnamed pet is hidden by saying it is not one`() {
        val log = mutableListOf<String>()
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                PersonMenu(
                    PeopleSamples.person("grp_3", null, 23, kind = "cat"),
                    onName = {},
                    onMerge = {},
                    onHide = { log += "hide" }
                )
            }
        }
        compose.onNodeWithTag(PeopleTestTags.Menu).performClick()
        compose.onNodeWithText("No es una mascota").performClick()
        assertEquals(listOf("hide"), log)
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
