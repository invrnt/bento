package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.test.junit4.createComposeRule
import dev.bento.data.SpacesState
import dev.bento.designsystem.component.SettingsPage
import dev.bento.feature.spaces.PeopleFixtures.EMOJIS
import dev.bento.feature.spaces.PeopleFixtures.LUIS
import dev.bento.testing.BentoScreenshots
import dev.bento.testing.SpaceFixtures
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = BentoScreenshots.QUALIFIERS)
class SpacesScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    private fun shot(name: String, content: @Composable () -> Unit) =
        BentoScreenshots.capture(compose, "screenshots", name, content)

    @Composable
    private fun Create(state: SpaceCreateState) = SpaceCreateContent(state, {}, {}, {}, {})

    @Composable
    private fun People(state: SpacePeopleState) = SpacePeopleContent(state, PeopleActions(), {})

    @Composable
    private fun Invite(step: InviteStep, people: SpacePeopleState = PeopleStates.owner) =
        SpaceInviteContent(step, people, InviteActions(), {})

    @Composable
    private fun Invitation(state: InvitationState, inSetup: Boolean = false) =
        SpaceInvitationContent(state, inSetup, InvitationActions())

    private fun following(state: String, readmission: Boolean = false) = InvitationState.Following(
        PeopleFixtures.toJoin(SpaceFixtures.join(state = state, readmission = readmission)).copy(safetyEmojis = EMOJIS)
    )

    private fun blocked(block: InvitationBlock?) =
        InvitationState.Ready(PeopleFixtures.toPreview(PeopleFixtures.preview()), block)

    // Create ------------------------------------------------------------------------------------------------------

    @Test fun create() = shot("create") {
        Create(SpaceCreateState(SpaceCreateStep.Editing, limit = 4, suggestName = true))
    }

    @Test fun createWorking() = shot("create-working") {
        Create(SpaceCreateState(SpaceCreateStep.Creating, limit = 4, suggestName = true, name = "Familia"))
    }

    @Test fun createFull() = shot("create-full") {
        Create(SpaceCreateState(SpaceCreateStep.Editing, SpaceCreateBlock.Full, limit = 4))
    }

    // People ------------------------------------------------------------------------------------------------------

    @Test fun peopleOwner() = shot("people-owner") { People(PeopleStates.owner) }

    @Test fun peopleMember() = shot("people-member") { People(PeopleStates.member) }

    @Test fun peopleRequest() = shot("people-request") { People(PeopleStates.requesting(PeopleStates.stranger)) }

    @Test fun peopleReadmission() = shot("people-readmission") {
        People(PeopleStates.requesting(PeopleStates.comesBack))
    }

    @Test fun peopleRepair() = shot("people-repair") { People(PeopleStates.owner.copy(damaged = true)) }

    @Test fun peopleEnded() = shot("people-ended") {
        val ended = PeopleFixtures.toSpace(SpaceFixtures.space(state = "removed", role = "member"))
        People(SpacePeopleState(PeoplePhase.Gone, ended))
    }

    @Test fun peopleFailed() = shot("people-failed") {
        People(SpacePeopleState(PeoplePhase.Failed, problem = SpaceProblem("storage_unavailable")))
    }

    // Dialogs, drawn without their window -------------------------------------------------------------------------

    @Test fun compareEmojis() = shot("dialog-compare") {
        val open = PeopleDialog.Compare(CompareSubject.Member(LUIS, "Luis"), EMOJIS)
        CompareDialogCard(open)
    }

    @Composable
    private fun CompareDialogCard(open: PeopleDialog.Compare) = DialogOnScreen(
        title = "Comparar emojis con Luis",
        actions = { SpaceQuestionButtons(SpaceQuestionAction("Coinciden") {}, {}, busy = false, "Cerrar") }
    ) {
        CompareBody(open, busy = false, PeopleDialogActions())
    }

    // Invite ------------------------------------------------------------------------------------------------------

    @Test fun inviteCode() = shot("invite-code") { Invite(InviteStep.Code(PeopleStates.open)) }

    @Test fun inviteRequest() = shot("invite-request") {
        Invite(InviteStep.Requests(PeopleStates.asks), PeopleStates.requesting(PeopleStates.asks))
    }

    @Test fun inviteGranting() = shot("invite-granting") {
        Invite(InviteStep.Granting("Carlos Ruiz", PeopleStates.granted))
    }

    @Test fun inviteJoined() = shot("invite-joined") { Invite(InviteStep.Joined("Carlos Ruiz", readmission = false)) }

    @Test fun inviteNotJoined() = shot("invite-not-joined") {
        Invite(InviteStep.NotJoined("Carlos Ruiz", shutOut = false))
    }

    // Invitation --------------------------------------------------------------------------------------------------

    @Test fun invitation() = shot("join") { Invitation(blocked(null)) }

    @Test fun invitationInSetup() = shot("join-setup") { Invitation(blocked(null), inSetup = true) }

    @Test fun invitationLocked() = shot("join-locked") {
        Invitation(blocked(InvitationBlock.NeedsSetup(InvitationSetup.Unlock)))
    }

    @Test fun invitationFull() = shot("join-full") { Invitation(blocked(InvitationBlock.Limit(4))) }

    @Test fun invitationOwn() = shot("join-own") { Invitation(blocked(InvitationBlock.Own)) }

    @Test fun invitationUsed() = shot("join-used") { Invitation(blocked(InvitationBlock.Used)) }

    @Test fun invitationInvalid() = shot("join-invalid") { Invitation(InvitationState.Invalid) }

    @Test fun invitationWaiting() = shot("join-waiting") { Invitation(following("waiting_approval")) }

    @Test fun invitationJoining() = shot("join-joining") { Invitation(following("joining")) }

    @Test fun invitationReadmission() = shot("join-readmission") {
        Invitation(following("joining", readmission = true))
    }

    @Test fun invitationReady() = shot("join-ready") { Invitation(following("completed").copy(mounted = true)) }

    @Test fun invitationExpired() = shot("join-expired") { Invitation(following("expired")) }

    // Settings ----------------------------------------------------------------------------------------------------

    @Composable
    private fun Settings(spaces: SpacesState, alerts: Boolean = true) =
        SpacesSettingsContent(spaces, SpacesSettingsState(), alerts, SpacesNavigation(), SpacesSettingsActions(), {})

    @Test fun settings() = shot("settings-spaces") {
        val spaces = listOf(
            SpaceFixtures.space(pendingRequests = 1),
            SpaceFixtures.space("space_old", "Piso", state = "removed", role = "member"),
            SpaceFixtures.space("space_club", "Club", state = "closed")
        ).map(PeopleFixtures::toSpace)
        val joins = listOf(PeopleFixtures.toJoin(SpaceFixtures.join(name = "Viaje")).copy(spaceId = "space_trip"))
        Settings(SpacesState.Ready(spaces, limit = 4, canCreate = true, joins), alerts = false)
    }

    @Test fun settingsEmpty() = shot("settings-spaces-empty") {
        Settings(SpacesState.Ready(emptyList(), limit = 4, canCreate = true, emptyList()))
    }

    @Test fun settingsPending() = shot("settings-spaces-pending") {
        val joins = listOf(following("waiting_approval").join)
        Settings(SpacesState.Ready(emptyList(), limit = 4, canCreate = true, joins))
    }

    @Test fun settingsSync() = shot("settings-sync") {
        SettingsPage("Avanzado", {}) {
            SpacesSyncContent(
                SyncFixtures.ready(
                    SpaceFixtures.space(),
                    SpaceFixtures.space("space_trip", "Viaje", role = "member")
                ),
                SpacesSyncState(
                    listOf(
                        SyncFixtures.status("personal", "idle", lastPullAt = "2026-12-20T09:55:00Z"),
                        SyncFixtures.status("space_family", "offline", 3, "2026-12-20T07:00:00Z"),
                        SyncFixtures.status("space_trip", "bootstrapping", progress = """{"done":1240,"total":3000}""")
                    )
                ),
                SyncFixtures.NOW
            )
        }
    }
}
