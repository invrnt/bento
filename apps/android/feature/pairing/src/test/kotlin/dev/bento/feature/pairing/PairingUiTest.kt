package dev.bento.feature.pairing

import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import dev.bento.api.BentoJson
import dev.bento.api.generated.PairingResponse
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.testing.TrustFixtures
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class PairingUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun p(json: String) = BentoJson.decodeFromString(PairingResponse.serializer(), json)

    @Test
    fun sasEmojisAreOneTalkBackSentence() {
        compose.setContent {
            BentoTheme {
                JoinContent(
                    JoinState(
                        step = JoinStep.Pairing,
                        pairing = p(TrustFixtures.pairing("awaiting_approval", sas = TrustFixtures.SAS))
                    ),
                    JoinActions()
                )
            }
        }
        compose.onNodeWithContentDescription("Emojis de verificación: 🐙 🌵 🎈 🚀").assertExists()
        compose.onNodeWithText("Confirma en tu computador").assertExists()
    }

    @Test
    fun fallbackGuestMustAnswerCoinciden() {
        val taps = mutableListOf<String>()
        compose.setContent {
            BentoTheme {
                JoinContent(
                    JoinState(
                        step = JoinStep.Pairing,
                        pairing = p(
                            TrustFixtures.pairing(
                                "awaiting_approval",
                                transport = "telegram",
                                sas = TrustFixtures.SAS,
                                vault = true,
                                peer = null
                            )
                        )
                    ),
                    JoinActions(onMatch = { taps += "match" }, onNoMatch = { taps += "no" })
                )
            }
        }
        compose.onNodeWithText("Creada el", substring = true).assertExists()
        compose.onNodeWithText("Coinciden").performClick()
        compose.onNodeWithText("No coinciden").performClick()
        assertEquals(listOf("match", "no"), taps)
    }

    @Test
    fun relayUnavailableOffersTelegramInstead() {
        var signIn = false
        compose.setContent {
            BentoTheme {
                JoinContent(
                    JoinState(
                        step = JoinStep.Entry,
                        entryMode = EntryMode.Type,
                        joinProblem = PairingProblem.RelayUnavailable
                    ),
                    JoinActions(onNoDevice = {
                        signIn =
                            true
                    })
                )
            }
        }
        compose.onNodeWithText("Iniciar sesión en Telegram").performClick()
        assertTrue(signIn)
    }

    @Test
    fun hostCodeIsSecureAndSpelledForTalkBack() {
        compose.setContent {
            BentoTheme {
                HostPairingContent(
                    HostState(
                        pairing = p(
                            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
                        ),
                        starting = false,
                        secondsLeft = 125
                    ),
                    {},
                    {},
                    {},
                    {},
                    { true },
                    {}
                )
            }
        }
        // FLAG_SECURE is set by HostPairingContent's code phase.
        compose.waitForIdle()
        assertTrue(compose.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
        compose.onNodeWithContentDescription("Código: K 7 Q 2 M X R 9 T 4 W A").assertExists()
        compose.onNodeWithText("Caduca en 2:05").assertExists()
        compose.onNodeWithText("Compartir enlace").assertExists()
    }

    @Test
    fun hostCodeOffersToScanTheOtherDevicesCode() {
        var scans = 0
        compose.setContent {
            BentoTheme {
                HostPairingContent(
                    HostState(
                        pairing = p(
                            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
                        ),
                        starting = false
                    ),
                    {},
                    {},
                    {},
                    {},
                    { true },
                    {},
                    scanActions = HostScanActions(onScan = { scans++ })
                )
            }
        }
        compose.onNodeWithText("Escanear código del otro equipo").performClick()
        assertEquals(1, scans)
    }

    @Test
    fun hostScanModeWarnsAndGoesBackToMyCode() {
        val taps = mutableListOf<String>()
        compose.setContent {
            BentoTheme {
                HostPairingContent(
                    HostState(starting = false, scan = HostScan(entryMode = EntryMode.Type, prefill = "K7Q2MXR9T4WB")),
                    {},
                    {},
                    {},
                    {},
                    { true },
                    {},
                    scanActions = HostScanActions(
                        onShowMyCode = { taps += "show" },
                        onAdd = { taps += "add:$it" },
                        onMode = { taps += "mode:$it" }
                    )
                )
            }
        }
        compose.waitForIdle()
        assertTrue(compose.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
        compose.onNodeWithText("Escanea solo un código que esté en tu propio equipo.").assertExists()
        compose.onNodeWithText("Añadir equipo").performClick()
        compose.onNodeWithText("Escanear el código QR").performClick()
        compose.onNodeWithText("Mostrar mi código").performClick()
        assertEquals(listOf("add:K7Q2MXR9T4WB", "mode:Scan", "show"), taps)
    }

    @Test
    fun hostScanNotFoundIsExplained() {
        compose.setContent {
            BentoTheme {
                HostPairingContent(
                    HostState(
                        starting = false,
                        scan = HostScan(
                            entryMode = EntryMode.Type,
                            prefill = "K7Q2MXR9T4WB",
                            problem = PairingProblem.NotFound
                        )
                    ),
                    {},
                    {},
                    {},
                    {},
                    { true },
                    {}
                )
            }
        }
        compose.onNodeWithText(
            "Ningún equipo muestra ese código. Revisa que siga abierto en la otra pantalla.",
            substring = true
        )
            .assertExists()
    }

    @Test
    fun requestTakenIsExplained() {
        compose.setContent {
            BentoTheme {
                PairingRequestContent(RequestReviewState(loading = false, problem = PairingProblem.RequestTaken), {
                }, {}, {})
            }
        }
        compose.onNodeWithText(
            "Otro dispositivo respondió a esta solicitud. Si no fuiste tú, cancela en el dispositivo nuevo."
        ).assertExists()
    }

    @Test
    fun hostTypesTheNumberShownOnTheNewDevice() {
        val picks = mutableListOf<Long>()
        val pairing = p(
            TrustFixtures.pairing("awaiting_approval", role = "host", transport = "telegram", numberEntry = true)
        )
        compose.setContent {
            BentoTheme {
                PairingRequestContent(
                    RequestReviewState(loading = false, pairing = pairing),
                    {},
                    {},
                    {},
                    onPickNumber = { picks += it }
                )
            }
        }
        compose.onNodeWithText("¿Eres tú entrando en «Portátil de Ana", substring = true).assertExists()
        compose.onNodeWithText("No fui yo").assertExists()
        val field = compose.onNodeWithTag("pairing-number-entry")
        field.performTextInput("4")
        compose.onNodeWithText("Aprobar").assertIsNotEnabled()
        field.performTextInput("x7")
        field.assertTextEquals("47")
        compose.onNodeWithText("Aprobar").performClick()
        assertEquals(listOf(47L), picks)
    }

    @Test
    fun wrongNumberStopsTheRequest() {
        compose.setContent {
            BentoTheme {
                PairingRequestContent(
                    RequestReviewState(loading = false, problem = PairingProblem.NumberMismatch),
                    {},
                    {},
                    {}
                )
            }
        }
        compose.onNodeWithText("Ese no era el número", substring = true).assertExists()
    }

    @Test
    fun guestShowsTheNumberThenAsksIfItWasThem() {
        val taps = mutableListOf<String>()
        var pairing by mutableStateOf(
            p(TrustFixtures.pairing("awaiting_approval", transport = "telegram", peer = null, number = 47))
        )
        compose.setContent {
            BentoTheme {
                JoinContent(
                    JoinState(step = JoinStep.Pairing, pairing = pairing),
                    JoinActions(onMatch = { taps += "yes" }, onNoMatch = { taps += "no" })
                )
            }
        }
        compose.onNodeWithContentDescription("Número para confirmar: 47").assertExists()
        compose.onNodeWithText("Esperando a que lo confirmes…").assertExists()
        pairing = p(
            TrustFixtures.pairing(
                "awaiting_approval",
                transport = "telegram",
                peer = null,
                number = 47,
                hostApproved = true,
                vault = true
            )
        )
        compose.onNodeWithText("¿Fuiste tú?").assertExists()
        compose.onNodeWithText("Sí, fui yo").performClick()
        compose.onNodeWithText("No fui yo").performClick()
        assertEquals(listOf("yes", "no"), taps)
    }

    @Test
    fun guestCanFallBackToEmojisForOlderDevices() {
        compose.setContent {
            BentoTheme {
                JoinContent(
                    JoinState(
                        step = JoinStep.Pairing,
                        pairing = p(
                            TrustFixtures.pairing(
                                "awaiting_approval",
                                transport = "telegram",
                                peer = null,
                                sas = TrustFixtures.SAS,
                                number = 47
                            )
                        )
                    ),
                    JoinActions()
                )
            }
        }
        compose.onNodeWithText("¿Tu otro dispositivo muestra emojis?").performClick()
        compose.onNodeWithContentDescription("Emojis de verificación: 🐙 🌵 🎈 🚀").assertExists()
    }
}
