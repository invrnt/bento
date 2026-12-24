package dev.bento.feature.collections

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.test.junit4.createComposeRule
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SpaceSlots
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.feature.photos.ScreenState
import dev.bento.feature.photos.captureVariants
import java.util.TimeZone
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w840dp-h1800dp-xhdpi")
class SharedTrashScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun utc() = TimeZone.setDefault(TimeZone.getTimeZone("UTC"))

    @Test
    fun shared() = compose.captureVariants(
        ScreenState("collections-trash-shared") {
            val moves = SpaceSlots(
                movesToUndo = { SettingsRow("Deshacer movimientos…", {}, icon = BentoIcons.Undo2) }
            )
            CompositionLocalProvider(LocalSpaceSlots provides moves) {
                TrashContent(
                    items = listOf(
                        sharedItem("a1", "Playa.jpg", addedBy = 9),
                        sharedItem("a2", "Itinerario del viaje.pdf", addedBy = 8, deletedBy = "Ana"),
                        sharedItem("a3", "Sin firma.jpg", addedBy = null, deletedBy = null)
                    ),
                    loading = false,
                    failed = false,
                    summary = null,
                    snackbar = remember { BentoSnackbarHostState() },
                    onBack = {},
                    onRestore = {},
                    onPurge = {},
                    onAskEmpty = {},
                    onEmpty = {},
                    onRetry = {},
                    nowMs = TRASH_NOW,
                    shared = SharedTrash("Familia", "Ana", me = 8, meAsked = true)
                )
            }
        }
    )
}
