package dev.bento.app.navigation

import android.content.Intent
import dev.bento.background.OpenTarget
import dev.bento.background.OpenTargets

/** The pairing or invitation link an intent carries. Links come from any app or page: a bad one is null (SEC-05). */
internal fun linkOf(intent: Intent?, siteHost: String?): Route? {
    if (intent?.action != Intent.ACTION_VIEW) return null
    return runCatching { DeepLinks.parse(intent.dataString, siteHost) }.getOrNull()
}

/**
 * The link to open when the app starts from nothing. Recents starts it again with the intent of the first time, so an
 * invitation from there was already seen: only a new tap on its link opens it.
 */
internal fun launchLinkOf(intent: Intent?, siteHost: String?): Route? {
    val route = linkOf(intent, siteHost)
    return route.takeUnless { intent.isFromRecents && it is Route.SpaceInvitation }
}

/** Like [launchLinkOf], for a notification or a shortcut: coming back from Recents does not tap it again. */
internal fun launchTargetOf(intent: Intent?): OpenTarget? = OpenTargets.from(intent).takeUnless { intent.isFromRecents }

private val Intent?.isFromRecents: Boolean
    get() = (this?.flags ?: 0) and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
