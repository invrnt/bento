package dev.bento.app

import androidx.compose.foundation.clickable
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import dev.bento.app.navigation.BentoApp
import dev.bento.app.navigation.EntryInsets
import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.Route
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.engine.EngineState
import dev.bento.engine.WorkerMode
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Bound to the space it was created in, like the view models of the tabs. */
private class BoundViewModel(val space: String, private val cleared: MutableList<String>) : ViewModel() {
    override fun onCleared() {
        cleared += space
    }
}

/** Switching space with a tab open leaves the back stack as it was: the tab must still start over. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp-xxhdpi")
class SpaceSwitchTest {
    @get:Rule
    val compose = createComposeRule()

    private var space by mutableStateOf("personal")
    private val created = mutableListOf<BoundViewModel>()
    private val cleared = mutableListOf<String>()

    private fun shell() {
        val navigator = Navigator()
        compose.setContent {
            BentoTheme(darkTheme = false, reducedMotion = true) {
                BentoApp(
                    navigator,
                    EngineState.Ready(1, "t", "k", WorkerMode.FULL),
                    onExit = {},
                    spaceId = space,
                    entries = {
                        entry<Route.Photos>(metadata = EntryInsets.Tabs) {
                            val factory = viewModelFactory {
                                initializer { BoundViewModel(space, cleared).also { created += it } }
                            }
                            val viewModel = viewModel<BoundViewModel>(factory = factory)
                            var taps by rememberSaveable { mutableIntStateOf(0) }
                            Text("${viewModel.space} $taps", Modifier.testTag("tab").clickable { taps++ })
                        }
                    }
                )
            }
        }
    }

    private fun switchTo(next: String) {
        compose.runOnIdle { space = next }
        compose.waitForIdle()
    }

    @Test
    fun `the tab on screen gets new content and a new view model`() {
        shell()
        compose.onNodeWithTag("tab").performClick()
        compose.onNodeWithTag("tab").assertTextEquals("personal 1")

        switchTo("space_family")
        compose.onNodeWithTag("tab").assertTextEquals("space_family 0")
        assertEquals(listOf("personal", "space_family"), created.map { it.space })
        assertEquals("the one before is gone", listOf("personal"), cleared.toList())
    }

    @Test
    fun `it starts over too when the space ends or shared spaces go off`() {
        space = "space_family"
        shell()
        compose.onNodeWithTag("tab").performClick()

        // Both go back to Mi espacio on their own.
        switchTo("personal")
        compose.onNodeWithTag("tab").assertTextEquals("personal 0")
        assertEquals(listOf("space_family"), cleared.toList())
    }
}
