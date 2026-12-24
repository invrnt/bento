package dev.bento.feature.spaces

import dev.bento.api.ApiErrors
import dev.bento.api.ApiException
import dev.bento.api.BentoJson
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.CurrentSpace
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.UiCache
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope

/** JSON of the people of "Familia", which Ana (7) organizes. */
internal object PeopleFixtures {
    const val ANA = 7L
    const val LUIS = 8L
    const val CARLOS = 9L
    const val INVITE = "inv_1"
    const val SPACE = "/api/spaces/$FAMILY"
    const val INVITES = "$SPACE/invites"
    const val LINK = "https://bento.example/invite#v=1&d=AAAABBBBCCCCDDDDEEEE"
    val EMOJIS = listOf("🐙", "🌵", "🍕", "🚀", "🎸", "🐢", "🔑", "🌈", "⚓", "🎁")
    val OTHER_EMOJIS = EMOJIS.reversed()

    private val QR = listOf(
        "111111101011101111111",
        "100000101100101000001",
        "101110100111001011101",
        "101110101010101011101",
        "101110100101101011101",
        "100000101110001000001",
        "111111101010101111111",
        "000000001101100000000",
        "110110111011011011011",
        "010011010110100110100",
        "101101101001011101101",
        "011010010110110010010",
        "110101111010101101011",
        "000000001011001001010",
        "111111100110110110101",
        "100000101011011010010",
        "101110101101100101101",
        "101110100010110110010",
        "101110101101011011101",
        "100000100110101100010",
        "111111101011010110101"
    )

    private fun strings(items: List<String>) = items.joinToString(",", "[", "]") { "\"$it\"" }

    fun member(
        id: Long,
        name: String,
        me: Boolean = false,
        verified: Boolean = false,
        emojis: List<String>? = EMOJIS,
        keyChanged: Boolean = false
    ): String = """{"user_id":$id,"name":"$name","username":null,"role":"${if (id == ANA) "owner" else "member"}",""" +
        """"me":$me,"added_at":"2026-12-01T00:00:00Z","removed_at":null,"left_at":null,"verified":$verified,""" +
        """"safety_emojis":${emojis?.let(::strings) ?: "null"},"key_changed":$keyChanged}"""

    fun members(vararg members: String): String = """{"items":[${members.joinToString(",")}]}"""

    fun request(id: Long = CARLOS, name: String = "Carlos Ruiz", contact: Boolean? = true): String =
        """{"user_id":$id,"name":"$name","username":"carlosr","is_contact":$contact,""" +
            """"requested_at":"2026-12-02T00:00:00Z","state":"pending"}"""

    fun keys(id: Long = CARLOS, sign: String = "key_1", emojis: List<String> = EMOJIS): String =
        """{"user_id":$id,"sign_pub":"$sign","safety_emojis":${strings(emojis)}}"""

    fun invite(
        requests: String = "",
        introduced: String = "",
        readmissions: String = "",
        approved: Pair<Long, String>? = null,
        id: String = INVITE,
        outcome: String? = null
    ): String {
        val letIn = approved?.let { (user, name) -> """{"user_id":$user,"name":"$name"}""" } ?: "null"
        val open = approved == null && outcome == null
        val state = when {
            open -> "open"
            outcome == null -> "approved"
            else -> "revoked"
        }
        val qr = """{"size":${QR.size},"rows":${strings(QR)},"logo_modules":0}"""
        return """{"id":"$id","space_id":"$FAMILY","state":"$state",""" +
            """"created_at":"2026-12-01T12:00:00Z","expires_at":"2026-12-08T12:00:00Z",""" +
            """"link":null,"web_link":${if (open) "\"$LINK\"" else "null"},"qr":${if (open) qr else "null"},""" +
            """"requests":[$requests],"readmissions":[$readmissions],"introduced":[$introduced],""" +
            """"approved":$letIn,"outcome":$outcome}"""
    }

    /** How an invitation ended, for [invite]. */
    fun outcome(result: String, user: Long? = null, readmission: Boolean = false): String =
        """{"result":"$result","user_id":$user,"readmission":$readmission,"finished_at":null}"""

    fun invites(vararg invites: String): String = """{"items":[${invites.joinToString(",")}]}"""

    fun preview(reason: String? = null, member: Boolean = false): String =
        """{"space_id":"$FAMILY","space":{"name":"Familia","color":"green"},"owner":{"name":"Ana"},""" +
            """"expires_at":"2026-12-08T00:00:00Z","already_member":$member,""" +
            """"can_join":${reason == null && !member},"reason":${reason?.let { "\"$it\"" } ?: "null"}}"""

    fun vault(state: String, reason: String? = null): String =
        """{"state":"$state","reason":${reason?.let { "\"$it\"" } ?: "null"},"vault_id":null,"created_at":null,""" +
            """"recovery_kit_saved":false,"devices_count":0,"usage":{"files":0,"bytes":0},"other_vaults":0}"""

    fun lost(): Nothing = throw ApiException.Network(IOException("lost"))

    fun refuse(status: Int, code: String, details: String): Nothing =
        throw ApiErrors.from(status, """{"error":{"code":"$code","message":"$code","details":$details}}""")

    fun toSpace(json: String): SpaceResponse = BentoJson.decodeFromString(SpaceResponse.serializer(), json)

    fun toMember(json: String): SpaceMemberResponse = BentoJson.decodeFromString(SpaceMemberResponse.serializer(), json)

    fun toInvite(json: String): SpaceInviteResponse = BentoJson.decodeFromString(SpaceInviteResponse.serializer(), json)

    fun toJoin(json: String): SpaceJoinResponse = BentoJson.decodeFromString(SpaceJoinResponse.serializer(), json)

    fun toPreview(json: String): SpaceJoinPreviewResponse =
        BentoJson.decodeFromString(SpaceJoinPreviewResponse.serializer(), json)

    fun repository(transport: FakeApiTransport, dir: File, scope: CoroutineScope) =
        SpacesRepository(transport.endpoints(), CurrentSpace(), Invalidations(), UiCache(dir, "1"), scope)
}

/** The routes Personas reads, with what they answer now. */
internal class PeopleServer {
    var space: String? = SpaceFixtures.space()
    var members = listOf(
        PeopleFixtures.member(PeopleFixtures.ANA, "Ana", me = true, emojis = null),
        PeopleFixtures.member(PeopleFixtures.LUIS, "Luis")
    )
    var invites = listOf<String>()

    val transport = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(*listOfNotNull(space).toTypedArray()) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        on("GET ${PeopleFixtures.SPACE}/members") { PeopleFixtures.members(*members.toTypedArray()) }
        on("GET ${PeopleFixtures.INVITES}") { PeopleFixtures.invites(*invites.toTypedArray()) }
        on("GET ${PeopleFixtures.INVITES}/${PeopleFixtures.INVITE}") {
            invites.firstOrNull() ?: PeopleFixtures.refuse(404, "space_request_not_found", "{}")
        }
    }

    fun body(route: String): String = transport.calls.last { "${it.method} ${it.path}" == route }.body.orEmpty()
}
