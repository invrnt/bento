package dev.bento.api

import dev.bento.api.generated.ApiTransport
import dev.bento.engine.ApiTokens
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineState
import dev.bento.engine.EngineUnavailableException
import java.io.Closeable
import java.io.IOException
import java.io.InterruptedIOException
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response

/** Where the local API is: the engine's current port + token. Suspends until [EngineState.Ready]. */
fun interface EndpointProvider {
    suspend fun ready(): EngineState.Ready

    /** Called when a loopback call stalls; the engine checks/restarts the API. */
    fun reportStall() = Unit
}

class EngineEndpointProvider(
    private val engine: BentoEngine,
    private val timeoutMs: Long = BentoEngine.READY_TIMEOUT_MS
) : EndpointProvider {
    override suspend fun ready(): EngineState.Ready = try {
        engine.awaitReady(timeoutMs)
    } catch (unavailable: EngineUnavailableException) {
        throw ApiException.EngineUnavailable(unavailable)
    }

    override fun reportStall() = engine.reportStall()
}

/** Shared JSON configuration for generated DTOs. */
val BentoJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = false
    coerceInputValues = true
}

/**
 * Attaches the bearer token only to the engine's current loopback origin and checks that the answer came from that
 * API (architecture/android-runtime.md §2.1). One [EngineState.Ready] snapshot supplies port, token and server key
 * together, so a request built for an older port never gets the new token. Every request carries a fresh
 * `X-Bento-Nonce`; a response without the matching `X-Bento-Proof` is closed unread, [onUnverified] restarts the
 * API with new credentials (the token a squatter saw dies with the old server), and the call fails with
 * [UnverifiedServerException].
 */
class LoopbackAuthInterceptor(
    private val onUnverified: (port: Int) -> Unit = {},
    private val nonces: () -> String = ApiTokens::nonce,
    private val current: () -> EngineState.Ready?
) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val ready = current()
        val url = request.url
        if (ready == null || !ready.isOrigin(url)) {
            return chain.proceed(request.newBuilder().removeHeader(ServerProof.NONCE_HEADER).build())
        }
        val nonce = nonces()
        val response = chain.proceed(
            request.newBuilder()
                .header("Authorization", "Bearer ${ready.token}")
                .header(ServerProof.NONCE_HEADER, nonce)
                .build()
        )
        if (ServerProof.verify(
                ready.serverKey,
                ready.port,
                nonce,
                response.header(ServerProof.PROOF_HEADER)
            )
        ) {
            return response
        }
        response.close()
        onUnverified(ready.port)
        throw UnverifiedServerException(ready.port)
    }

    private fun EngineState.Ready.isOrigin(url: HttpUrl): Boolean =
        url.scheme == "http" && url.host == LOOPBACK && url.port == port

    companion object {
        const val LOOPBACK = "127.0.0.1"
    }
}

/**
 * Calls that answer only once long work is done get a longer read timeout than the 30 s that tells a stalled engine
 * apart. Sending a long video to Telegram uploads it first, which takes minutes; timing out there reported a stall
 * (and restarted the API) while the engine was busy uploading.
 */
class SlowCallTimeouts(private val readTimeoutMs: Long = SEND_TO_TELEGRAM_TIMEOUT_MS) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        return if (isSlow(request.method, request.url.encodedPath)) {
            chain.withReadTimeout(readTimeoutMs.toInt(), TimeUnit.MILLISECONDS).proceed(request)
        } else {
            chain.proceed(request)
        }
    }

    companion object {
        /** An hour: a multi-gigabyte video on a slow connection. The engine keeps sending even past it. */
        const val SEND_TO_TELEGRAM_TIMEOUT_MS: Long = 60 * 60 * 1000L

        fun isSlow(method: String, path: String): Boolean = method == "POST" && path.endsWith("/share/telegram")
    }
}

/** OkHttp client for the loopback API (short connect timeout: a frozen or dead engine fails fast). */
fun loopbackOkHttp(engine: BentoEngine, base: OkHttpClient = OkHttpClient()): OkHttpClient = base.newBuilder()
    .addInterceptor(
        LoopbackAuthInterceptor(onUnverified = engine::reportUnverifiedServer) {
            engine.state.value as? EngineState.Ready
        }
    )
    .addInterceptor(SlowCallTimeouts())
    .connectTimeout(3, TimeUnit.SECONDS)
    .readTimeout(30, TimeUnit.SECONDS)
    .writeTimeout(5, TimeUnit.MINUTES)
    .retryOnConnectionFailure(true)
    .build()

/**
 * [ApiTransport] for the generated [dev.bento.api.generated.BentoEndpoints]: builds loopback URLs from the
 * engine state, encodes/decodes with [BentoJson], and maps every failure to [ApiException].
 */
class BentoHttp(
    private val client: OkHttpClient,
    private val endpoints: EndpointProvider,
    private val json: Json = BentoJson
) : ApiTransport {
    override suspend fun <B, R> call(
        method: String,
        path: String,
        query: List<Pair<String, String?>>,
        body: B?,
        bodySerializer: KSerializer<B>?,
        responseSerializer: KSerializer<R>
    ): R {
        val requestBody: RequestBody? = when {
            body != null && bodySerializer != null -> json.encodeToString(bodySerializer, body).toRequestBody(JSON)
            method in BODY_METHODS -> ByteArray(0).toRequestBody(null)
            else -> null
        }
        val text = execute(method, path, query, requestBody) { response -> response.body.string() }
        return try {
            json.decodeFromString(responseSerializer, text.ifEmpty { "null" })
        } catch (error: SerializationException) {
            throw ApiException.Decoding(error)
        } catch (error: IllegalArgumentException) {
            throw ApiException.Decoding(error)
        }
    }

    override fun encodePath(value: String): String = HttpUrl.Builder().scheme(
        "http"
    ).host("x").addPathSegment(value).build()
        .encodedPathSegments.single()

    /** Absolute URL for [path] on the current engine port (for Coil/Media3 and downloads). */
    suspend fun url(
        path: String,
        query: List<Pair<String, String?>> = emptyList()
    ): HttpUrl = buildUrl(endpoints.ready(), path, query)

    /** Runs a request and hands the successful response to [read] (still on the IO dispatcher). */
    suspend fun <T> execute(
        method: String,
        path: String,
        query: List<Pair<String, String?>> = emptyList(),
        body: RequestBody? = null,
        read: (Response) -> T
    ): T {
        val response = open(method, path, query, body)
        return withContext(Dispatchers.IO) {
            response.use {
                try {
                    read(it.response)
                } catch (timeout: InterruptedIOException) {
                    endpoints.reportStall()
                    throw ApiException.Stalled(timeout)
                }
            }
        }
    }

    /**
     * Sends a request and returns the successful response unread: the caller owns it and must close it (long-lived
     * streams such as `/api/events`). Failures map to [ApiException] like [execute].
     */
    suspend fun open(
        method: String,
        path: String,
        query: List<Pair<String, String?>> = emptyList(),
        body: RequestBody? = null,
        client: OkHttpClient = this.client
    ): OpenResponse {
        val ready = endpoints.ready()
        val request = Request.Builder().url(buildUrl(ready, path, query)).method(method, body).build()
        return withContext(Dispatchers.IO) {
            val call = client.newCall(request)
            val response = try {
                call.await()
            } catch (timeout: InterruptedIOException) {
                endpoints.reportStall()
                throw ApiException.Stalled(timeout)
            } catch (io: IOException) {
                if (io is java.net.ConnectException) endpoints.reportStall()
                throw ApiException.Network(io)
            }
            if (!response.isSuccessful) {
                val error = response.use { ApiErrors.from(it.code, it.body.string(), it.header("Retry-After")) }
                throw error
            }
            OpenResponse(response, call)
        }
    }

    /** The same client with a different read timeout (event streams outlive the 30 s default between pings). */
    fun clientWithReadTimeout(
        millis: Long
    ): OkHttpClient = client.newBuilder().readTimeout(millis, TimeUnit.MILLISECONDS).build()

    private fun buildUrl(ready: EngineState.Ready, path: String, query: List<Pair<String, String?>>): HttpUrl {
        val builder = (ready.baseUrl + path).toHttpUrl().newBuilder()
        query.forEach { (key, value) -> if (value != null) builder.addQueryParameter(key, value) }
        return builder.build()
    }

    private companion object {
        val JSON = "application/json".toMediaType()
        val BODY_METHODS = setOf("POST", "PUT", "PATCH")
    }
}

/**
 * A response from [BentoHttp.open], still being read. Its body belongs to the thread that reads it: okio sources are
 * not thread-safe, and a body closed under a reader makes its next read throw `IllegalStateException("closed")`. To
 * stop a blocked read from another thread, [cancel] the call (the read fails with an [IOException]) and let the reader
 * [close] the body.
 */
class OpenResponse(val response: Response, private val call: Call) : Closeable {
    /** Safe from any thread. */
    fun cancel() = call.cancel()

    override fun close() = response.close()
}

internal suspend fun Call.await(): Response = suspendCancellableCoroutine { continuation ->
    enqueue(
        object : Callback {
            override fun onResponse(call: Call, response: Response) = continuation.resume(response)

            override fun onFailure(call: Call, e: IOException) {
                if (!continuation.isCancelled) continuation.resumeWithException(e)
            }
        }
    )
    continuation.invokeOnCancellation { runCatching { cancel() } }
}
