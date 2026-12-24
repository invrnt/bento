package dev.bento.api

import dev.bento.api.generated.ApiTransport
import javax.inject.Inject
import javax.inject.Singleton
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.serialization.KSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/** A library call the engine refused because of its space; [spaceId] is the `space` it asked for, when it named one. */
data class SpaceError(val code: String, val spaceId: String?) {
    companion object {
        /** The space ended or never existed on this device (404). */
        const val NOT_FOUND = "space_not_found"

        /** The space cannot be read or written yet (409): the person can try again. */
        const val NOT_READY = "space_not_ready"

        /** The shared-spaces flag is off (404). */
        const val DISABLED = "spaces_disabled"
    }
}

/**
 * `space_not_found` / `space_not_ready` answers of any screen's call, for the one place that handles them, and the
 * first good answer about the space it waits for ([watch]).
 */
@Singleton
class SpaceErrors @Inject constructor() {
    private val _errors =
        MutableSharedFlow<SpaceError>(extraBufferCapacity = 16, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val errors: SharedFlow<SpaceError> = _errors.asSharedFlow()

    private val _recovered = MutableSharedFlow<String>(extraBufferCapacity = 1)
    val recovered: SharedFlow<String> = _recovered.asSharedFlow()

    @Volatile private var watched: String? = null

    /** From now on a good answer about [spaceId] is told through [recovered]; null stops. */
    fun watch(spaceId: String?) {
        watched = spaceId
    }

    fun answered(spaceId: String?) {
        if (spaceId != null && spaceId == watched) _recovered.tryEmit(spaceId)
    }

    fun report(code: String, spaceId: String?) {
        if (code == SpaceError.NOT_FOUND || code == SpaceError.NOT_READY) _errors.tryEmit(SpaceError(code, spaceId))
    }
}

/**
 * Reports space errors to [errors] and rethrows them, so every repository keeps its own error handling. The `/spaces`
 * routes are left out: their callers name the space they act on and show its error themselves.
 */
class SpaceErrorTransport(private val inner: ApiTransport, private val errors: SpaceErrors) : ApiTransport {
    override suspend fun <B, R> call(
        method: String,
        path: String,
        query: List<Pair<String, String?>>,
        body: B?,
        bodySerializer: KSerializer<B>?,
        responseSerializer: KSerializer<R>
    ): R = try {
        inner.call(method, path, query, body, bodySerializer, responseSerializer).also {
            errors.answered(query.firstOrNull { it.first == "space" }?.second)
        }
    } catch (error: ApiException.Http) {
        if (!path.startsWith(SPACES_PATH)) {
            errors.report(error.code, spaceOf(query, body, bodySerializer))
        }
        throw error
    }

    /** The space a request names: `space` when it reads, `space_id` in the body when it creates. */
    private fun <B> spaceOf(query: List<Pair<String, String?>>, body: B?, serializer: KSerializer<B>?): String? {
        query.firstOrNull { it.first == "space" }?.second?.let { return it }
        if (body == null || serializer == null) return null
        val json = BentoJson.encodeToJsonElement(serializer, body) as? JsonObject
        return (json?.get("space_id") as? JsonPrimitive)?.contentOrNull
    }

    override fun encodePath(value: String): String = inner.encodePath(value)

    private companion object {
        const val SPACES_PATH = "/api/spaces"
    }
}
