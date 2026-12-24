package dev.bento.feature.spaces

import dev.bento.api.generated.SpaceResponse
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/**
 * What a repair would do when a key is missing, as far as the engine knows now (`error.details.repair`, contract §4).
 * [removes] is the name of whom it takes out of the space, for good; null when nobody.
 */
data class RepairForecast(val removes: String?)

/** Null when the engine did not say: only the organizer is told. */
internal val SpaceResponse.repairForecast: RepairForecast?
    get() {
        val repair = error?.takeIf { it.code == SpaceCodes.KEYS_MISSING }?.details?.get("repair") as? JsonObject
        val person = repair?.get("removes") as? JsonObject
        return repair?.let { RepairForecast((person?.get("name") as? JsonPrimitive)?.contentOrNull) }
    }
