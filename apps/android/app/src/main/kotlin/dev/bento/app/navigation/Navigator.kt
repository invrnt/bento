package dev.bento.app.navigation

import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.snapshots.SnapshotStateList

/**
 * Back-stack owner (pure; JVM tested). Rules (product/android.md §3): switching tabs keeps one entry per
 * tab; back from a non-start tab goes to Fotos, then exits; reselecting the current tab pops to its root.
 */
class Navigator(initial: List<Route> = listOf(Route.Photos)) {
    val backStack: SnapshotStateList<Route> = mutableStateListOf<Route>().apply { addAll(initial) }

    val current: Route get() = backStack.last()

    val currentTopLevel: TopLevel
        get() = backStack.asReversed().firstNotNullOfOrNull { TopLevel.of(it) } ?: TopLevel.PHOTOS

    /** The space the stack was built in; null until the shell says so. */
    private var space: String? = null

    /** An invitation opened and not answered yet: [finishSetup] comes back to it. */
    private var invitation: Route.SpaceInvitation? = null

    /** The invitation that is open or waits for first run to end. */
    val pendingInvitation: Route.SpaceInvitation? get() = invitation

    /** The invitation was declined or used: its link must not come back when the activity starts again. */
    var onInvitationAnswered: () -> Unit = {}

    /** First run or joining a cloud is under way. */
    val inSetup: Boolean get() = backStack.any {
        it is Route.Onboarding || it is Route.ActivateBackup ||
            it is Route.Join
    }

    /**
     * The app now shows [spaceId]: drops the screens that belong to the space it showed before (their items cannot be
     * read from the new one), except [keep]. Tabs, Ajustes and the like stay.
     */
    fun showSpace(spaceId: String, keep: Route? = null) {
        val previous = space
        space = spaceId
        if (previous == null || previous == spaceId) return
        backStack.removeAll { it != keep && it.isSpaceBound() }
        if (backStack.isEmpty()) backStack.add(Route.Photos)
    }

    /** First run ended: the library, and the invitation that was waiting on top. */
    fun finishSetup() {
        val waiting = invitation
        if (waiting == null) reset(Route.Photos) else reset(Route.Photos, waiting)
    }

    /**
     * A link pasted in the invitation page takes the place of the one it was opened with, so it also comes back when
     * first run ends. It stays in memory, like every invitation.
     */
    fun replaceInvitation(link: String) {
        val at = backStack.indexOfLast { it is Route.SpaceInvitation }
        if (at < 0) return
        val pasted = Route.SpaceInvitation(link)
        invitation = pasted
        backStack[at] = pasted
    }

    /** `Ahora no`, or the invitation was answered. */
    fun forgetInvitation() {
        answered()
        backStack.removeAll { it is Route.SpaceInvitation }
        if (backStack.isEmpty()) backStack.add(Route.Photos)
    }

    fun navigate(route: Route) {
        if (route is Route.SpaceInvitation) {
            // One at a time: a second link replaces the first.
            backStack.removeAll { it is Route.SpaceInvitation }
            invitation = route
        }
        if (TopLevel.of(route) != null) selectTab(TopLevel.of(route)!!) else backStack.add(route)
    }

    /** Tab press; returns true when it was a reselect (the screen scrolls to top / opens search). */
    fun selectTab(tab: TopLevel): Boolean {
        val reselect = currentTopLevel == tab
        val root = backStack.indexOfLast { TopLevel.of(it) == tab }
        if (reselect && root >= 0) {
            while (backStack.size > root + 1) backStack.removeAt(backStack.lastIndex)
            return true
        }
        backStack.clear()
        backStack.add(Route.Photos)
        if (tab != TopLevel.PHOTOS) backStack.add(tab.route)
        return false
    }

    /** Returns false when back should leave the app. */
    fun back(): Boolean {
        if (backStack.size <= 1) return false
        val left = backStack.removeAt(backStack.lastIndex)
        if (left is Route.SpaceInvitation && !inSetup) answered()
        return true
    }

    private fun answered() {
        if (invitation == null) return
        invitation = null
        onInvitationAnswered()
    }

    /** Replace the whole stack (deep links, onboarding finished). */
    fun reset(vararg routes: Route) {
        backStack.clear()
        backStack.addAll(routes.ifEmpty { arrayOf(Route.Photos) })
    }
}

/** Screens that show items of one space. The tab roots are not here: the shell rebuilds them for the new space. */
internal fun Route.isSpaceBound(): Boolean = when (this) {
    is Route.Files -> folderId != null || revealId != null

    is Route.Search,
    is Route.Document,
    is Route.Viewer,
    is Route.Album,
    is Route.AlbumPicker,
    Route.Favorites,
    Route.People,
    is Route.Person,
    Route.Videos,
    Route.Documents,
    Route.Screenshots,
    Route.Trash,
    Route.TelegramImports,
    Route.TelegramChats,
    is Route.TelegramChat -> true

    else -> false
}
