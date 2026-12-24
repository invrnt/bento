package dev.bento.app.navigation

import android.content.Intent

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
    val fromRecents = (intent?.flags ?: 0) and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    return route.takeUnless { fromRecents && it is Route.SpaceInvitation }
}
