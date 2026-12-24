package dev.bento.feature.spaces

import dev.bento.api.BentoJson
import dev.bento.api.generated.SyncSpaceStatusResponse
import dev.bento.data.SpacesState
import dev.bento.testing.SpaceFixtures
import java.time.Instant

/** What `GET /sync/status` says per space. */
internal object SyncFixtures {
    val NOW: Long = Instant.parse("2026-12-20T10:00:00Z").toEpochMilli()

    fun json(spaceId: String, state: String, pending: Int = 0, lastPullAt: String? = null, progress: String = "null") =
        """{"space_id":"$spaceId","state":"$state","pending_ops":$pending,""" +
            """"last_pull_at":${lastPullAt?.let { "\"$it\"" } ?: "null"},"bootstrap":$progress,"error":null}"""

    fun status(
        spaceId: String,
        state: String,
        pending: Int = 0,
        lastPullAt: String? = null,
        progress: String = "null"
    ): SyncSpaceStatusResponse = BentoJson.decodeFromString(
        SyncSpaceStatusResponse.serializer(),
        json(spaceId, state, pending, lastPullAt, progress)
    )

    fun answer(vararg spaces: String): String =
        """{"state":"idle","pending_ops":0,"last_push_at":null,"last_pull_at":null,"bootstrap":null,""" +
            """"waiting_until":null,"error":null,"spaces":[${spaces.joinToString(",")}]}"""

    fun ready(vararg shared: String) = SpacesState.Ready(
        spaces = (listOf(SpaceFixtures.personal()) + shared).map(PeopleFixtures::toSpace),
        limit = 4,
        canCreate = true,
        joins = emptyList()
    )
}
