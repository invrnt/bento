package dev.bento.engine

import androidx.tracing.trace
import dev.bento.engine.bridge.BridgeSet
import dev.bento.engine.bridge.toHostBridges
import dev.bento.engine.ffi.ConfiguredSummary
import dev.bento.engine.ffi.EngineException
import dev.bento.engine.ffi.HostBridges
import dev.bento.engine.ffi.MigrationReport
import dev.bento.engine.ffi.StopReport
import dev.bento.engine.ffi.WorkerRunReport
import dev.bento.engine.ffi.WorkerStartReport
import dev.bento.engine.ffi.EngineConfig as FfiEngineConfig
import dev.bento.engine.ffi.EngineStatus as FfiEngineStatus
import dev.bento.engine.ffi.WorkerMode as FfiWorkerMode
import dev.bento.engine.ffi.configure as ffiConfigure
import dev.bento.engine.ffi.migrate as ffiMigrate
import dev.bento.engine.ffi.onEvent as ffiOnEvent
import dev.bento.engine.ffi.runWorkerUntil as ffiRunWorkerUntil
import dev.bento.engine.ffi.startApi as ffiStartApi
import dev.bento.engine.ffi.startWorker as ffiStartWorker
import dev.bento.engine.ffi.status as ffiStatus
import dev.bento.engine.ffi.stop as ffiStop
import dev.bento.engine.ffi.warmUp as ffiWarmUp

/**
 * [EngineRuntime] over the Rust engine (`bento-ffi` through uniffi), with the semantics of the Chaquopy runtime:
 * every call blocks on the engine thread except [onEvent], which is a thread-safe hand-off. Migrations are embedded
 * in the library, so [EngineConfig.migrationsDir] is ignored.
 */
class RustEngineRuntime internal constructor(
    private val bridges: BridgeSet,
    private val ffi: EngineFfi
) : EngineRuntime {
    constructor(bridges: BridgeSet) : this(bridges, GeneratedEngineFfi)

    /** Warm-up stage timings reported by the engine (`{stages_ms, engine, version, real_engine}`). */
    @Volatile
    var warmUpReport: String? = null
        private set

    override fun warmUp() {
        if (warmUpReport != null) return
        warmUpReport = ffi.warmUp()
    }

    override fun configure(config: EngineConfig, wrappingKey: ByteArray) {
        val hostBridges = bridges.toHostBridges()
        call { ffi.configure(ffiConfig(config), wrappingKey, hostBridges) }
    }

    override fun migrate(): MigrationResult {
        val report = call { ffi.migrate() }
        return MigrationResult(
            from = report.fromRevision,
            to = report.toRevision,
            ran = report.ran,
            ms = report.ms.toLong()
        )
    }

    override fun startWorker(mode: WorkerMode) {
        call { ffi.startWorker(mode.toFfi()) }
    }

    override fun startApi(credentials: ApiCredentials): Int =
        call { ffi.startApi(credentials.token, credentials.serverKey) }

    override fun runWorkerUntil(deadlineEpochMs: Long, kinds: List<String>?): WorkerRunResult {
        val report = call { ffi.runWorkerUntil(deadlineEpochMs, kinds) }
        return WorkerRunResult(
            ran = report.ran.toInt(),
            remaining = report.remaining?.toInt() ?: 0,
            nextEligibleAtEpochMs = report.nextEligibleAt,
            stoppedReason = runCatching { WorkerRunResult.StopReason.valueOf(report.stoppedReason.uppercase()) }
                .getOrDefault(WorkerRunResult.StopReason.ERROR)
        )
    }

    override fun stop(timeoutMs: Long) {
        if (warmUpReport == null) return // the library was never loaded: nothing runs
        call { ffi.stop(timeoutMs) }
    }

    override fun onEvent(kind: String, payloadJson: String) {
        call { ffi.onEvent(kind, payloadJson) }
    }

    override fun status(): EngineStatus {
        val status = call { ffi.status() }
        return EngineStatus(
            apiPort = status.apiPort,
            worker = status.worker,
            telegram = status.telegram,
            lastError = status.lastError
        )
    }

    private inline fun <T> call(block: () -> T): T = try {
        block()
    } catch (error: EngineException) {
        throw error.toCallException()
    }

    internal companion object {
        /** The `configure` record from the same values the Python engine received (`migrations_dir` dropped). */
        fun ffiConfig(config: EngineConfig): FfiEngineConfig {
            val values = EngineConfigWire.values(config)
            fun text(key: String): String? = values[key] as String?
            return FfiEngineConfig(
                dataDir = config.dataDir,
                platform = EngineConfigWire.PLATFORM,
                noBackupDir = text("no_backup_dir"),
                cacheDir = text("cache_dir"),
                environment = text("environment"),
                storageBackend = text("storage_backend"),
                telegramApiId = text("telegram_api_id"),
                telegramApiHash = text("telegram_api_hash"),
                relayUrl = text("relay_url"),
                siteUrl = text("site_url"),
                appVersion = text("app_version"),
                deviceNameDefault = text("device_name_default"),
                migrationsDir = null,
                fakeTelegramDir = text("fake_telegram_dir"),
                fakeTelegramUrl = text("fake_telegram_url"),
                settings = EngineConfigWire.settings(config)
            )
        }

        fun WorkerMode.toFfi(): FfiWorkerMode = when (this) {
            WorkerMode.FULL -> FfiWorkerMode.FULL
            WorkerMode.DRAIN -> FfiWorkerMode.DRAIN
        }
    }
}

/**
 * A failed engine entrypoint, as the Chaquopy runtime surfaced it (a `RuntimeException` whose message starts with
 * the Python exception class). [reason] never contains secrets.
 */
class EngineCallException(val kind: Kind, val reason: String, cause: Throwable? = null) :
    RuntimeException("${kind.pythonName}: $reason", cause) {
    enum class Kind(val pythonName: String) {
        /** Invalid input, or a configuration different from the active one. */
        CONFIG("EngineConfigError"),

        /** An entrypoint called out of order. */
        STATE("EngineStateError"),

        /** Any other backend failure (a domain error code). */
        RUNTIME("EngineRuntimeError")
    }
}

internal fun EngineException.toCallException(): EngineCallException = when (this) {
    is EngineException.Config -> EngineCallException(EngineCallException.Kind.CONFIG, reason, this)
    is EngineException.State -> EngineCallException(EngineCallException.Kind.STATE, reason, this)
    is EngineException.Runtime -> EngineCallException(EngineCallException.Kind.RUNTIME, reason, this)
}

/** Seam over the generated top-level functions, so JVM tests run without the native library. */
internal interface EngineFfi {
    fun warmUp(): String

    fun configure(config: FfiEngineConfig, wrappingKey: ByteArray, bridges: HostBridges): ConfiguredSummary

    fun migrate(): MigrationReport

    fun startWorker(mode: FfiWorkerMode): WorkerStartReport

    fun startApi(token: String, serverKey: String): Int

    fun runWorkerUntil(deadlineEpochMs: Long, kinds: List<String>?): WorkerRunReport

    fun stop(timeoutMs: Long): StopReport

    fun onEvent(kind: String, payloadJson: String): Boolean

    fun status(): FfiEngineStatus
}

/** The real calls; the first one loads `libbento_ffi.so` through JNA. */
internal object GeneratedEngineFfi : EngineFfi {
    override fun warmUp(): String = trace("bento.engine.warmUp") { ffiWarmUp() }

    override fun configure(config: FfiEngineConfig, wrappingKey: ByteArray, bridges: HostBridges): ConfiguredSummary =
        trace("bento.engine.configure") { ffiConfigure(config, wrappingKey, bridges) }

    override fun migrate(): MigrationReport = trace("bento.engine.migrate") { ffiMigrate() }

    override fun startWorker(mode: FfiWorkerMode): WorkerStartReport =
        trace("bento.engine.startWorker") { ffiStartWorker(mode) }

    override fun startApi(token: String, serverKey: String): Int =
        trace("bento.engine.startApi") { ffiStartApi(token, serverKey) }

    override fun runWorkerUntil(deadlineEpochMs: Long, kinds: List<String>?): WorkerRunReport =
        ffiRunWorkerUntil(deadlineEpochMs, kinds)

    override fun stop(timeoutMs: Long): StopReport = ffiStop(timeoutMs)

    override fun onEvent(kind: String, payloadJson: String): Boolean = ffiOnEvent(kind, payloadJson)

    override fun status(): FfiEngineStatus = ffiStatus()
}
