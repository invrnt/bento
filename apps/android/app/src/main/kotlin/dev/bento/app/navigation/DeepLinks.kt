package dev.bento.app.navigation

import java.net.URI
import java.net.URLDecoder

/**
 * Parses pairing links (android-runtime.md §9): `bento://join?v=1&c=<code>` and the verified App Link
 * `https://<site>/join#v=1&c=<code>` (also `/join/`). Unknown versions or malformed codes open the join screen
 * empty. Links are untrusted input from any app or web page (SEC-05, SEC-10): parsing never throws, oversize
 * links are ignored, and a code only prefills the join screen (it never joins by itself).
 *
 * Invitations to a shared space work the same: `bento://invite?v=1&d=<data>` and `https://<site>/invite#v=1&d=<data>`
 * (also `/invite/` and the site's English page). A well-formed one is handed over as it came, because the engine reads
 * it; anything else opens the invitation screen without a link. Opening one never asks to join.
 */
object DeepLinks {
    /** Far above a real link (~60 characters); longer input is not parsed at all. */
    const val MAX_LINK_LENGTH = 2_048

    /** An invitation carries keys and names; the engine reads up to 8 KiB. */
    const val MAX_INVITATION_LENGTH = 8_192
    private const val MAX_PARAMS = 16
    private val code = Regex("^[0-9A-Za-z-]{4,64}$")
    private val invitation = Regex("^[0-9A-Za-z_-]{16,8000}$")
    private val joinPaths = setOf("/join", "/join/")
    private val invitePaths = setOf("/invite", "/invite/", "/en/invite", "/en/invite/")

    fun parse(link: String?, siteHost: String?): Route? {
        if (link.isNullOrBlank() || link.length > MAX_INVITATION_LENGTH) return null
        val uri = runCatching { URI(link) }.getOrNull() ?: return null
        return parseInvitation(link, uri, siteHost) ?: parseJoin(link, uri, siteHost)
    }

    private fun parseInvitation(link: String, uri: URI, siteHost: String?): Route.SpaceInvitation? {
        val params = parseParams(uri, "invite", invitePaths, siteHost) ?: return null
        val valid = params["v"] == "1" && params["d"]?.matches(invitation) == true
        return Route.SpaceInvitation(link.takeIf { valid })
    }

    private fun parseJoin(link: String, uri: URI, siteHost: String?): Route.Join? {
        if (link.length > MAX_LINK_LENGTH) return null
        val params = parseParams(uri, "join", joinPaths, siteHost) ?: return null
        val value = params["c"]?.takeIf { params["v"] == "1" && code.matches(it) }
        return Route.Join(value?.uppercase())
    }

    /** The parameters of `bento://<host>?…` or `https://<site><path>#…`; null when [uri] is neither. */
    private fun parseParams(
        uri: URI,
        host: String,
        paths: Set<String>,
        siteHost: String?
    ): Map<String, String>? = when {
        uri.scheme == "bento" && uri.host == host -> parseParams(uri.rawQuery)

        uri.scheme == "https" && siteHost != null && uri.host.equals(siteHost, ignoreCase = true) &&
            uri.path in paths -> parseParams(uri.rawFragment)

        else -> null
    }

    /** `a=1&b=2` → map; a parameter whose `%` escape is malformed is dropped instead of throwing. */
    private fun parseParams(
        raw: String?
    ): Map<String, String> = raw.orEmpty().split('&').take(MAX_PARAMS).mapNotNull { part ->
        val index = part.indexOf('=')
        if (index <= 0) return@mapNotNull null
        val value =
            runCatching { URLDecoder.decode(part.substring(index + 1), "UTF-8") }.getOrNull() ?: return@mapNotNull null
        part.substring(0, index) to value
    }.toMap()
}
