package dev.bento.app.navigation

import dev.bento.background.OpenTarget
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/**
 * Takes the person where a notification, a shortcut or the tile leads. It only moves [navigator], so it works the same
 * when the app has just started, was open or is locked: the lock covers the screen until the person opens it.
 *
 * [openSpace] is `SpacesRepository.open`: false when the space cannot be opened here, and then the app says so and
 * stays where it was.
 */
internal class OpenTargetRouter(
    private val navigator: Navigator,
    private val scope: CoroutineScope,
    private val openSpace: suspend (spaceId: String) -> Boolean
) {
    private var opening: Job? = null

    fun open(target: OpenTarget) {
        // The last tap counts, also while the space of the one before is still being looked for.
        opening?.cancel()
        opening = null
        when {
            // An old notification may still be there after a reset: what is being set up stays on screen.
            target.waitsForSetup && navigator.inSetup -> Unit

            target is OpenTarget.SpaceNews -> opening = scope.launch { openNews(target) }

            else -> show(routeFor(target))
        }
    }

    private suspend fun openNews(target: OpenTarget.SpaceNews) {
        if (!openSpace(target.spaceId) || navigator.inSetup) return
        navigator.showSpace(target.spaceId)
        show(routeFor(target))
    }

    private fun show(route: Route) {
        // A tab always goes through navigate: it also closes what is open over it.
        if (TopLevel.of(route) != null || navigator.current != route) navigator.navigate(route)
    }

    /** Everything a notice about shared spaces opens; Actividad, also for the rest: it has nothing to say before. */
    private val OpenTarget.waitsForSetup: Boolean
        get() = this == OpenTarget.Spaces || this == OpenTarget.Activity || this is OpenTarget.SpaceNews
}
