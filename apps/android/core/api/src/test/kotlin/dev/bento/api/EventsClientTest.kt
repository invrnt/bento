package dev.bento.api

import dev.bento.engine.EngineState
import dev.bento.engine.WorkerMode
import dev.bento.testing.ServerProofSigner
import dev.bento.testing.TEST_SERVER_KEY
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import mockwebserver3.Dispatcher
import mockwebserver3.MockResponse
import mockwebserver3.MockResponseBody
import mockwebserver3.MockWebServer
import mockwebserver3.RecordedRequest
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.ResponseBody.Companion.asResponseBody
import okio.Buffer
import okio.BufferedSink
import okio.ForwardingSource
import okio.buffer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** `/api/events` (api/android-endpoints.md §11 Events): stream, reconnect with replay, polling fallback. */
class EventsClientTest {
    private val server = MockWebServer()
    private lateinit var ready: EngineState.Ready
    private lateinit var client: OkHttpClient
    private lateinit var http: BentoHttp

    @Before
    fun setUp() {
        server.start()
        ready = EngineState.Ready(server.port, "secret-token", TEST_SERVER_KEY, WorkerMode.FULL)
        client = OkHttpClient.Builder()
            .addInterceptor(LoopbackAuthInterceptor { ready })
            .addNetworkInterceptor(ServerProofSigner(TEST_SERVER_KEY))
            .build()
        http = BentoHttp(client, { ready })
    }

    @After
    fun tearDown() = server.close()

    private fun stream(vararg events: Pair<String, String>) = MockResponse.Builder()
        .addHeader("Content-Type", "text/event-stream")
        .body(
            "retry: 5\n" +
                events.joinToString("") { (event, data) ->
                    listOf(": ping", "event: $event", "data: $data").joinToString("\n", postfix = "\n\n")
                }
        )
        .build()

    private fun events(client: EventsClient, count: Int): List<ServerEvent> =
        runBlocking { withTimeout(10_000) { client.events().take(count).toList() } }

    @Test
    fun `stream events pass through with their topics`() {
        server.enqueue(stream("ready" to """{"topics":["library","jobs"]}""", "change" to """{"topics":["library"]}"""))
        val got = events(EventsClient(http), 2)
        assertEquals(listOf("ready", "change"), got.map { it.event })
        assertEquals("""{"topics":["library"]}""", got[1].data)
        val request = server.takeRequest()
        assertEquals("/api/events", request.url.encodedPath)
        assertEquals("Bearer secret-token", request.headers["Authorization"])
    }

    @Test
    fun `a reconnected stream replays every topic once, since nothing is replayed by the server`() {
        server.enqueue(stream("ready" to """{"topics":[]}"""))
        server.enqueue(stream("ready" to """{"topics":[]}""", "change" to """{"topics":["sync"]}"""))
        val got = events(EventsClient(http), 4)
        assertEquals(listOf("ready", "change", "ready", "change"), got.map { it.event })
        assertEquals(EventsClient.ALL_TOPICS_JSON, got[1].data)
        assertEquals("""{"topics":["sync"]}""", got[3].data)
        assertEquals(2, server.requestCount)
    }

    @Test
    fun `stopping a stream cancels the call and leaves closing the body to the reader`() {
        // The server sends `ready`, then holds the stream open: the reader is blocked in a socket read when the
        // collector stops. Closing the body under that read (instead of cancelling the call) is the race that made a
        // later read throw IllegalStateException("closed") from okio.
        val release = CountDownLatch(1)
        server.enqueue(
            MockResponse.Builder()
                .addHeader("Content-Type", "text/event-stream")
                .body(HeldOpenBody("event: ready\ndata: {\"topics\":[]}\n\n", release))
                .build()
        )
        val probe = BodyProbe()
        val probed = BentoHttp(client.newBuilder().addInterceptor(probe).build(), { ready })
        try {
            val got = events(EventsClient(probed, streamReadTimeoutMs = 5_000), 1)
            assertEquals(listOf("ready"), got.map { it.event })
        } finally {
            release.countDown()
        }
        assertTrue("the reader closes the body", probe.closed)
        assertFalse("the body was closed under a read in progress", probe.closedWhileReading)
    }

    @Test
    fun `failing streams back off, then fall back to polling`() {
        val jobs = AtomicInteger()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse = when (request.url.encodedPath) {
                "/api/events" -> MockResponse.Builder().code(
                    404
                ).body("""{"error":{"code":"not_found","message":"x"}}""").build()

                "/api/jobs" -> MockResponse.Builder().body("""{"items":[],"n":${jobs.incrementAndGet()}}""").build()

                else -> MockResponse.Builder().body("{}").build()
            }
        }
        val client = EventsClient(http, pollMs = 10, backoff = Backoff(initialMs = 10, maxMs = 20), maxFailures = 2)
        val got = events(client, 1)
        assertEquals(EventsClient.CHANGED, got.single().event)
        assertTrue(jobs.get() >= 2)
    }

    @Test
    fun `backoff starts at the server hint and doubles up to the cap`() {
        val backoff = Backoff(initialMs = 1_000, maxMs = 30_000)
        assertEquals(1_000, backoff.delayFor(1, null))
        assertEquals(3_000, backoff.delayFor(1, 3_000))
        assertEquals(6_000, backoff.delayFor(2, 3_000))
        assertEquals(30_000, backoff.delayFor(9, 3_000))
    }

    @Test
    fun `the parser keeps the retry hint`() {
        val parser = SseParser()
        parser.line("retry: 3000")
        parser.line("retry: nope")
        assertEquals(3_000L, parser.retryMs)
    }

    /** Writes [head], then keeps the connection open (the declared length is never reached) until [release]. */
    private class HeldOpenBody(private val head: String, private val release: CountDownLatch) : MockResponseBody {
        override val contentLength: Long = head.length + HELD_BYTES

        override fun writeTo(sink: BufferedSink) {
            sink.writeUtf8(head).flush()
            release.await(HOLD_SECONDS, TimeUnit.SECONDS)
        }
    }

    /** Records whether the response body was closed, and whether that happened while another thread was reading it. */
    private class BodyProbe : Interceptor {
        private val reads = AtomicInteger()

        @Volatile var closed = false

        @Volatile var closedWhileReading = false

        override fun intercept(chain: Interceptor.Chain): Response {
            val response = chain.proceed(chain.request())
            val body = response.body
            val source = object : ForwardingSource(body.source()) {
                override fun read(sink: Buffer, byteCount: Long): Long {
                    reads.incrementAndGet()
                    try {
                        return super.read(sink, byteCount)
                    } finally {
                        reads.decrementAndGet()
                    }
                }

                override fun close() {
                    if (reads.get() > 0) closedWhileReading = true
                    closed = true
                    super.close()
                }
            }
            val probed = source.buffer().asResponseBody(body.contentType(), body.contentLength())
            return response.newBuilder().body(probed).build()
        }
    }

    private companion object {
        const val HELD_BYTES = 1_000L
        const val HOLD_SECONDS = 10L
    }
}
