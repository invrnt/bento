package dev.bento.app

import dev.bento.app.navigation.DeepLinks
import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.Route
import dev.bento.app.navigation.TopLevel
import dev.bento.app.navigation.enterSpace
import dev.bento.app.navigation.routeFor
import dev.bento.app.navigation.spaceEntryKey
import dev.bento.background.OpenTarget
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NavigatorTest {
    @Test
    fun `back from a non-start tab goes to Fotos, then exits`() {
        val nav = Navigator()
        nav.selectTab(TopLevel.FILES)
        assertEquals(listOf(Route.Photos, Route.Files()), nav.backStack.toList())
        assertTrue(nav.back())
        assertEquals(TopLevel.PHOTOS, nav.currentTopLevel)
        assertFalse("back at Fotos leaves the app", nav.back())
    }

    @Test
    fun `switching tabs keeps one entry per tab`() {
        val nav = Navigator()
        nav.selectTab(TopLevel.FILES)
        nav.navigate(Route.Viewer("a1"))
        nav.selectTab(TopLevel.COLLECTIONS)
        assertEquals(listOf(Route.Photos, Route.Collections), nav.backStack.toList())
    }

    @Test
    fun `reselecting the current tab pops to its root`() {
        val nav = Navigator()
        nav.navigate(Route.Viewer("a1"))
        nav.navigate(Route.Album("b"))
        assertTrue(nav.selectTab(TopLevel.PHOTOS))
        assertEquals(listOf(Route.Photos), nav.backStack.toList())
    }

    @Test
    fun `nested folders are not top level`() {
        val nav = Navigator()
        nav.selectTab(TopLevel.FILES)
        nav.navigate(Route.Files("f1"))
        assertEquals(Route.Files("f1"), nav.current)
        assertEquals(TopLevel.FILES, nav.currentTopLevel)
    }

    @Test
    fun `a root location from search stacks on top instead of switching tabs`() {
        val nav = Navigator()
        nav.navigate(Route.Search())
        nav.navigate(Route.Files(null, revealId = "a1"))
        assertEquals(Route.Files(null, "a1"), nav.current)
        assertTrue(nav.back())
        assertEquals(Route.Search(), nav.current)
    }

    @Test
    fun `changing the space drops the screens of the one before and keeps the tab`() {
        val nav = Navigator()
        nav.showSpace("personal")
        nav.selectTab(TopLevel.FILES)
        nav.navigate(Route.Files("f1"))
        nav.navigate(Route.Viewer("a1"))
        nav.showSpace("personal")
        assertEquals("the same space changes nothing", 4, nav.backStack.size)
        nav.showSpace("space_family")
        assertEquals(listOf(Route.Photos, Route.Files()), nav.backStack.toList())
    }

    @Test
    fun `a hit in another space keeps the search below`() {
        val nav = Navigator()
        nav.showSpace("personal")
        val search = Route.Search("playa")
        nav.navigate(Route.Album("b"))
        nav.navigate(search)
        nav.showSpace("space_family", keep = search)
        nav.navigate(Route.Viewer("a1"))
        assertEquals(listOf(Route.Photos, search, Route.Viewer("a1")), nav.backStack.toList())
    }

    @Test
    fun `a hit whose space cannot be opened changes nothing`() {
        val nav = Navigator()
        nav.showSpace("personal")
        val search = Route.Search("playa")
        nav.navigate(Route.Album("b"))
        nav.navigate(search)
        assertFalse(nav.enterSpace("personal", "space_old", search) { false })
        assertEquals(listOf(Route.Photos, Route.Album("b"), search), nav.backStack.toList())
        assertTrue("already there", nav.enterSpace("personal", "personal", search) { error("nothing to select") })
        assertTrue(nav.enterSpace("personal", "space_family", search) { true })
        assertEquals(listOf(Route.Photos, search), nav.backStack.toList())
    }

    @Test
    fun `an invitation is pending until it is answered`() {
        val nav = Navigator(listOf(Route.Onboarding))
        var answered = 0
        nav.onInvitationAnswered = { answered++ }
        val invitation = Route.SpaceInvitation("bento://invite?v=1&d=AAAA")
        nav.navigate(invitation)
        nav.back()
        assertEquals("it waits for first run to end", invitation, nav.pendingInvitation)
        assertEquals(0, answered)
        nav.finishSetup()
        nav.back()
        assertNull(nav.pendingInvitation)
        assertEquals(1, answered)
        nav.navigate(invitation)
        nav.forgetInvitation()
        assertEquals(2, answered)
    }

    @Test
    fun `an invitation opened during first run comes back when it ends`() {
        val nav = Navigator(listOf(Route.Onboarding))
        val invitation = Route.SpaceInvitation("bento://invite?v=1&d=AAAA")
        nav.navigate(invitation)
        assertTrue(nav.inSetup)
        nav.back()
        assertEquals(Route.Onboarding, nav.current)
        nav.finishSetup()
        assertEquals(listOf(Route.Photos, invitation), nav.backStack.toList())
    }

    @Test
    fun `a link pasted during first run comes back when it ends`() {
        val nav = Navigator(listOf(Route.Onboarding))
        nav.navigate(Route.SpaceInvitation(null))
        nav.replaceInvitation("bento://invite?v=1&d=AAAA")
        val pasted = Route.SpaceInvitation("bento://invite?v=1&d=AAAA")
        assertEquals(listOf(Route.Onboarding, pasted), nav.backStack.toList())
        nav.back()
        nav.finishSetup()
        assertEquals(listOf(Route.Photos, pasted), nav.backStack.toList())
        nav.forgetInvitation()
        nav.replaceInvitation("bento://invite?v=1&d=BBBB")
        assertNull("there is no page to paste it in", nav.pendingInvitation)
    }

    @Test
    fun `an invitation that was declined does not come back`() {
        val nav = Navigator(listOf(Route.Onboarding))
        nav.navigate(Route.SpaceInvitation("bento://invite?v=1&d=AAAA"))
        nav.forgetInvitation()
        assertEquals(listOf<Route>(Route.Onboarding), nav.backStack.toList())
        nav.finishSetup()
        assertEquals(listOf<Route>(Route.Photos), nav.backStack.toList())
    }

    @Test
    fun `a second invitation replaces the first and never prints its link`() {
        val nav = Navigator()
        nav.navigate(Route.SpaceInvitation("bento://invite?v=1&d=AAAA"))
        nav.navigate(Route.SpaceInvitation("bento://invite?v=1&d=BBBB"))
        assertEquals(2, nav.backStack.size)
        assertFalse("BBBB" in nav.current.toString())
    }

    @Test
    fun `Mi espacio keeps the original entry keys`() {
        assertEquals("Photos", spaceEntryKey("personal", "Photos"))
        assertEquals("space_a:Photos", spaceEntryKey("space_a", "Photos"))
    }
}

class DeepLinksTest {
    @Test
    fun `custom scheme and verified app links carry the code`() {
        assertEquals(Route.Join("ABCD-EFGH"), DeepLinks.parse("bento://join?v=1&c=abcd-efgh", "bento.example"))
        assertEquals(
            Route.Join("ABCD-EFGH"),
            DeepLinks.parse("https://bento.example/join#v=1&c=ABCD-EFGH", "bento.example")
        )
    }

    @Test
    fun `unknown versions and bad codes open the join screen empty`() {
        assertEquals(Route.Join(null), DeepLinks.parse("bento://join?v=2&c=ABCD", null))
        assertEquals(Route.Join(null), DeepLinks.parse("bento://join?v=1&c=%3Cscript%3E", null))
    }

    @Test
    fun `other hosts and paths are ignored`() {
        assertNull(DeepLinks.parse("https://evil.example/join#v=1&c=ABCD", "bento.example"))
        assertNull(DeepLinks.parse("https://bento.example/other#v=1&c=ABCD", "bento.example"))
        assertNull(DeepLinks.parse("https://bento.example/join#v=1&c=ABCD", null))
        assertNull(DeepLinks.parse("bento://recovery?c=ABCD", null))
        assertNull(DeepLinks.parse(null, null))
    }

    @Test
    fun `the site's trailing-slash join path is a join link too`() {
        assertEquals(
            Route.Join("ABCD-EFGH"),
            DeepLinks.parse("https://bento.example/join/#v=1&c=ABCD-EFGH", "bento.example")
        )
        assertEquals(Route.Join(null), DeepLinks.parse("https://bento.example/join/", "bento.example"))
        assertNull(DeepLinks.parse("https://bento.example/join/other#v=1&c=ABCD", "bento.example"))
    }

    @Test
    fun `SEC-05 malformed escapes and oversize links never throw`() {
        // Malformed escapes: rejected (null), never an exception out of onCreate/onNewIntent.
        assertNull(DeepLinks.parse("bento://join?v=1&c=%zz", null))
        assertNull(DeepLinks.parse("bento://join?v=1&c=%", null))
        assertNull(DeepLinks.parse("bento://join?v=%E0%A4%A&c=ABCD", null))
        assertNull(DeepLinks.parse("https://bento.example/join#v=1&c=%zz%", "bento.example"))
        assertEquals(Route.Join(null), DeepLinks.parse("bento://join?v=1&c=%FF%FE", null)) // valid escape, not UTF-8
        assertNull(DeepLinks.parse("bento://join?v=1&c=ABCD&pad=" + "A".repeat(DeepLinks.MAX_LINK_LENGTH), null))
        assertEquals(Route.Join(null), DeepLinks.parse("bento://join?" + "a=1&".repeat(400) + "v=1&c=ABCD", null))
        assertNull(DeepLinks.parse("bento://join?v=1&c=AB CD", null)) // not a URI
        assertNull(DeepLinks.parse("\u0000bento://join", null))
    }

    private val data = "eyJ2IjoxfQ".repeat(20)

    @Test
    fun `invitations are handed over as they came`() {
        val links = listOf(
            "bento://invite?v=1&d=$data",
            "https://bento.example/invite#v=1&d=$data",
            "https://bento.example/invite/#v=1&d=$data",
            "https://bento.example/en/invite#v=1&d=$data"
        )
        links.forEach { assertEquals(Route.SpaceInvitation(it), DeepLinks.parse(it, "bento.example")) }
    }

    @Test
    fun `an invitation longer than a pairing link is read up to the engine's limit`() {
        val long = "bento://invite?v=1&d=" + "A".repeat(4_000)
        assertEquals(Route.SpaceInvitation(long), DeepLinks.parse(long, null))
        assertNull(DeepLinks.parse("bento://invite?v=1&d=" + "A".repeat(DeepLinks.MAX_INVITATION_LENGTH), null))
    }

    @Test
    fun `malformed invitations open the screen without a link`() {
        val empty = Route.SpaceInvitation(null)
        assertEquals(empty, DeepLinks.parse("bento://invite?v=2&d=$data", null))
        assertEquals(empty, DeepLinks.parse("bento://invite?v=1&d=%3Cscript%3E", null))
        assertEquals(empty, DeepLinks.parse("bento://invite", null))
        assertNull(DeepLinks.parse("https://evil.example/invite#v=1&d=$data", "bento.example"))
        assertNull(DeepLinks.parse("https://bento.example/invite/other#v=1&d=$data", "bento.example"))
        assertNull(DeepLinks.parse("https://bento.example/invite#v=1&d=$data", null))
    }

    @Test
    fun `news of a space open Fotos`() {
        assertEquals(Route.Photos, routeFor(OpenTarget.SpaceNews("space_family")))
    }
}
