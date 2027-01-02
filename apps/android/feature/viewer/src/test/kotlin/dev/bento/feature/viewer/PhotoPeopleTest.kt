package dev.bento.feature.viewer

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import dev.bento.api.generated.PhotoFaceResponse
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.MediaSamples
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

private fun face(
    idx: Long,
    kind: String,
    personId: String?,
    name: String? = null,
    small: Boolean = false
) = PhotoFaceResponse(
    box = listOf(0.1, 0.1, 0.2, 0.2),
    idx = idx,
    kind = kind,
    name = name,
    personId = personId,
    small = small
)

private val faces = listOf(
    face(0, "person", "person_ana", "Ana"),
    face(1, "person", "person_ana", "Ana"),
    face(2, "person", "grp_1"),
    face(3, "person", null, small = true),
    face(1000, "dog", "person_luna", "Luna")
)

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w411dp-h891dp-xxhdpi")
class PhotoPeopleTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun `people and pets are told apart, each once`() {
        assertEquals(PhotoPeople(listOf("person_ana" to "Ana"), unnamed = 1), photoPeople(faces, pets = false))
        assertEquals(PhotoPeople(listOf("person_luna" to "Luna"), unnamed = 0), photoPeople(faces, pets = true))
        assertNull(photoPeople(listOf(face(0, "person", null, small = true)), pets = false))
    }

    @Test
    fun `the info lists people and pets on their own lines and opens them`() {
        val opened = mutableListOf<String>()
        val photo = MediaSamples.library[0]
        compose.setContent {
            BentoTheme(reducedMotion = true) {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    ViewerInfoContent(
                        photo,
                        ViewerInfo(photo.id, faces = faces),
                        InfoCallbacks({}, {}, { _, _ -> }, {}, onOpenPerson = { opened += it })
                    )
                }
            }
        }
        compose.onNodeWithContentDescription("Personas").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("+1 sin nombre").assertExists()
        compose.onNodeWithText("Ana").performScrollTo().performClick()
        compose.onNodeWithContentDescription("Mascotas").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Luna").performScrollTo().performClick()
        assertEquals(listOf("person_ana", "person_luna"), opened)
    }
}
