package dev.bento.background

import android.content.Intent
import java.security.MessageDigest
import java.security.SecureRandom

/**
 * Where a notification, the Quick Settings tile or a launcher shortcut opens the app (product/android.md §7-§8).
 * Encoded as one intent extra so MainActivity maps it to a navigation route; pure and JVM tested.
 */
sealed interface OpenTarget {
    data object Activity : OpenTarget

    data object Backup : OpenTarget

    data object Storage : OpenTarget

    data object Recovery : OpenTarget

    data object Reconnect : OpenTarget

    data object Devices : OpenTarget

    data object DeviceRemoved : OpenTarget

    data object Search : OpenTarget

    data object AddDevice : OpenTarget

    /** Ajustes › Espacios, which marks the space: the engine does not say which one a notice is about. */
    data object Spaces : OpenTarget

    data class PairingRequest(val requestId: String) : OpenTarget

    data class DeviceReview(val deviceId: String) : OpenTarget

    /** Fotos of a shared space, where its news are. */
    data class SpaceNews(val spaceId: String) : OpenTarget
}

object OpenTargets {
    const val EXTRA = "dev.bento.open"

    /** Extra carrying the per-process secret; never leaves the app (explicit intents to MainActivity only). */
    const val EXTRA_TOKEN = "dev.bento.open.token"

    private const val TOKEN_BYTES = 32

    /** Launcher shortcut actions (res/xml/bento_shortcuts.xml): Buscar → MainActivity, Añadir → OpenTargetActivity. */
    const val ACTION_SEARCH = "dev.bento.action.SEARCH"
    const val ACTION_ADD_DEVICE = "dev.bento.action.ADD_DEVICE"

    /** Quick Settings tile long-press (Ajustes › Respaldo). */
    const val ACTION_QS_TILE_PREFERENCES = "android.service.quicksettings.action.QS_TILE_PREFERENCES"

    private val ID = Regex("^[A-Za-z0-9_.:-]{1,128}$")

    /** Targets that are only a word, by that word. */
    private val plain: Map<String, OpenTarget> = listOf<OpenTarget>(
        OpenTarget.Activity,
        OpenTarget.Backup,
        OpenTarget.Storage,
        OpenTarget.Recovery,
        OpenTarget.Reconnect,
        OpenTarget.Devices,
        OpenTarget.DeviceRemoved,
        OpenTarget.Search,
        OpenTarget.AddDevice,
        OpenTarget.Spaces
    ).associateBy { encode(it) }

    fun encode(target: OpenTarget): String = when (target) {
        OpenTarget.Activity -> "activity"
        OpenTarget.Backup -> "backup"
        OpenTarget.Storage -> "storage"
        OpenTarget.Recovery -> "recovery"
        OpenTarget.Reconnect -> "reconnect"
        OpenTarget.Devices -> "devices"
        OpenTarget.DeviceRemoved -> "device_removed"
        OpenTarget.Search -> "search"
        OpenTarget.AddDevice -> "add_device"
        OpenTarget.Spaces -> "spaces"
        is OpenTarget.PairingRequest -> "pairing_request:${target.requestId}"
        is OpenTarget.DeviceReview -> "device_review:${target.deviceId}"
        is OpenTarget.SpaceNews -> "space_news:${target.spaceId}"
    }

    /** Unknown or malformed values open nothing special (the app simply comes to the front). */
    fun decode(value: String?): OpenTarget? {
        if (value.isNullOrBlank()) return null
        val kind = value.substringBefore(':')
        val id = value.substringAfter(':', "").takeIf { ID.matches(it) }
        return when (kind) {
            "pairing_request" -> id?.let(OpenTarget::PairingRequest)
            "device_review" -> id?.let(OpenTarget::DeviceReview)
            "space_news" -> id?.let(OpenTarget::SpaceNews)
            else -> plain[kind]
        }
    }

    /**
     * What an intent asks to open. MainActivity is exported, so only the harmless public entry points (the Buscar
     * shortcut and the tile long-press, which open Search and Ajustes › Respaldo) are honored from anyone; the
     * [EXTRA] target and [ACTION_ADD_DEVICE] need [trusted]: they come from Bento itself (notifications and the Añadir
     * dispositivo shortcut go through the non-exported OpenTargetActivity, which forwards them with [EXTRA_TOKEN]).
     */
    fun from(action: String?, extra: String?, trusted: Boolean): OpenTarget? = when (action) {
        ACTION_SEARCH -> OpenTarget.Search
        ACTION_QS_TILE_PREFERENCES -> OpenTarget.Backup
        ACTION_ADD_DEVICE -> OpenTarget.AddDevice.takeIf { trusted }
        else -> if (trusted) decode(extra) else null
    }

    /** MainActivity (exported): Bento-only targets need this process's [EXTRA_TOKEN]. */
    fun from(intent: Intent?): OpenTarget? =
        intent?.let { from(it.action, it.getStringExtra(EXTRA), isTrusted(it.getStringExtra(EXTRA_TOKEN))) }

    /** The non-exported OpenTargetActivity: only Bento (its PendingIntents and static shortcuts) can start it. */
    fun fromBento(intent: Intent?): OpenTarget? =
        intent?.let { from(it.action, it.getStringExtra(EXTRA), trusted = true) }

    /** Marks [intent] (an explicit intent to MainActivity) as Bento's own request to open [target]. */
    fun forward(intent: Intent, target: OpenTarget): Intent =
        intent.putExtra(EXTRA, encode(target)).putExtra(EXTRA_TOKEN, processToken)

    /** Constant-time check against this process's token; a stale token (previous process) or none is untrusted. */
    fun isTrusted(token: String?, expected: String = processToken): Boolean =
        token != null && MessageDigest.isEqual(token.toByteArray(), expected.toByteArray())

    private val processToken: String by lazy {
        ByteArray(TOKEN_BYTES).also(SecureRandom()::nextBytes).joinToString("") { "%02x".format(it) }
    }
}
