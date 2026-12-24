package dev.bento.app.navigation

import androidx.compose.runtime.Composable
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.navigation3.runtime.NavEntry
import dev.bento.data.SpaceRef
import dev.bento.feature.spaces.InvitationActions
import dev.bento.feature.spaces.InvitationSetup
import dev.bento.feature.spaces.SpaceCreateScreen
import dev.bento.feature.spaces.SpaceInvitationScreen
import dev.bento.feature.spaces.SpacesNavigation
import dev.bento.feature.spaces.SpacesViewModel

/** Navigation glue for shared spaces: `feature/spaces` exposes callbacks, the shell decides where they lead. */
internal fun spacesNavigation(navigator: Navigator) = SpacesNavigation(
    create = { navigator.navigate(Route.SpaceCreate) },
    people = { navigator.navigate(Route.SpacePeople(it)) },
    invite = { navigator.navigate(Route.SpaceInvite(it)) },
    admit = { navigator.navigate(Route.SpaceAdmit(it)) },
    library = { spaceId, folderId, files ->
        // The space was switched just before: first drop what belongs to the other one.
        navigator.showSpace(spaceId)
        navigator.navigate(if (files || folderId != null) Route.Files(folderId) else Route.Photos)
    },
    file = { assetId, folderId -> navigator.navigate(Route.Files(folderId, revealId = assetId)) },
    activity = { navigator.navigate(Route.Activity) }
)

/** A new space: switch to it and open Invitar. */
@Composable
internal fun SpaceCreateDestination(navigator: Navigator) {
    val spaces = hiltViewModel<SpacesViewModel>()
    SpaceCreateScreen(
        onBack = { navigator.back() },
        onCreated = { spaceId ->
            navigator.back()
            if (spaces.select(spaceId)) navigator.showSpace(spaceId)
            navigator.navigate(Route.SpaceInvite(spaceId))
        }
    )
}

@Composable
internal fun SpaceInvitationDestination(navigator: Navigator, key: Route.SpaceInvitation) {
    val spaces = hiltViewModel<SpacesViewModel>()
    SpaceInvitationScreen(
        link = key.link,
        inSetup = navigator.inSetup,
        actions = InvitationActions(
            onContinueSetup = { navigator.back() },
            onDecline = { navigator.forgetInvitation() },
            onSetUp = { navigator.navigate(it.route) },
            onOpenSpace = { spaceId ->
                navigator.forgetInvitation()
                if (spaces.select(spaceId)) navigator.showSpace(spaceId)
            },
            onSpaces = { navigator.navigate(Route.SpacesSettings) },
            onLink = { navigator.replaceInvitation(it) }
        )
    )
}

/** The invitation stays below: it is there again once this is done. */
private val InvitationSetup.route: Route
    get() = when (this) {
        InvitationSetup.Connect -> Route.Onboarding
        InvitationSetup.Reconnect -> Route.Reconnect
        InvitationSetup.Unlock -> Route.Join(choose = true)
    }

/**
 * Switches to [spaceId] before opening one of its items from [from] (Buscar in every space), which stays below. False
 * when the space cannot be opened: the item must not open either, it would be asked for in the wrong space.
 */
internal fun Navigator.enterSpace(spaces: SpacesViewModel, spaceId: String, from: Route): Boolean =
    enterSpace(spaces.current.value.id, spaceId, from, spaces::select)

internal fun Navigator.enterSpace(
    current: String,
    spaceId: String,
    from: Route,
    select: (String) -> Boolean
): Boolean {
    if (spaceId == current) return true
    if (!select(spaceId)) return false
    showSpace(spaceId, keep = from)
    return true
}

/** The key that keeps a tab's state, scroll and ViewModel apart per space. Mi espacio keeps the original one. */
internal fun spaceEntryKey(spaceId: String, contentKey: Any): Any =
    if (spaceId == SpaceRef.PERSONAL_ID) contentKey else "$spaceId:$contentKey"

/** Rebuilds the tab roots when the space changes; every other entry belongs to one space or to none. */
internal fun NavEntry<Route>.inSpace(route: Route, spaceId: String): NavEntry<Route> {
    if (spaceId == SpaceRef.PERSONAL_ID || TopLevel.of(route) == null) return this
    return NavEntry(key = route, contentKey = spaceEntryKey(spaceId, contentKey), metadata = metadata) { Content() }
}
