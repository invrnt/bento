package dev.bento.feature.activity

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.designsystem.component.StatusAvatar
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.settings.BackupPolicy
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Cuenta y actividad: one action per attention item, pause/resume, rows, and the avatar's TalkBack text. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h1400dp")
class ActivityUiTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun everyAttentionItemHasItsOneAction() {
        val taps = mutableListOf<String>()
        val actions = ActivityActions(
            onRetry = { taps += "retry:$it" },
            onRetrySync = { taps += "sync" },
            onDismissImports = { failures -> taps += "dismiss:${failures.joinToString { it.name }}" },
            onPause = { taps += "pause:$it" }
        )
        val navigation = ActivityNavigation(
            onReconnect = { taps += "reconnect" },
            onRecovery = { taps += "kit" },
            onDeviceReview = { taps += "device:$it" },
            onDevices = { taps += "devices" },
            onTrash = { taps += "trash" },
            onSettings = { taps += "settings" }
        )
        compose.setContent {
            BentoTheme {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    AccountSheetBody(
                        ActivityFixtures.overview(
                            ActivityFixtures.ATTENTION,
                            imports = listOf(ActivityFixtures.failure)
                        ),
                        actions,
                        navigation
                    )
                }
            }
        }
        compose.onNodeWithText("6 cosas necesitan tu atención").assertExists()
        compose.onNodeWithText("Ana García").assertExists()
        compose.onNodeWithText("1,3 TB en tu nube · 3 dispositivos").assertExists()
        compose.onNodeWithText("Reintentar").performScrollTo().performClick()
        compose.onNodeWithText("Volver a conectar").performScrollTo().performClick()
        compose.onNodeWithText("Guardar kit").performScrollTo().performClick()
        compose.onNodeWithText("Revisar").performScrollTo().performClick()
        compose.onNodeWithText("La hora del teléfono va 10 min adelantada").assertExists()
        compose.onNodeWithText("«Factura.pdf» no llegó a Bento").assertExists()
        compose.onNodeWithText("Quitar").performScrollTo().performClick()
        compose.onNodeWithText("Pausar respaldo").performScrollTo().performClick()
        compose.onNodeWithText("Dispositivos").performScrollTo().performClick()
        compose.onNodeWithText("Papelera").performScrollTo().performClick()
        compose.onNodeWithText("Ajustes").performScrollTo().performClick()
        assertEquals(
            listOf(
                "retry:[j1]",
                "reconnect",
                "kit",
                "device:d9",
                "dismiss:Factura.pdf",
                "pause:true",
                "devices",
                "trash",
                "settings"
            ),
            taps
        )
    }

    @Test
    fun failuresOfManyFilesAreOneNoticeWithOneAction() {
        val taps = mutableListOf<String>()
        val actions = ActivityActions(
            onRetry = { taps += "retry:$it" },
            onDismissImports = { failures -> taps += "dismiss:${failures.joinToString { it.name }}" }
        )
        screen(
            ActivityFixtures.overview(
                ActivityFixtures.FAILURES,
                imports = listOf(ActivityFixtures.failure, ActivityFixtures.laterFailure)
            ),
            actions
        )
        compose.onNodeWithText("3 archivos no se pudieron subir").performScrollTo().assertExists()
        compose.onNodeWithText("2 cosas de la Bandeja no se pudieron importar").performScrollTo().assertExists()
        compose.onNodeWithText("2 archivos no llegaron a Bento").performScrollTo().assertExists()
        compose.onNodeWithText("3 fotos de «Cámara» no se pudieron respaldar").performScrollTo().assertExists()
        compose.onAllNodesWithText("Reintentar todos").assertCountEquals(1)
        compose.onNodeWithText("Reintentar todos").performScrollTo().performClick()
        compose.onNodeWithText("Quitar").performScrollTo().performClick()
        assertEquals(listOf("retry:[j1, j2, j3]", "dismiss:Paseo.mp4, Factura.pdf"), taps)
    }

    private fun screen(
        overview: ActivityOverview,
        actions: ActivityActions = ActivityActions(),
        navigation: ActivityNavigation = ActivityNavigation()
    ) = compose.setContent { BentoTheme { ActivityContent(overview, actions, navigation, onBack = {}) } }

    @Test
    fun everyNoticeAboutASpaceSaysWhatHappenedAndWhere() {
        screen(ActivityFixtures.overview(ActivityFixtures.SPACES))
        listOf(
            "Carlos quiere entrar en Familia",
            "Ya estás en Familia",
            "Luis entró en Familia",
            "Ya no formas parte de Viaje",
            "Familia ya no existe",
            "Cambió la clave de Luis en Familia",
            "Falta recuperar el acceso a Familia",
            "Luis movió 1.240 elementos a la papelera de Familia",
            "Novedades"
        ).forEach { compose.onNodeWithText(it).performScrollTo().assertExists() }
        // The one this version does not know.
        compose.onNodeWithText("Bento necesita tu atención").performScrollTo().assertExists()
        compose.onAllNodesWithText("space_", substring = true).assertCountEquals(0)
    }

    @Test
    fun aSpaceOrAPersonWithoutNameIsSaidInWords() {
        val json = ActivityFixtures.SPACES.replace(""","name":"Luis"""", "")
        screen(ActivityFixtures.overview(json, spaceNames = emptyMap()))
        compose.onNodeWithText("Alguien entró en un espacio compartido").performScrollTo().assertExists()
    }

    @Test
    fun theButtonsLeadToTheSpace() {
        val taps = mutableListOf<String>()
        val navigation = ActivityNavigation(
            onSpace = { taps += "space:$it" },
            onSpacePeople = { taps += "people:$it" },
            onSpaceTrash = { taps += "trash:$it" }
        )
        screen(
            ActivityFixtures.overview(ActivityFixtures.SPACES),
            ActivityActions(onDismissSpace = { taps += "dismiss:$it" }),
            navigation
        )
        compose.onNodeWithText("Abrir el espacio").performScrollTo().performClick()
        compose.onAllNodesWithText("Ver personas").onFirst().performScrollTo().performClick()
        compose.onNodeWithText("Ver papelera").performScrollTo().performClick()
        compose.onAllNodesWithText("Entendido").onFirst().performScrollTo().performClick()
        assertEquals(listOf("space", "people", "trash", "dismiss").map { "$it:space_family" }, taps)
    }

    @Test
    fun aSpaceThatCouldNotBeTakenOffTheListSaysSo() {
        screen(ActivityFixtures.overview(ActivityFixtures.SPACES).copy(dismissSpaceFailed = true))
        compose.onNodeWithText("No se pudo quitar de la lista. Inténtalo de nuevo en un momento.").assertExists()
    }

    @Test
    fun pausedOffersResumeAndUploadsShowProgress() {
        val taps = mutableListOf<Boolean>()
        compose.setContent {
            BentoTheme {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    AccountSheetBody(
                        ActivityFixtures.overview(ActivityFixtures.UPLOADING, policy = BackupPolicy(paused = true)),
                        ActivityActions(onPause = { taps += it }),
                        ActivityNavigation()
                    )
                }
            }
        }
        compose.onNodeWithText("Respaldo en pausa").assertExists()
        compose.onNodeWithText("Subiendo 12 archivos").assertExists()
        compose.onNodeWithText("12 MB de 40 MB").assertExists()
        compose.onNodeWithText("Reanudar").performClick()
        assertEquals(listOf(false), taps)
    }

    @Test
    fun uploadsShowTheLiveSpeedOrThatNothingMoves() {
        var json by mutableStateOf(
            ActivityFixtures.UPLOADING.replace("\"eta_seconds\":170", "\"bytes_per_second\":2400000")
        )
        compose.setContent {
            BentoTheme {
                Column { AccountSheetBody(ActivityFixtures.overview(json), ActivityActions(), ActivityNavigation()) }
            }
        }
        compose.onNodeWithText("12 MB de 40 MB · 2,4 MB/s").assertExists()
        json = ActivityFixtures.UPLOADING.replace("\"eta_seconds\":170", "\"bytes_per_second\":0")
        compose.onNodeWithText("12 MB de 40 MB · Sin avance ahora").assertExists()
    }

    @Test
    fun avatarReadsNameAndStatus() {
        compose.setContent {
            BentoTheme { StatusAvatar(name = "Ana García", status = AvatarStatus.Attention, onClick = {}) }
        }
        compose.onNode(hasContentDescription("Ana García", substring = true)).assertExists()
    }
}
