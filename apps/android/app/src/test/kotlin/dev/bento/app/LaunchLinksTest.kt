package dev.bento.app

import android.content.Intent
import android.net.Uri
import dev.bento.app.navigation.Route
import dev.bento.app.navigation.launchLinkOf
import dev.bento.app.navigation.launchTargetOf
import dev.bento.app.navigation.linkOf
import dev.bento.background.OpenTarget
import dev.bento.background.OpenTargets
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class LaunchLinksTest {
    private val invitation = "https://bento.example/invite#v=1&d=" + "A".repeat(40)

    private fun view(link: String, flags: Int = 0) = Intent(Intent.ACTION_VIEW, Uri.parse(link)).addFlags(flags)

    @Test
    fun `a link opens its screen`() {
        assertEquals(Route.SpaceInvitation(invitation), launchLinkOf(view(invitation), "bento.example"))
        assertEquals(Route.Join("ABCD"), launchLinkOf(view("bento://join?v=1&c=ABCD"), null))
        assertNull(launchLinkOf(Intent(Intent.ACTION_MAIN), "bento.example"))
        assertNull(launchLinkOf(null, "bento.example"))
    }

    @Test
    fun `an invitation does not come back from Recents`() {
        val again = view(invitation, Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
        assertNull(launchLinkOf(again, "bento.example"))
        assertEquals("one still open is read again", Route.SpaceInvitation(invitation), linkOf(again, "bento.example"))
    }

    @Test
    fun `a notification is not tapped again from Recents`() {
        val tap = OpenTargets.forward(Intent(Intent.ACTION_MAIN), OpenTarget.SpaceNews("space_family"))
        assertEquals(OpenTarget.SpaceNews("space_family"), launchTargetOf(tap))
        assertNull(launchTargetOf(tap.addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)))
        assertNull(launchTargetOf(null))
    }
}
