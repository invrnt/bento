package dev.bento.engine

import dev.bento.engine.bridge.BridgeSet
import dev.bento.engine.bridge.ContentImports
import dev.bento.engine.bridge.DeviceConditions
import dev.bento.engine.bridge.MediaStoreSource
import dev.bento.engine.bridge.MediaTools
import dev.bento.engine.bridge.Notifier
import dev.bento.engine.bridge.Ocr
import dev.bento.engine.ffi.ConfiguredSummary
import dev.bento.engine.ffi.EngineConfig as FfiEngineConfig
import dev.bento.engine.ffi.EngineException
import dev.bento.engine.ffi.EngineStatus as FfiEngineStatus
import dev.bento.engine.ffi.HostBridges
import dev.bento.engine.ffi.MigrationReport
import dev.bento.engine.ffi.StopReport
import dev.bento.engine.ffi.WorkerMode as FfiWorkerMode
import dev.bento.engine.ffi.WorkerRunReport
import dev.bento.engine.ffi.WorkerStartReport
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class RustEngineRuntimeTest {
    private class FakeFfi : EngineFfi {
        val calls = mutableListOf<String>()
        var failure: EngineException? = null
        var configured: Triple<FfiEngineConfig, ByteArray, HostBridges>? = null
        var runReport = WorkerRunReport(3, 2, 1_700_000_000_000L, "deadline", emptyMap())

        private fun record(call: String) {
            calls += call
            failure?.let { throw it }
        }

        override fun warmUp(): String {
            record("warmUp")
            return """{"stages_ms":{}}"""
        }

        override fun configure(
            config: FfiEngineConfig,
            wrappingKey: ByteArray,
            bridges: HostBridges
        ): ConfiguredSummary {
            record("configure")
            configured = Triple(config, wrappingKey.copyOf(), bridges)
            return ConfiguredSummary("android", "debug", "fake", emptyList())
        }

        override fun migrate(): MigrationReport {
            record("migrate")
            return MigrationReport(null, "0016", true, 12.7)
        }

        override fun startWorker(mode: FfiWorkerMode): WorkerStartReport {
            record("startWorker:$mode")
            return WorkerStartReport(mode.name.lowercase(), true)
        }

        override fun startApi(token: String, serverKey: String): Int {
            record("startApi")
            return 41_234
        }

        override fun runWorkerUntil(deadlineEpochMs: Long, kinds: List<String>?): WorkerRunReport {
            record("runWorkerUntil:$deadlineEpochMs:$kinds")
            return runReport
        }

        override fun stop(timeoutMs: Long): StopReport {
            record("stop:$timeoutMs")
            return StopReport(apiStopped = true, workerStopped = true)
        }

        override fun onEvent(kind: String, payloadJson: String): Boolean {
            record("onEvent:$kind")
            return true
        }

        override fun status(): FfiEngineStatus {
            record("status")
            return FfiEngineStatus(41_234, "full", "connected", null)
        }
    }

    private val ffi = FakeFfi()
    private val bridges = BridgeSet(
        mediaTools = object : MediaTools {
            override fun thumbnail(source: String, output: String, maxSide: Int, quality: Int, format: String) = "{}"

            override fun videoFrame(source: String, output: String, maxSide: Int, quality: Int, atMs: Long) = "{}"

            override fun pdfPage(source: String, output: String, page: Int, maxSide: Int) = "{}"

            override fun metadata(source: String, mime: String) = "{}"
        },
        ocr = object : Ocr {
            override fun available() = false

            override fun recognize(source: String, maxSide: Int) = "{}"
        },
        mediaStore = object : MediaStoreSource {
            override fun access() = "{}"

            override fun buckets() = "[]"

            override fun scan(bucketId: String, afterMediaId: Long, limit: Int) = "{}"

            override fun changes(sinceGeneration: Long, limit: Int) = "{}"

            @Suppress("ktlint:standard:function-naming")
            override fun media_changes(sinceGeneration: Long) = "{}"

            override fun exists(mediaIds: String) = "[]"

            override fun openFd(uri: String, requireOriginal: Boolean) = -1
        },
        conditions = object : DeviceConditions {
            override fun snapshot() = "{}"

            @Suppress("ktlint:standard:function-naming")
            override fun time_zone_id() = "UTC"
        },
        notifier = object : Notifier {
            override fun emit(event: String, payloadJson: String) = Unit
        },
        contentImports = object : ContentImports {
            override fun describe(handle: Long) = "{}"

            override fun adopt(handle: Long) = -1
        }
    )
    private val runtime = RustEngineRuntime(bridges, ffi)

    private fun config(debug: Map<String, String> = emptyMap()) = EngineConfig(
        dataDir = "/data/nb/bento",
        noBackupDir = "/data/nb",
        cacheDir = "/data/cache",
        environment = "debug",
        storageBackend = "fake",
        telegramApiId = "123",
        telegramApiHash = null,
        relayUrl = "https://relay.bento.example",
        siteUrl = "https://bento.example",
        appVersion = "0.1.0",
        deviceNameDefault = "Pixel",
        debugOptions = debug
    )

    private fun callFailure(block: () -> Unit): EngineCallException {
        try {
            block()
        } catch (error: EngineCallException) {
            return error
        }
        throw AssertionError("expected EngineCallException")
    }

    @Test
    fun `engine errors keep their class name and reason`() {
        val config = EngineException.Config("platform must be 'android'")
        ffi.failure = config
        val error = callFailure { runtime.configure(config(), ByteArray(32)) }
        assertEquals(EngineCallException.Kind.CONFIG, error.kind)
        assertEquals("EngineConfigError: platform must be 'android'", error.message)
        assertSame(config, error.cause)

        ffi.failure = EngineException.State("configure() must be called first")
        val state = callFailure { runtime.migrate() }
        assertEquals(EngineCallException.Kind.STATE, state.kind)
        assertEquals("EngineStateError: configure() must be called first", state.message)

        ffi.failure = EngineException.Runtime("migration_failed")
        val failed = callFailure { runtime.startApi(ApiCredentials("t".repeat(32), "k".repeat(32))) }
        assertEquals(EngineCallException.Kind.RUNTIME, failed.kind)
        assertEquals("migration_failed", failed.reason)
    }

    @Test
    fun `configure sends the wire values and every bridge`() {
        val key = ByteArray(32) { it.toByte() }
        runtime.configure(config(mapOf("fake_cloud_dir" to "/files/fake-cloud", "manual_login" to "true")), key)
        val (sent, sentKey, sentBridges) = checkNotNull(ffi.configured)
        assertEquals("android", sent.platform)
        assertEquals("/data/nb/bento", sent.dataDir)
        assertEquals("/data/cache", sent.cacheDir)
        assertEquals("123", sent.telegramApiId)
        assertNull(sent.telegramApiHash)
        assertEquals("/files/fake-cloud", sent.fakeTelegramDir)
        assertNull(sent.fakeTelegramUrl)
        assertEquals(mapOf("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN" to "1"), sent.settings)
        assertArrayEquals(key, sentKey)
        listOf(
            sentBridges.mediaTools,
            sentBridges.ocr,
            sentBridges.mediaStore,
            sentBridges.conditions,
            sentBridges.notifier,
            sentBridges.contentImports
        ).forEach { assertNotNull(it) }
    }

    @Test
    fun `results map to the runtime records`() {
        assertEquals(MigrationResult(from = null, to = "0016", ran = true, ms = 12), runtime.migrate())
        runtime.startWorker(WorkerMode.DRAIN)
        assertEquals("startWorker:DRAIN", ffi.calls.last())
        assertEquals(41_234, runtime.startApi(ApiCredentials("t".repeat(32), "k".repeat(32))))
        assertEquals(
            WorkerRunResult(3, 2, 1_700_000_000_000L, WorkerRunResult.StopReason.DEADLINE),
            runtime.runWorkerUntil(5L, listOf("thumbnail"))
        )
        assertEquals("runWorkerUntil:5:[thumbnail]", ffi.calls.last())
        ffi.runReport = WorkerRunReport(0, 4, null, "conditions", mapOf("charging" to 4L))
        assertEquals(
            WorkerRunResult(0, 4, null, WorkerRunResult.StopReason.CONDITIONS, mapOf("charging" to 4)),
            runtime.runWorkerUntil(5L, null)
        )
        ffi.runReport = WorkerRunReport(0, null, null, "exploded", emptyMap())
        assertEquals(
            WorkerRunResult(0, 0, null, WorkerRunResult.StopReason.ERROR),
            runtime.runWorkerUntil(5L, null)
        )
        assertEquals(EngineStatus(41_234, "full", "connected", null), runtime.status())
    }

    @Test
    fun `warm-up runs once and stop is skipped before it`() {
        runtime.stop(1_000L)
        assertTrue(ffi.calls.isEmpty())
        runtime.warmUp()
        runtime.warmUp()
        assertEquals(listOf("warmUp"), ffi.calls)
        assertNotNull(runtime.warmUpReport)
        runtime.stop(1_000L)
        assertEquals("stop:1000", ffi.calls.last())
    }

    @Test
    fun `events are handed over`() {
        runtime.onEvent("media_changed", """{"bucket_ids":["1"]}""")
        assertEquals("onEvent:media_changed", ffi.calls.last())
    }
}
