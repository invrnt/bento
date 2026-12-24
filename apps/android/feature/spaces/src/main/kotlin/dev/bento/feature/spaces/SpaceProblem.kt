package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.api.ApiException
import dev.bento.api.SpaceError
import dev.bento.data.ApiProblem
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.strings.R as StringsR
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull

/** Codes of the shared-spaces contract (§12) that change what a screen does, not only what it says. */
internal object SpaceCodes {
    const val SYNC_PENDING = "space_sync_pending"
    const val NOT_READY = "space_not_ready"
    const val UPLOADS_PENDING = "space_uploads_pending"
    const val REQUEST_CHANGED = "space_request_changed"
    const val KEYS_MISSING = "space_keys_missing"
    const val ALREADY_MEMBER = "space_already_member"
    const val LIMIT = "space_limit_reached"
    const val VAULT = "vault_not_ready"
    const val INVALID = "validation_failed"
    const val NOT_FOUND = "space_not_found"
    const val REQUEST_GONE = "space_request_not_found"
    const val FLOOD = "telegram_flood_wait"
    const val INVITE_INVALID = "space_invite_invalid"
    const val REASON_KEYS = "keys_missing"
    const val REASON_CLEANUP = "cleanup"
}

/** A refused action with the details the shared-space screens need; [ApiProblem] leaves them out. */
data class SpaceProblem(
    val code: String,
    val reason: String? = null,
    /** Files only on this phone (`space_uploads_pending`). */
    val uploads: Int = 0,
    /** Changes the others have not received (`space_uploads_pending`). */
    val changes: Int = 0,
    val retryAfterSeconds: Long? = null
) {
    /** Access has to be renewed (`Reparar acceso`) before anything else. */
    val needsRepair: Boolean
        get() = code == SpaceCodes.KEYS_MISSING ||
            (code == SpaceCodes.SYNC_PENDING && reason == SpaceCodes.REASON_KEYS)

    /** The space's first changes are still on their way: the same call works in a moment. */
    val soon: Boolean
        get() = code == SpaceCodes.NOT_READY || (code == SpaceCodes.SYNC_PENDING && !needsRepair)

    companion object {
        fun from(error: ApiException): SpaceProblem {
            val problem = ApiProblem.from(error)
            val details = (error as? ApiException.Http)?.details
            fun number(key: String) = (details?.get(key) as? JsonPrimitive)?.intOrNull ?: 0
            return SpaceProblem(
                code = problem.code,
                reason = (details?.get("reason") as? JsonPrimitive)?.contentOrNull,
                uploads = number("uploads"),
                changes = number("changes"),
                retryAfterSeconds = problem.retryAfterSeconds
            )
        }
    }
}

internal sealed interface SpaceResult<out T> {
    data class Ok<T>(val value: T) : SpaceResult<T>

    data class Failed(val problem: SpaceProblem) : SpaceResult<Nothing>
}

/** Runs a `/spaces` operation keeping the details of its error. Cancellation goes through. */
internal suspend fun <T> trySpace(block: suspend () -> T): SpaceResult<T> = try {
    SpaceResult.Ok(block())
} catch (error: ApiException) {
    SpaceResult.Failed(SpaceProblem.from(error))
}

/** What a refused action means and what to do next. [space] is the space's name. */
@Composable
internal fun SpaceProblem.text(space: String): String = when {
    code == SpaceCodes.FLOOD -> {
        val minutes = (((retryAfterSeconds ?: SECONDS) + SECONDS - 1) / SECONDS).toInt()
        pluralCountResource(StringsR.plurals.spaces_error_flood, minutes)
    }

    needsRepair -> stringResource(StringsR.string.spaces_error_keys_missing, space)

    code == SpaceCodes.SYNC_PENDING && reason == SpaceCodes.REASON_CLEANUP ->
        stringResource(StringsR.string.spaces_error_cleanup, space)

    else -> spaceTexts[code]?.let { stringResource(it, space) }
        ?: stringResource(plainTexts[code] ?: StringsR.string.spaces_error_generic)
}

private const val SECONDS = 60L

/** Texts that name the space. */
private val spaceTexts = mapOf(
    SpaceCodes.SYNC_PENDING to StringsR.string.spaces_error_sync_pending,
    SpaceCodes.NOT_READY to StringsR.string.spaces_error_not_ready,
    SpaceCodes.NOT_FOUND to StringsR.string.spaces_error_gone,
    SpaceCodes.ALREADY_MEMBER to StringsR.string.spaces_error_already_member,
    SpaceError.DISABLED to StringsR.string.spaces_error_gone,
    "space_access_lost" to StringsR.string.spaces_error_gone,
    "space_former_member" to StringsR.string.spaces_ban_former_member,
    "space_keys_unreadable" to StringsR.string.spaces_error_keys_unreadable,
    "space_member_not_found" to StringsR.string.spaces_error_member_gone,
    "space_members_limit" to StringsR.string.spaces_error_members_limit,
    "space_owner_cannot_be_removed" to StringsR.string.spaces_error_owner_remove,
    "space_owner_cannot_leave" to StringsR.string.spaces_error_owner_leave,
    "space_owner_required" to StringsR.string.spaces_error_owner_required
)

private val plainTexts = mapOf(
    ApiProblem.NETWORK to StringsR.string.spaces_error_engine,
    ApiProblem.ENGINE to StringsR.string.spaces_error_engine,
    SpaceCodes.INVALID to StringsR.string.spaces_error_invalid,
    SpaceCodes.REQUEST_CHANGED to StringsR.string.spaces_error_request_changed,
    SpaceCodes.VAULT to StringsR.string.spaces_error_vault,
    "channel_not_listed" to StringsR.string.spaces_error_telegram,
    "space_confirm_mismatch" to StringsR.string.spaces_error_name_mismatch,
    "space_invite_expired" to StringsR.string.spaces_error_invite_expired,
    "space_invite_revoked" to StringsR.string.spaces_error_invite_revoked,
    "space_invite_used" to StringsR.string.spaces_error_invite_used,
    "space_invites_limit" to StringsR.string.spaces_error_invites_limit,
    "space_readmission_unconfirmed" to StringsR.string.spaces_error_unconfirmed,
    "space_request_not_found" to StringsR.string.spaces_error_request_gone,
    "storage_unavailable" to StringsR.string.spaces_error_telegram,
    "telegram_network" to StringsR.string.spaces_error_telegram,
    "telegram_not_available" to StringsR.string.spaces_error_telegram,
    "telegram_unavailable" to StringsR.string.spaces_error_telegram,
    "telegram_not_authorized" to StringsR.string.spaces_error_not_connected,
    "telegram_not_configured" to StringsR.string.spaces_error_not_connected
)
