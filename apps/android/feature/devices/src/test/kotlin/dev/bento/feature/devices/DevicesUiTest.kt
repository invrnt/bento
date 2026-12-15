package dev.bento.feature.devices

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import dev.bento.api.BentoJson
import dev.bento.api.generated.DeviceResponse
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.testing.TrustFixtures
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class DevicesUiTest {
    @get:Rule
    val compose = createComposeRule()

    private fun d(json: String) = BentoJson.decodeFromString(DeviceResponse.serializer(), json)

    @Test
    fun reviewCardActions() {
        val taps = mutableListOf<String>()
        val device = d(TrustFixtures.device("d_new", "Equipo raro", platform = "windows", needsReview = true))
        compose.setContent {
            BentoTheme {
                ReviewCard(
                    device,
                    busy = false,
                    failed = false,
                    actions = DevicesActions(onAcknowledge = {
                        taps +=
                            "mine"
                    }, onRemove = { taps += "remove" })
                )
            }
        }
        compose.onNodeWithText("Se añadió «Equipo raro · Windows» a tu nube").assertExists()
        compose.onNodeWithText("Es mío").performClick()
        compose.onNodeWithText("No lo reconozco").performClick()
        assertEquals(listOf("mine", "remove"), taps)
    }

    @Test
    fun removalStatesConsequencesAndCountsExclusions() {
        val removal = RemovalState(
            device = d(TrustFixtures.device("d_lap", "Portátil")),
            loadingPreview = false,
            recipients = listOf(
                d(TrustFixtures.device("d_me", "Pixel 8", platform = "android", current = true)),
                d(TrustFixtures.device("d_new", "Equipo raro", needsReview = true))
            ),
            excluded = setOf("d_new")
        )
        var confirmed = false
        compose.setContent {
            BentoTheme { RemovalSheetBody(removal, DevicesActions(onConfirmRemoval = { confirmed = true })) }
        }
        compose.onNodeWithText("se cerrará su sesión de Telegram", substring = true).assertExists()
        // An unreviewed device keeps the "remove at the same time" list open; this phone is never offered.
        compose.onNodeWithText("Quitar otros dispositivos a la vez").assertExists()
        compose.onNodeWithText("Equipo raro", substring = true).assertExists()
        compose.onNodeWithText("Pixel 8", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Quitar 2 dispositivos").performClick()
        assertEquals(true, confirmed)
    }

    @Test
    fun removalConfirmScrollsIntoViewWithManyDevices() {
        val removal = RemovalState(
            device = d(TrustFixtures.device("d_old", "Portátil viejo", platform = "linux")),
            loadingPreview = false,
            recipients = listOf(
                d(TrustFixtures.device("d_me", "Pixel 8", platform = "android", current = true)),
                d(TrustFixtures.device("d_a", "Portátil", platform = "linux")),
                d(TrustFixtures.device("d_b", "Servidor", platform = "linux")),
                d(TrustFixtures.device("d_c", "Equipo raro", platform = "windows", needsReview = true))
            ),
            excluded = setOf("d_c")
        )
        var confirmed = false
        compose.setContent {
            BentoTheme {
                // A sheet on a short screen: shorter than the body.
                Box(Modifier.height(400.dp)) {
                    RemovalSheetBody(removal, DevicesActions(onConfirmRemoval = { confirmed = true }))
                }
            }
        }
        compose.onNodeWithText("Quitar 2 dispositivos").performScrollTo().assertIsDisplayed().performClick()
        assertEquals(true, confirmed)
    }

    @Test
    fun listShowsThisPhoneAndRequests() {
        val state = DevicesState(
            loading = false,
            devices = listOf(d(TrustFixtures.device("d_me", "Pixel 8", platform = "android", current = true))),
            requests = listOf(
                dev.bento.api.generated.PairingRequestItem("2026-11-24T10:00:00+00:00", "Pixel 9", "req_1", "android")
            )
        )
        var reviewed: String? = null
        compose.setContent { BentoTheme { DevicesContent(state, DevicesActions(onReviewRequest = { reviewed = it })) } }
        compose.onNodeWithText("Este teléfono").assertExists()
        compose.onNodeWithText("Revisar").performClick()
        assertEquals("req_1", reviewed)
    }

    @Test
    fun removalShowsItsStepsWhileRunning() {
        val removal = RemovalState(
            device = d(TrustFixtures.device("d_lap", "Portátil")),
            loadingPreview = false,
            removing = true,
            step = RemovalStep.RecoveryKit
        )
        compose.setContent { BentoTheme { RemovalSheetBody(removal, DevicesActions()) } }
        compose.onNodeWithText("Creando claves nuevas").assertExists()
        compose.onNodeWithText("Preparando tu nuevo kit de recuperación").assertExists()
        compose.onNodeWithText("Mantén Bento abierto", substring = true).assertExists()
        compose.onNodeWithText("Cancelar").assertDoesNotExist()
    }
}
