package dev.bento.app

import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.OpenTargetRouter
import dev.bento.app.navigation.Route
import dev.bento.app.navigation.StartRouter
import dev.bento.background.OpenTarget
import dev.bento.trust.Gate
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** Where a tap on a notification about shared spaces lands, however the app was. */
@OptIn(ExperimentalCoroutinesApi::class)
class OpenTargetRouterTest {
    private val navigator = Navigator()

    /** What `SpacesRepository.open` answers per space; one that is not here is still being looked for. */
    private val answers = mutableMapOf<String, CompletableDeferred<Boolean>>()

    private fun answer(spaceId: String) = answers.getOrPut(spaceId) { CompletableDeferred() }

    private fun TestScope.router(nav: Navigator = navigator) = OpenTargetRouter(nav, backgroundScope) {
        answer(it).await()
    }

    private fun stack(nav: Navigator = navigator) = nav.backStack.toList()

    @Test
    fun `a request, an admission or a removal opens over what was on screen`() = runTest {
        navigator.navigate(Route.Viewer("a1"))
        val router = router()
        router.open(OpenTarget.Spaces)
        assertEquals(listOf(Route.Photos, Route.Viewer("a1"), Route.SpacesSettings), stack())
        router.open(OpenTarget.Spaces)
        assertEquals("a second tap does not pile up", 3, stack().size)
        router.open(OpenTarget.Activity)
        assertEquals(Route.Activity, navigator.current)
    }

    @Test
    fun `from a cold start it stays when the engine answers`() = runTest {
        val nav = Navigator(StartRouter.initialStack(Gate.App))
        val start = StartRouter(nav)
        router(nav).open(OpenTarget.Spaces)
        start.apply(Gate.App)
        assertEquals(listOf(Route.Photos, Route.SpacesSettings), stack(nav))
    }

    @Test
    fun `news from a cold start wait for the space and open its Fotos`() = runTest {
        val nav = Navigator(StartRouter.initialStack(Gate.App))
        val start = StartRouter(nav)
        nav.showSpace("personal")
        router(nav).open(OpenTarget.SpaceNews("space_family"))
        start.apply(Gate.App)
        runCurrent()
        assertEquals(listOf<Route>(Route.Photos), stack(nav))
        answer("space_family").complete(true)
        runCurrent()
        assertEquals(listOf<Route>(Route.Photos), stack(nav))
    }

    @Test
    fun `news close what belongs to the space that was on screen`() = runTest {
        navigator.showSpace("personal")
        navigator.navigate(Route.Album("b"))
        answer("space_family").complete(true)
        router().open(OpenTarget.SpaceNews("space_family"))
        runCurrent()
        assertEquals(listOf<Route>(Route.Photos), stack())
    }

    @Test
    fun `news of a space that no longer exists leave the app where it was`() = runTest {
        navigator.showSpace("personal")
        navigator.navigate(Route.Album("b"))
        answer("space_gone").complete(false)
        router().open(OpenTarget.SpaceNews("space_gone"))
        runCurrent()
        assertEquals(listOf(Route.Photos, Route.Album("b")), stack())
    }

    @Test
    fun `the last tap wins over one still being looked for`() = runTest {
        val router = router()
        router.open(OpenTarget.SpaceNews("space_slow"))
        runCurrent()
        router.open(OpenTarget.Activity)
        answer("space_slow").complete(true)
        runCurrent()
        assertEquals(listOf(Route.Photos, Route.Activity), stack())
    }

    @Test
    fun `nothing about shared spaces interrupts first run`() = runTest {
        val nav = Navigator(listOf(Route.Onboarding))
        val router = router(nav)
        answer("space_family").complete(true)
        listOf(OpenTarget.Spaces, OpenTarget.Activity, OpenTarget.SpaceNews("space_family")).forEach {
            router.open(it)
            runCurrent()
        }
        assertEquals(listOf<Route>(Route.Onboarding), stack(nav))
    }
}
