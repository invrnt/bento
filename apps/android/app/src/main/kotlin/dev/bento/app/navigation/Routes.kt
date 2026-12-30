package dev.bento.app.navigation

import androidx.compose.ui.graphics.vector.ImageVector
import androidx.navigation3.runtime.NavKey
import dev.bento.designsystem.generated.BentoNavIcons
import dev.bento.strings.R as StringsR
import kotlinx.serialization.Serializable

/**
 * Every navigation destination (Navigation 3 keys, saved across process death). Feature agents add their
 * keys here and register the screen in [BentoNavGraph] — one line each (docs/design/android.md).
 */
sealed interface Route : NavKey {
    // Top-level (navigation bar / rail): product/android.md §3.
    @Serializable data object Photos : Route

    /** [revealId]: an item of the folder to select and scroll to ("Abrir ubicación" from Buscar). */
    @Serializable data class Files(val folderId: String? = null, val revealId: String? = null) : Route

    @Serializable data object Collections : Route

    // Full-screen destinations.

    /** Buscar; [folderId]/[folderName] scope it to a folder (`Buscar en esta carpeta`). */
    @Serializable data class Search(
        val query: String = "",
        val folderId: String? = null,
        val folderName: String? = null
    ) : Route

    /** In-app reader for PDFs and text files (feature/files). */
    @Serializable data class Document(val assetId: String) : Route

    /**
     * Visor. [position] is the item's position in its source (the timeline when [session] is null); [session] is a
     * grid's `ViewerSessions` token (favorites, videos, album). From elsewhere, just the asset.
     */
    @Serializable data class Viewer(val assetId: String, val position: Int = -1, val session: String? = null) : Route

    @Serializable data class Album(val albumId: String) : Route

    /** Library picker: a new album (null) or `Añadir fotos` to [albumId]. */
    @Serializable data class AlbumPicker(val albumId: String? = null, val albumTitle: String? = null) : Route

    @Serializable data object Favorites : Route

    @Serializable data object People : Route

    @Serializable data class Person(val personId: String) : Route

    @Serializable data object Videos : Route

    @Serializable data object Documents : Route

    /** Capturas: screenshots (`filter=screenshots`). */
    @Serializable data object Screenshots : Route

    /** Importado de Telegram, then its chat picker and one chat's media. */
    @Serializable data object TelegramImports : Route

    @Serializable data object TelegramChats : Route

    @Serializable data class TelegramChat(val chatId: Long, val title: String) : Route

    /** Cuenta y actividad, the full-screen form of the sheet the avatar opens. */
    @Serializable data object Account : Route

    @Serializable data object Trash : Route

    @Serializable data object Activity : Route

    /** Ajustes; [section] opens one section (`SettingsSection` name, e.g. `Backup` from the Quick Settings tile). */
    @Serializable data class Settings(val section: String? = null) : Route

    @Serializable data object Devices : Route

    /** First run (Bienvenida → Telegram → nube → respaldo → avisos → kit → Listo). */
    @Serializable data object Onboarding : Route

    /** "Activar respaldo" from a library with no cloud yet: Telegram sign-in → nube → back to Fotos. */
    @Serializable data object ActivateBackup : Route

    /**
     * Join by pairing code (from `bento://join` / App Links, typed or scanned). [choose] starts at the join choice
     * (signed in, the account has a cloud: ask other devices or use the recovery kit). Never holds secrets beyond the
     * short-lived pairing code the link already carried.
     */
    @Serializable data class Join(val code: String? = null, val choose: Boolean = false) : Route

    /** Kit de recuperación (Ajustes › Cuenta y nube): status, generate a new code, verify. */
    @Serializable data object Recovery : Route

    /** Ajustes › Dispositivos › Añadir dispositivo: this phone as pairing host (QR, code, countdown, share link). */
    @Serializable data object AddDevice : Route

    /** Review of a Sync-channel join request ("Un dispositivo nuevo quiere unirse"). */
    @Serializable data class PairingRequest(val requestId: String) : Route

    /** New-device review ("Se añadió «X» a tu nube"), e.g. from the `Dispositivos` notification. */
    @Serializable data class DeviceReview(val deviceId: String) : Route

    /** This phone was removed from the cloud: read-only library, `Volver a unirme`. */
    @Serializable data object DeviceRemoved : Route

    /** The Telegram session of this phone was closed: reconnect, the library stays visible behind. */
    @Serializable data object Reconnect : Route

    /** Phone-backup setup (feature/settings); onboarding hands off here and continues on return. */
    @Serializable data object BackupSetup : Route

    // Shared spaces (feature/spaces, SpacesDestinations.kt). None is reachable while they are off.

    /** `Crear un espacio compartido…`. */
    @Serializable data object SpaceCreate : Route

    /** Personas y ajustes of a shared space. */
    @Serializable data class SpacePeople(val spaceId: String) : Route

    @Serializable data class SpaceInvite(val spaceId: String) : Route

    /** A request to let somebody in; without [inviteId], every request of the space. */
    @Serializable data class SpaceAdmit(val spaceId: String, val inviteId: String? = null) : Route

    /**
     * What an invitation link opens (`bento://invite` / App Links); null when the link is malformed. It only shows the
     * invitation: joining is always the person's tap. The link carries the invitation's secret, so [toString], which
     * ends up in saved state keys and could reach a log, leaves it out.
     */
    @Serializable data class SpaceInvitation(val link: String?) : Route {
        override fun toString(): String = "SpaceInvitation(${link.hashCode()})"
    }

    /** Ajustes › Espacios. */
    @Serializable data object SpacesSettings : Route
}

/** The three tabs, in order; [Route.Photos] is the start destination. */
enum class TopLevel(val route: Route, val labelRes: Int, val icon: ImageVector) {
    PHOTOS(Route.Photos, StringsR.string.shell_nav_photos, BentoNavIcons.Images),
    FILES(Route.Files(), StringsR.string.shell_nav_files, BentoNavIcons.FolderClosed),
    COLLECTIONS(Route.Collections, StringsR.string.shell_nav_collections, BentoNavIcons.SquareLibrary)
    ;

    companion object {
        fun of(route: Route): TopLevel? = entries.firstOrNull {
            it.route::class == route::class &&
                (route !is Route.Files || (route.folderId == null && route.revealId == null))
        }
    }
}
