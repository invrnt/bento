package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.data.SpacesState
import dev.bento.strings.R as StringsR

/**
 * "Un espacio para compartir": name, color, `Crear espacio`. [onCreated] gets the new space's id, for the shell to
 * switch to it and open Invitar.
 */
@Composable
@Suppress("UnusedParameter")
fun SpaceCreateScreen(onBack: () -> Unit, onCreated: (spaceId: String) -> Unit, modifier: Modifier = Modifier) =
    SpacePlaceholder(stringResource(StringsR.string.spaces_create_title), onBack, modifier)

/** Personas: header, people, requests, invitations, `Avisarme de novedades`, leave or delete. */
@Composable
@Suppress("UnusedParameter")
fun SpacePeopleScreen(
    spaceId: String,
    navigation: SpacesNavigation,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) = SpacePlaceholder(stringResource(StringsR.string.spaces_people_title), onBack, modifier)

/** "Invita a alguien a Familia": QR, `Copiar enlace`, `Compartir…`. */
@Composable
fun SpaceInviteScreen(
    spaceId: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpacesViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val name = (state as? SpacesState.Ready)?.find(spaceId)?.name ?: stringResource(StringsR.string.spaces_unnamed)
    SpacePlaceholder(stringResource(StringsR.string.spaces_invite_title, name), onBack, modifier)
}

/** The admit card of a request; without [inviteId], every request of the space. */
@Composable
@Suppress("UnusedParameter")
fun SpaceAdmitScreen(spaceId: String, inviteId: String?, onBack: () -> Unit, modifier: Modifier = Modifier) =
    SpacePlaceholder(stringResource(StringsR.string.spaces_admit_title), onBack, modifier)
