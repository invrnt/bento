package dev.bento.app.navigation

import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.navigation3.runtime.EntryProviderScope
import androidx.navigation3.ui.LocalNavAnimatedContentScope
import androidx.navigation3.ui.NavDisplay
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.collections.AlbumRoute
import dev.bento.feature.collections.CollectionsNavigation
import dev.bento.feature.collections.CollectionsRoute
import dev.bento.feature.collections.DocumentsRoute
import dev.bento.feature.collections.FilteredRoute
import dev.bento.feature.collections.LibraryPickerRoute
import dev.bento.feature.collections.MediaFilter
import dev.bento.feature.collections.PeopleRoute
import dev.bento.feature.collections.PersonRoute
import dev.bento.feature.collections.TelegramChatsRoute
import dev.bento.feature.collections.TelegramImportsContent
import dev.bento.feature.collections.TelegramMediaRoute
import dev.bento.feature.collections.TrashRoute
import dev.bento.feature.devices.DeviceReviewScreen
import dev.bento.feature.files.DocumentScreen
import dev.bento.feature.pairing.HostPairingScreen
import dev.bento.feature.pairing.PairingRequestScreen
import dev.bento.feature.photos.PhotosNavigation
import dev.bento.feature.photos.PhotosRoute
import dev.bento.feature.recovery.RecoveryManageScreen
import dev.bento.feature.settings.BackupSetupScreen
import dev.bento.feature.settings.SettingsSection
import dev.bento.feature.spaces.SpaceAdmitScreen
import dev.bento.feature.spaces.SpaceInviteScreen
import dev.bento.feature.spaces.SpacePeopleScreen
import dev.bento.feature.spaces.SpacesSettingsScreen
import dev.bento.feature.viewer.ViewerArgs
import dev.bento.feature.viewer.ViewerNavigation
import dev.bento.feature.viewer.ViewerRoute
import dev.bento.strings.R as StringsR

/** Per-entry window-insets policy, read by the shell's insets decorator ([BentoApp]). Default: safe drawing. */
object EntryInsets {
    const val KEY = "bento.insets"
    const val TABS = "tabs"
    const val FULL_BLEED = "full-bleed"

    val Tabs: Map<String, Any> = mapOf(KEY to TABS)
    val FullBleed: Map<String, Any> = mapOf(KEY to FULL_BLEED)
}

/**
 * The viewer opens over the grid: the grid stays while the viewer's backdrop fades in and the tile's shared element
 * transforms (design-system/android.md §6). Pop and predictive back fade the backdrop out while the photo flies home.
 */
private val viewerMetadata: Map<String, Any> = EntryInsets.FullBleed +
    NavDisplay.transitionSpec { fadeIn(tween(220)) togetherWith ExitTransition.KeepUntilTransitionsFinished } +
    NavDisplay.popTransitionSpec { EnterTransition.None togetherWith fadeOut(tween(220)) } +
    NavDisplay.predictivePopTransitionSpec { EnterTransition.None togetherWith fadeOut(tween(220)) }

/**
 * Screen registration: one `entry<Route.X> { … }` line per destination; [Placeholder] marks a destination whose
 * feature screen is not wired yet.
 */
fun EntryProviderScope<Route>.bentoEntries(navigator: Navigator) {
    entry<Route.Photos>(metadata = EntryInsets.Tabs) {
        PhotosRoute(photosNavigation(navigator), LocalNavAnimatedContentScope.current, avatar = {
            AccountAvatarFor(navigator)
        })
    }
    entry<Route.Files>(metadata = EntryInsets.Tabs) { key -> FilesDestination(navigator, key) }
    entry<Route.Collections>(metadata = EntryInsets.Tabs) { CollectionsRoute(collectionsNavigation(navigator)) }
    entry<Route.Search> { key -> SearchDestination(navigator, key) }
    entry<Route.Document> { key -> DocumentScreen(key.assetId, onBack = { navigator.back() }) }
    entry<Route.Viewer>(metadata = viewerMetadata) { key ->
        ViewerRoute(
            ViewerArgs(key.assetId, key.position, key.session),
            viewerNavigation(navigator),
            LocalNavAnimatedContentScope.current
        )
    }
    entry<Route.Album> { key -> AlbumRoute(key.albumId, collectionsNavigation(navigator)) }
    entry<Route.AlbumPicker> { key ->
        LibraryPickerRoute(key.albumId, key.albumTitle, collectionsNavigation(navigator)) { navigator.back() }
    }
    entry<Route.People> { PeopleRoute(collectionsNavigation(navigator)) }
    entry<Route.Person> { key -> PersonRoute(key.personId, collectionsNavigation(navigator)) }
    entry<Route.Favorites> { FilteredRoute(MediaFilter.Favorites, collectionsNavigation(navigator)) }
    entry<Route.Videos> { FilteredRoute(MediaFilter.Videos, collectionsNavigation(navigator)) }
    entry<Route.Documents> { DocumentsRoute(collectionsNavigation(navigator)) }
    entry<Route.Screenshots> { FilteredRoute(MediaFilter.Screenshots, collectionsNavigation(navigator)) }
    entry<Route.TelegramImports> {
        TelegramImportsContent(onBack = { navigator.back() }, onImport = { navigator.navigate(Route.TelegramChats) })
    }
    entry<Route.TelegramChats> { TelegramChatsRoute(collectionsNavigation(navigator)) }
    entry<Route.TelegramChat> { key ->
        TelegramMediaRoute(key.chatId, key.title, collectionsNavigation(navigator)) {
            navigator.back()
            navigator.back()
        }
    }
    entry<Route.Trash> { TrashRoute(collectionsNavigation(navigator)) }
    // Cuenta y actividad, Ajustes and the phone-backup setup: wrappers in SettingsDestinations.kt.
    // Route.Account is the full-screen form of the sheet the AccountAvatar opens.
    entry<Route.Account> { ActivityDestination(navigator) }
    entry<Route.Activity> { ActivityDestination(navigator) }
    entry<Route.Settings> { key -> SettingsDestination(navigator, key) }
    entry<Route.BackupSetup> { BackupSetupScreen(onDone = { navigator.back() }) }
    // Onboarding, pairing, recovery and devices: wrappers in TrustDestinations.kt.
    entry<Route.Onboarding> { OnboardingDestination(navigator, reconnect = false) }
    entry<Route.Reconnect> { OnboardingDestination(navigator, reconnect = true) }
    entry<Route.ActivateBackup> { OnboardingDestination(navigator, reconnect = false, activateBackup = true) }
    entry<Route.Join> { key -> JoinDestination(navigator, key) }
    entry<Route.Recovery> { RecoveryManageScreen(onBack = { navigator.back() }) }
    entry<Route.Devices> { DevicesDestination(navigator) }
    entry<Route.AddDevice> { HostPairingScreen(onClose = { navigator.back() }) }
    entry<Route.PairingRequest> { key -> PairingRequestScreen(key.requestId, onClose = { navigator.back() }) }
    entry<Route.DeviceReview> { key ->
        DeviceReviewScreen(key.deviceId, onClose = { navigator.back() }, recoveryKit = recoveryKitSlot)
    }
    entry<Route.DeviceRemoved> { DeviceRemovedDestination(navigator) }
    // Shared spaces: wrappers in SpacesDestinations.kt.
    entry<Route.SpaceCreate> { SpaceCreateDestination(navigator) }
    entry<Route.SpacePeople> { key ->
        SpacePeopleScreen(key.spaceId, spacesNavigation(navigator), onBack = { navigator.back() })
    }
    entry<Route.SpaceInvite> { key -> SpaceInviteScreen(key.spaceId, onBack = { navigator.back() }) }
    entry<Route.SpaceAdmit> { key -> SpaceAdmitScreen(key.spaceId, key.inviteId, onBack = { navigator.back() }) }
    entry<Route.SpaceInvitation> { key -> SpaceInvitationDestination(navigator, key) }
    entry<Route.SpacesSettings> { SpacesSettingsScreen(spacesNavigation(navigator), onBack = { navigator.back() }) }
}

private fun photosNavigation(navigator: Navigator) = PhotosNavigation(
    openViewer = { id, position -> navigator.navigate(Route.Viewer(id, position)) },
    openSearch = { navigator.navigate(Route.Search()) },
    openAccount = { navigator.navigate(Route.Account) },
    openBackupSettings = { navigator.navigate(Route.Settings(SettingsSection.Backup.name)) },
    openRecoveryKit = { navigator.navigate(Route.Recovery) },
    reconnect = { navigator.navigate(Route.Onboarding) },
    activateBackup = { navigator.navigate(Route.ActivateBackup) }
)

private fun viewerNavigation(navigator: Navigator) = ViewerNavigation(
    back = { navigator.back() },
    openFolder = { navigator.navigate(Route.Files(it)) },
    openActivity = { navigator.navigate(Route.Activity) },
    openPerson = { navigator.navigate(Route.Person(it)) }
)

private fun collectionsNavigation(navigator: Navigator) = CollectionsNavigation(
    back = { navigator.back() },
    openSearch = { navigator.navigate(Route.Search()) },
    openAccount = { navigator.navigate(Route.Account) },
    openAlbum = { navigator.navigate(Route.Album(it)) },
    newAlbum = { navigator.navigate(Route.AlbumPicker()) },
    addToAlbum = { navigator.navigate(Route.AlbumPicker(albumId = it)) },
    openFavorites = { navigator.navigate(Route.Favorites) },
    openVideos = { navigator.navigate(Route.Videos) },
    openDocuments = { navigator.navigate(Route.Documents) },
    openScreenshots = { navigator.navigate(Route.Screenshots) },
    openTelegram = { navigator.navigate(Route.TelegramImports) },
    openTelegramChats = { navigator.navigate(Route.TelegramChats) },
    openTelegramChat = { id, title -> navigator.navigate(Route.TelegramChat(id, title)) },
    openTrash = { navigator.navigate(Route.Trash) },
    openViewer = { id, position, session -> navigator.navigate(Route.Viewer(id, position, session)) },
    openPeople = { navigator.navigate(Route.People) },
    openPerson = { navigator.navigate(Route.Person(it)) }
)

/** Every route as a placeholder (shell screenshots and navigation tests run without Hilt). */
fun EntryProviderScope<Route>.shellPreviewEntries() {
    entry<Route.Photos>(metadata = EntryInsets.Tabs) { Placeholder("Fotos") }
    entry<Route.Files>(metadata = EntryInsets.Tabs) { Placeholder("Archivos") }
    entry<Route.Collections>(metadata = EntryInsets.Tabs) { Placeholder("Colecciones") }
}

/** Stand-in for a destination whose feature screen is not wired yet; [name] is a developer label. */
@Composable
fun Placeholder(name: String) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Text(
            text = stringResource(StringsR.string.shell_placeholder_destination, name),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.sectionTitle,
            modifier = Modifier.semantics { heading() }
        )
    }
}
