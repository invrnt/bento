package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.SpaceValues
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.format.BentoFormat
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import dev.bento.trust.TrustDates

/** What Personas does; the view model asks before anything that cannot be undone. */
data class PeopleActions(
    val onRetry: () -> Unit = {},
    val onInvite: () -> Unit = {},
    val onAsk: (PeopleDialog) -> Unit = {},
    val onAskRepair: () -> Unit = {},
    val onUnverify: (SpaceMemberResponse) -> Unit = {},
    val onNotify: (Boolean) -> Unit = {},
    val onCopyLink: (String) -> Unit = {},
    val onDismissEnded: () -> Unit = {},
    val requests: RequestActions = RequestActions()
)

/** Personas: header, what is going on, requests, people, invitations, settings and the way out. */
@Composable
internal fun SpacePeopleContent(
    state: SpacePeopleState,
    actions: PeopleActions,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(stringResource(StringsR.string.spaces_people_title), onBack, modifier) {
    PeoplePhases(state, actions) { space ->
        val busyLeaving = space.leaving || space.deleting
        Header(space, onEdit = { actions.onAsk(PeopleDialog.Edit) }.takeIf { state.owner && !busyLeaving })
        SpaceStatus(space, state, actions)
        if (!busyLeaving) Requests(state, space.displayName(), actions)
        People(space, state, actions)
        if (!busyLeaving) {
            if (state.owner && state.invites.any { it.pending().isEmpty() }) Invitations(state, actions)
            SpaceSettings(space, state, actions)
            WayOut(space, state, actions)
        }
    }
}

/** The page of one space, or why there is nothing to show. Shared by Personas and Solicitudes. */
@Composable
internal fun PeoplePhases(
    state: SpacePeopleState,
    actions: PeopleActions,
    content: @Composable (SpaceResponse) -> Unit
) {
    val space = state.space
    when {
        state.phase == PeoplePhase.Finished -> Unit

        state.phase == PeoplePhase.Gone -> EmptyState(
            title = space?.endedText() ?: stringResource(
                StringsR.string.spaces_ended_other,
                stringResource(StringsR.string.spaces_unnamed)
            ),
            body = state.problem?.text(space?.displayName().orEmpty()).orEmpty(),
            icon = BentoIcons.Users,
            modifier = Modifier.fillMaxWidth().padding(16.dp)
        ) {
            BentoButton(
                stringResource(StringsR.string.spaces_ended_ok),
                actions.onDismissEnded,
                variant = BentoButtonVariant.Primary,
                loading = state.busy
            )
        }

        state.phase == PeoplePhase.Failed -> ErrorState(
            body = (state.problem ?: SpaceProblem("")).text(
                space?.displayName() ?: stringResource(StringsR.string.spaces_unnamed)
            ),
            modifier = Modifier.padding(16.dp),
            onRetry = actions.onRetry
        )

        space == null || state.phase == PeoplePhase.Loading ->
            LoadingState(label = stringResource(StringsR.string.spaces_people_loading))

        else -> content(space)
    }
}

@Composable
private fun Header(space: SpaceResponse, onEdit: (() -> Unit)?) {
    val resources = LocalContext.current.resources
    val people = pluralCountResource(StringsR.plurals.spaces_people, space.membersCount.toInt())
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        SpaceTile(space.label(), size = 56.dp)
        Column(Modifier.weight(1f)) {
            Text(
                space.displayName(),
                Modifier.semantics { heading() },
                color = BentoTheme.colors.ink,
                style = BentoTheme.typography.sectionTitle
            )
            Text(
                stringResource(
                    StringsR.string.spaces_people_usage,
                    people,
                    BentoFormat.bytes(resources, space.usage.bytes)
                ),
                color = BentoTheme.colors.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
        if (onEdit != null) {
            BentoIconButton(BentoIcons.PencilLine, stringResource(StringsR.string.spaces_edit), onEdit)
        }
    }
}

/** What the engine is still doing, or what is broken, before anything else on the page. */
@Composable
private fun SpaceStatus(space: SpaceResponse, state: SpacePeopleState, actions: PeopleActions) {
    val name = space.displayName()
    val modifier = Modifier.padding(horizontal = 16.dp)
    when {
        space.deleting -> Callout(
            modifier,
            CalloutTone.Info,
            title = stringResource(StringsR.string.spaces_deleting, name),
            body = stringResource(StringsR.string.spaces_deleting_body),
            announce = BentoAnnounce.Polite
        )

        // Something added since may hold it back: asking again tells what.
        space.leaving -> Callout(
            modifier,
            CalloutTone.Info,
            title = stringResource(StringsR.string.spaces_leaving, name),
            body = stringResource(StringsR.string.spaces_leaving_body),
            announce = BentoAnnounce.Polite
        ) {
            BentoButton(
                stringResource(StringsR.string.spaces_leaving_again),
                { actions.onAsk(PeopleDialog.Leave) },
                size = BentoButtonSize.Small,
                enabled = !state.busy
            )
        }

        space.repairing -> Callout(
            modifier,
            CalloutTone.Info,
            body = stringResource(StringsR.string.spaces_repairing),
            announce = BentoAnnounce.Polite
        )

        state.needsRepair -> Callout(
            modifier,
            CalloutTone.Danger,
            title = stringResource(StringsR.string.spaces_repair_needed, name),
            body = if (state.owner) {
                stringResource(StringsR.string.spaces_repair_hint, name)
            } else {
                stringResource(StringsR.string.spaces_repair_needed_member, organizerName(space.owner?.name))
            },
            action = if (state.owner) {
                {
                    BentoButton(
                        stringResource(StringsR.string.spaces_repair),
                        actions.onAskRepair,
                        size = BentoButtonSize.Small,
                        enabled = !state.busy
                    )
                }
            } else {
                null
            }
        )

        else -> space.error?.let { Callout(modifier, CalloutTone.Warning, body = SpaceProblem(it.code).text(name)) }
    }
}

@Composable
private fun Requests(state: SpacePeopleState, space: String, actions: PeopleActions) {
    val requests = state.requests
    if (requests.isEmpty()) return
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        GroupTitle(stringResource(StringsR.string.spaces_admit_title))
        requests.forEach { SpaceRequestCard(it, space, state, actions.requests) }
        SettingsNote(stringResource(StringsR.string.spaces_requests_body))
    }
}

@Composable
private fun GroupTitle(text: String) = Text(
    text,
    Modifier.padding(horizontal = 16.dp, vertical = 8.dp).semantics { heading() },
    color = BentoTheme.colors.inkMuted,
    style = BentoTheme.typography.labelStrong
)

@Composable
private fun People(space: SpaceResponse, state: SpacePeopleState, actions: PeopleActions) {
    val full = state.members.size >= MAX_PEOPLE
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SettingsGroup(title = stringResource(StringsR.string.spaces_people_title)) {
            state.members.forEach { MemberRow(it, space, state, actions) }
        }
        state.members.filter { it.keyChanged && it.userId !in space.pendingRemovals }.forEach { member ->
            KeyChanged(member, enabled = !state.busy, actions)
        }
        if (!state.owner || space.leaving || space.deleting) return@Column
        if (full) {
            SettingsNote(pluralCountResource(StringsR.plurals.spaces_people_full, state.members.size))
        } else if (state.members.size == 1) {
            SettingsNote(stringResource(StringsR.string.spaces_people_alone))
        }
        BentoButton(
            stringResource(StringsR.string.spaces_people_invite),
            actions.onInvite,
            Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            // A request waiting is the thing to look at.
            variant = if (state.requests.isEmpty()) BentoButtonVariant.Primary else BentoButtonVariant.Secondary,
            leadingIcon = BentoIcons.Plus,
            enabled = !full && !state.busy
        )
    }
}

@Composable
private fun KeyChanged(member: SpaceMemberResponse, enabled: Boolean, actions: PeopleActions) = Callout(
    Modifier.padding(horizontal = 16.dp),
    tone = CalloutTone.Warning,
    body = stringResource(StringsR.string.spaces_people_key_changed, member.name)
) {
    BentoButton(
        stringResource(StringsR.string.spaces_people_menu_verify),
        { actions.requests.onCompare(CompareSubject.Member(member.userId, member.name)) },
        size = BentoButtonSize.Small,
        enabled = enabled
    )
}

@Composable
private fun MemberRow(
    member: SpaceMemberResponse,
    space: SpaceResponse,
    state: SpacePeopleState,
    actions: PeopleActions
) {
    val leaving = member.userId in space.pendingRemovals
    val role = stringResource(
        if (member.role == SpaceValues.OWNER) StringsR.string.spaces_role_owner else StringsR.string.spaces_role_member
    )
    val status = when {
        leaving -> stringResource(StringsR.string.spaces_people_removing)
        member.verified -> stringResource(StringsR.string.spaces_people_verified)
        else -> null
    }
    ListRow(
        headline = if (member.me) stringResource(StringsR.string.spaces_people_me, member.name) else member.name,
        supporting = if (status == null) role else stringResource(StringsR.string.spaces_row_supporting, role, status),
        leading = { PersonPhoto(member.name, state.photos[member.userId]) },
        trailing = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (member.keyChanged) {
                    BentoIcon(BentoIcons.ShieldAlert, null, tint = BentoTheme.colors.warningInk)
                } else if (member.verified) {
                    BentoIcon(BentoIcons.ShieldCheck, null, tint = BentoTheme.colors.successInk)
                }
                if (!member.me && !leaving) MemberMenu(member, space, state, actions)
            }
        }
    )
}

@Composable
private fun MemberMenu(
    member: SpaceMemberResponse,
    space: SpaceResponse,
    state: SpacePeopleState,
    actions: PeopleActions
) {
    val canCompare = !member.safetyEmojis.isNullOrEmpty()
    val canRemove = state.owner && member.role != SpaceValues.OWNER
    if (!canCompare && !canRemove && !member.verified) return
    OverflowMenu(stringResource(StringsR.string.spaces_people_menu, member.name), enabled = !state.busy) { close ->
        // Also once verified: the emojis can be looked at again whenever somebody doubts.
        if (canCompare) {
            MenuItem(BentoIcons.ShieldCheck, stringResource(StringsR.string.spaces_people_menu_verify)) {
                close()
                actions.requests.onCompare(CompareSubject.Member(member.userId, member.name))
            }
        }
        if (member.verified || member.keyChanged) {
            MenuItem(BentoIcons.X, stringResource(StringsR.string.spaces_people_menu_unverify)) {
                close()
                actions.onUnverify(member)
            }
        }
        if (canRemove) {
            MenuItem(
                BentoIcons.Trash2,
                stringResource(StringsR.string.spaces_people_menu_remove, space.displayName()),
                danger = true
            ) {
                close()
                actions.onAsk(PeopleDialog.Remove(member.userId, member.name))
            }
        }
    }
}

@Composable
private fun OverflowMenu(label: String, enabled: Boolean, items: @Composable (close: () -> Unit) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        BentoIconButton(BentoIcons.EllipsisVertical, label, { open = true }, enabled = enabled)
        DropdownMenu(
            expanded = open,
            onDismissRequest = { open = false },
            shape = BentoShapes.lg,
            containerColor = BentoTheme.colors.raised
        ) {
            items { open = false }
        }
    }
}

@Composable
private fun MenuItem(icon: ImageVector, label: String, danger: Boolean = false, onClick: () -> Unit) {
    val color = if (danger) BentoTheme.colors.dangerInk else BentoTheme.colors.ink
    DropdownMenuItem(
        text = { Text(label, color = color, style = BentoTheme.typography.body) },
        leadingIcon = { BentoIcon(icon, null, tint = color) },
        onClick = onClick,
        modifier = Modifier.heightIn(min = 48.dp)
    )
}

/** Open and approved invitations. Those with a request waiting are above, as that person's card. */
@Composable
private fun Invitations(state: SpacePeopleState, actions: PeopleActions) {
    Column {
        SettingsGroup(title = stringResource(StringsR.string.spaces_invitations_title)) {
            state.invites.filter { it.pending().isEmpty() }.forEach { invite ->
                val approved = invite.approved
                if (approved == null) {
                    OpenInvitation(invite, state, actions)
                } else {
                    GrantRow(invite, approved.userId, approved.name, state, actions)
                }
            }
        }
        SettingsNote(stringResource(StringsR.string.spaces_invitations_body))
    }
}

@Composable
private fun OpenInvitation(invite: SpaceInviteResponse, state: SpacePeopleState, actions: PeopleActions) {
    val created = TrustDates.long(invite.createdAt).orEmpty()
    ListRow(
        headline = stringResource(StringsR.string.spaces_invitation_row, created),
        supporting = TrustDates.long(invite.expiresAt)?.let {
            stringResource(StringsR.string.spaces_invitation_until, it)
        },
        trailing = {
            OverflowMenu(
                stringResource(StringsR.string.spaces_invitation_menu, created),
                enabled = !state.busy
            ) { close ->
                val link = invite.webLink ?: invite.link
                if (link != null) {
                    MenuItem(BentoIcons.Copy, stringResource(StringsR.string.spaces_invite_copy)) {
                        close()
                        actions.onCopyLink(link)
                    }
                }
                if (invite.qr != null) {
                    MenuItem(BentoIcons.QrCode, stringResource(StringsR.string.spaces_invitation_show)) {
                        close()
                        actions.onAsk(PeopleDialog.Code(invite.id))
                    }
                }
                MenuItem(BentoIcons.X, stringResource(StringsR.string.spaces_invitation_cancel), danger = true) {
                    close()
                    actions.onAsk(PeopleDialog.CancelInvite(invite.id))
                }
            }
        }
    )
}

/** Somebody let in who has not arrived: until when they can, and what cancelling means. */
@Composable
private fun GrantRow(
    invite: SpaceInviteResponse,
    userId: Long,
    name: String,
    state: SpacePeopleState,
    actions: PeopleActions
) {
    val readmission = state.isReadmission(invite)
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        Text(
            stringResource(StringsR.string.spaces_granting, name),
            color = BentoTheme.colors.ink,
            style = BentoTheme.typography.body
        )
        BodyText(stringResource(StringsR.string.spaces_granting_body))
        GrantDeadline(invite, readmission, state.space?.displayName().orEmpty())
        BentoButton(
            stringResource(StringsR.string.spaces_granting_cancel, name),
            {
                val introduced = invite.approvedIntroduced
                actions.onAsk(PeopleDialog.CancelInvite(invite.id, userId, name, readmission, introduced))
            },
            variant = BentoButtonVariant.DangerGhost,
            size = BentoButtonSize.Small,
            enabled = !state.busy
        )
    }
}

/**
 * Until when somebody let in can arrive. Missing it only shuts them out for good when they are new and their device
 * already showed its keys.
 */
@Composable
internal fun GrantDeadline(invite: SpaceInviteResponse, readmission: Boolean, space: String) {
    val until = TrustDates.long(invite.expiresAt) ?: return
    when {
        readmission -> BodyText(stringResource(StringsR.string.spaces_readmit_until, until))

        invite.approvedIntroduced -> Callout(
            tone = CalloutTone.Warning,
            body = stringResource(StringsR.string.spaces_ban_grant_until, until, space)
        )

        else -> BodyText(stringResource(StringsR.string.spaces_grant_until, until))
    }
}

@Composable
private fun SpaceSettings(space: SpaceResponse, state: SpacePeopleState, actions: PeopleActions) =
    SettingsGroup(title = stringResource(StringsR.string.spaces_section_settings)) {
        SwitchRow(
            stringResource(StringsR.string.spaces_notify),
            checked = space.notify,
            onCheckedChange = actions.onNotify,
            summary = stringResource(StringsR.string.spaces_notify_body),
            icon = BentoIcons.Bell,
            enabled = !state.busy
        )
        if (state.owner && !space.repairing) {
            SettingsRow(
                stringResource(StringsR.string.spaces_repair),
                actions.onAskRepair,
                summary = stringResource(StringsR.string.spaces_repair_hint, space.displayName()),
                icon = BentoIcons.Wrench,
                showChevron = false,
                enabled = !state.busy
            )
        }
    }

/** Leaving is for members and deleting for the organizer: nobody sees the one they cannot use. */
@Composable
private fun WayOut(space: SpaceResponse, state: SpacePeopleState, actions: PeopleActions) {
    val name = space.displayName()
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        BentoButton(
            stringResource(if (state.owner) StringsR.string.spaces_delete else StringsR.string.spaces_leave, name),
            { actions.onAsk(if (state.owner) PeopleDialog.Delete else PeopleDialog.Leave) },
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.DangerGhost,
            leadingIcon = if (state.owner) BentoIcons.Trash2 else BentoIcons.LogOut,
            enabled = !state.busy
        )
        BodyText(
            stringResource(if (state.owner) StringsR.string.spaces_delete_hint else StringsR.string.spaces_leave_hint)
        )
    }
}

/** Solicitudes: the cards alone, for whoever arrives from a notification. */
@Composable
internal fun SpaceAdmitContent(
    state: SpacePeopleState,
    inviteId: String?,
    actions: PeopleActions,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(stringResource(StringsR.string.spaces_admit_title), onBack, modifier) {
    PeoplePhases(state, actions) { space ->
        val name = space.displayName()
        val requests = state.requests.filter { inviteId == null || it.inviteId == inviteId }
        val granting = state.invites.filter { it.approved != null && (inviteId == null || it.id == inviteId) }
        if (requests.isEmpty() && granting.isEmpty()) {
            EmptyState(
                title = stringResource(StringsR.string.spaces_admit_empty),
                body = stringResource(StringsR.string.spaces_admit_empty_body),
                icon = BentoIcons.Users,
                modifier = Modifier.fillMaxWidth().padding(16.dp)
            )
        } else {
            requests.forEach { SpaceRequestCard(it, name, state, actions.requests) }
            if (requests.isNotEmpty()) SettingsNote(stringResource(StringsR.string.spaces_requests_body))
            if (granting.isNotEmpty()) {
                SettingsGroup {
                    granting.forEach { invite ->
                        invite.approved?.let { GrantRow(invite, it.userId, it.name, state, actions) }
                    }
                }
            }
        }
    }
}
