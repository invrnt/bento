package dev.bento.feature.spaces

import dev.bento.api.BentoJson
import dev.bento.api.generated.SpaceEventResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.api.generated.SpaceTransferResponse
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesState
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY

/** Answers of the engine for the library's pieces of shared spaces. */
internal object SpaceLibraryFixtures {
    val family = SpaceRef(FAMILY, "Familia", "green")
    val trip = SpaceRef("space_trip", "Viaje", "amber")

    fun ready(vararg shared: String): SpacesState.Ready = SpacesState.Ready(
        spaces = (listOf(SpaceFixtures.personal()) + shared).map {
            BentoJson.decodeFromString(SpaceResponse.serializer(), it)
        },
        limit = 4,
        canCreate = true,
        joins = emptyList()
    )

    // One default per field of the contract, so a test names only what it is about.
    @Suppress("LongParameterList")
    fun transferJson(
        id: String = "tr_1",
        mode: String = "move",
        state: String = "running",
        total: Int = 10,
        copied: Int = 0,
        done: Int = 0,
        failed: Int = 0,
        cancelled: Int = 0,
        source: String = "personal",
        target: String = FAMILY,
        failures: List<String> = emptyList(),
        undoable: Boolean = false,
        undone: Boolean = false,
        createdAt: String = "2026-12-20T10:00:00Z"
    ): String {
        val listed = failures.mapIndexed { index, code -> """{"asset_id":"f$index","code":"$code"}""" }
        val end = if (state == "running") "null" else "\"2026-12-20T10:05:00Z\""
        return """{"id":"$id","mode":"$mode","state":"$state","total":$total,"copied":$copied,"done":$done,""" +
            """"failed":$failed,"cancelled":$cancelled,"source_space_id":"$source","target_space_id":"$target",""" +
            """"target_album_id":null,"failures":[${listed.joinToString(",")}],"undoable":$undoable,""" +
            """"created_at":"$createdAt","finished_at":$end,""" +
            """"undone_at":${if (undone) "\"2026-12-20T10:06:00Z\"" else "null"}}"""
    }

    fun transfer(json: String): SpaceTransferResponse =
        BentoJson.decodeFromString(SpaceTransferResponse.serializer(), json)

    fun group(vararg parts: String, busy: TransferBusy? = null, problem: TransferProblem? = null): TransferGroup =
        TransferGroup("tr_1", parts.map(::transfer), busy, problem)

    fun items(vararg items: String): String = """{"items":[${items.joinToString(",")}]}"""

    @Suppress("LongParameterList")
    fun eventJson(
        id: String = "ev_1",
        person: String = "Carlos",
        count: Int = 24,
        media: Int = count,
        seen: Boolean = false,
        notify: Boolean = false,
        samples: List<String> = listOf(sample("a1"), sample("a2", "video", "Paseo.mp4")),
        day: String = "2024-12-20"
    ): String = """{"id":"$id","user":{"user_id":9,"name":"$person"},"kind":"added","count":$count,""" +
        """"media_count":$media,"day":"$day","last_at":"${day}T10:00:00Z",""" +
        """"sample_asset_ids":[],"samples":[${samples.joinToString(",")}],"seen":$seen,"notify":$notify}"""

    fun sample(id: String, kind: String = "image", name: String = "Playa.jpg", folder: String? = null): String =
        """{"asset_id":"$id","kind":"$kind","name":"$name","folder_id":${folder?.let { "\"$it\"" }}}"""

    fun event(json: String): SpaceEventResponse = BentoJson.decodeFromString(SpaceEventResponse.serializer(), json)
}
