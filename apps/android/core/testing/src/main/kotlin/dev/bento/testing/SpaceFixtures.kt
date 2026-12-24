package dev.bento.testing

/** JSON of the shared-space routes for [FakeApiTransport]. */
object SpaceFixtures {
    const val FAMILY = "space_family"

    // One default per field of the contract, so a test names only what it is about.
    @Suppress("LongParameterList")
    fun space(
        id: String = FAMILY,
        name: String? = "Familia",
        state: String = "active",
        role: String = "owner",
        members: Int = 3,
        pendingRequests: Int = 0,
        bootstrap: Pair<Int, Int>? = null,
        owner: String? = "Ana"
    ): String {
        val personal = id == "personal"
        val progress = bootstrap?.let { (done, total) -> """{"done":$done,"total":$total}""" } ?: "null"
        val organizer = owner?.let { """{"user_id":7,"name":"$it"}""" } ?: "null"
        return """{"id":"$id","kind":"${if (personal) "personal" else "shared"}","name":${text(name)},""" +
            """"color":${if (personal) "null" else "\"green\""},"role":"$role","state":"$state",""" +
            """"owner":$organizer,"members_count":$members,""" +
            """"created_at":"2026-12-01T00:00:00Z","joined_at":null,"ended_at":null,""" +
            """"usage":{"files":10,"bytes":1000},"bootstrap":$progress,"notify":true,""" +
            """"pending_requests":$pendingRequests,"leaving":false,"deleting":false,"repairing":false,""" +
            """"pending_removals":[],"error":null}"""
    }

    fun personal(): String = space(id = "personal", name = null, members = 1, owner = null)

    /** `GET /spaces` with Mi espacio first. */
    fun list(vararg shared: String, enabled: Boolean = true, canCreate: Boolean = true): String =
        """{"items":[${(listOf(personal()) + shared).joinToString(",")}],"limit":4,""" +
            """"can_create":$canCreate,"enabled":$enabled}"""

    fun join(
        id: String = "join_1",
        state: String = "waiting_approval",
        name: String = "Familia",
        readmission: Boolean = false
    ): String =
        """{"id":"$id","state":"$state","space_id":"$FAMILY","space":{"name":"$name","color":"green"},""" +
            """"owner":{"name":"Ana"},"created_at":"2026-12-01T00:00:00Z",""" +
            """"expires_at":"2026-12-08T00:00:00Z","readmission":$readmission,"safety_emojis":[],"error":null}"""

    fun joins(vararg joins: String): String = """{"items":[${joins.joinToString(",")}]}"""

    private fun text(value: String?): String = value?.let { "\"$it\"" } ?: "null"
}
