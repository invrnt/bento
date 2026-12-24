package dev.bento.feature.spaces

import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.feature.spaces.PeopleFixtures.ANA
import dev.bento.feature.spaces.PeopleFixtures.CARLOS
import dev.bento.feature.spaces.PeopleFixtures.LUIS
import dev.bento.testing.SpaceFixtures

/** Ready-made states of the People screens, for UI and screenshot tests. */
internal object PeopleStates {
    val ana = PeopleFixtures.toMember(PeopleFixtures.member(ANA, "Ana", me = true, emojis = null))
    val luis = PeopleFixtures.toMember(PeopleFixtures.member(LUIS, "Luis", verified = true))
    val marta = PeopleFixtures.toMember(PeopleFixtures.member(10, "Marta", keyChanged = true))

    val asks = PeopleFixtures.toInvite(
        PeopleFixtures.invite(requests = PeopleFixtures.request(), introduced = PeopleFixtures.keys())
    )
    val stranger = PeopleFixtures.toInvite(
        PeopleFixtures.invite(requests = PeopleFixtures.request(contact = false), introduced = PeopleFixtures.keys())
    )
    val comesBack = PeopleFixtures.toInvite(
        PeopleFixtures.invite(
            requests = PeopleFixtures.request(LUIS, "Luis", contact = false),
            readmissions = PeopleFixtures.keys(LUIS)
        )
    )
    val open = PeopleFixtures.toInvite(PeopleFixtures.invite(id = "inv_open"))
    val granted = PeopleFixtures.toInvite(
        PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz", id = "inv_granted")
    )

    fun space(role: String = "owner", change: (String) -> String = { it }) =
        PeopleFixtures.toSpace(change(SpaceFixtures.space(role = role)))

    val owner = SpacePeopleState(
        phase = PeoplePhase.Ready,
        space = space(),
        members = listOf(ana, luis, marta),
        invites = listOf(open, granted)
    )
    val member = SpacePeopleState(
        phase = PeoplePhase.Ready,
        space = space("member"),
        members = listOf(ana.copy(me = false), luis.copy(me = true, verified = false))
    )

    fun requesting(invite: SpaceInviteResponse) = owner.copy(invites = listOf(invite))
}
