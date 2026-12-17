package dev.bento.engine.bridge

import dev.bento.engine.ffi.ContentImports as FfiContentImports
import dev.bento.engine.ffi.DeviceConditions as FfiDeviceConditions
import dev.bento.engine.ffi.HostBridgeException
import dev.bento.engine.ffi.HostBridges
import dev.bento.engine.ffi.MediaStoreSource as FfiMediaStoreSource
import dev.bento.engine.ffi.MediaTools as FfiMediaTools
import dev.bento.engine.ffi.Notifier as FfiNotifier
import dev.bento.engine.ffi.Ocr as FfiOcr

/**
 * The [BridgeSet] as the `bento-ffi` foreign traits passed to `configure` (`engine/bridges.rs`). Each adapter only
 * forwards to the existing bridge and turns its failures into [HostBridgeException.Failed] with the bridge
 * error codes.
 */
fun BridgeSet.toHostBridges(): HostBridges = HostBridges(
    mediaTools = RustMediaTools(mediaTools),
    ocr = RustOcr(ocr),
    mediaStore = RustMediaStoreSource(mediaStore),
    conditions = RustDeviceConditions(conditions),
    notifier = RustNotifier(notifier),
    contentImports = RustContentImports(contentImports)
)

/**
 * Runs a bridge call for Rust: a [BridgeException] keeps its code (Rust reduces the reason to the code before any
 * log), any other exception becomes `io` with no reason, so no stack trace or host path crosses the boundary.
 */
internal inline fun <T> hostCall(block: () -> T): T = try {
    block()
} catch (failed: HostBridgeException) {
    throw failed
} catch (bridge: BridgeException) {
    throw HostBridgeException.Failed(bridge.code, bridge.message.orEmpty())
} catch (interrupted: InterruptedException) {
    Thread.currentThread().interrupt()
    throw HostBridgeException.Failed(BridgeException.CANCELLED, "")
} catch (other: Exception) {
    throw HostBridgeException.Failed(BridgeException.IO, "")
}

internal class RustMediaTools(private val bridge: MediaTools) : FfiMediaTools {
    override fun thumbnail(source: String, output: String, maxSide: Int, quality: Int, format: String): String =
        hostCall { bridge.thumbnail(source, output, maxSide, quality, format) }

    override fun videoFrame(source: String, output: String, maxSide: Int, quality: Int, atMs: Long): String =
        hostCall { bridge.videoFrame(source, output, maxSide, quality, atMs) }

    override fun pdfPage(source: String, output: String, page: Int, maxSide: Int): String =
        hostCall { bridge.pdfPage(source, output, page, maxSide) }

    override fun metadata(source: String, mime: String): String = hostCall { bridge.metadata(source, mime) }

    override fun transcodeVideo(source: String, output: String, spec: String, timeoutMs: Long): String =
        hostCall { bridge.transcodeVideo(source, output, spec, timeoutMs) }
}

internal class RustOcr(private val bridge: Ocr) : FfiOcr {
    override fun available(): Boolean = hostCall { bridge.available() }

    override fun recognize(source: String, maxSide: Int): String = hostCall { bridge.recognize(source, maxSide) }
}

internal class RustMediaStoreSource(private val bridge: MediaStoreSource) : FfiMediaStoreSource {
    override fun access(): String = hostCall { bridge.access() }

    override fun buckets(): String = hostCall { bridge.buckets() }

    override fun scan(bucketId: String, afterMediaId: Long, limit: Int): String =
        hostCall { bridge.scan(bucketId, afterMediaId, limit) }

    override fun changes(sinceGeneration: Long, limit: Int): String =
        hostCall { bridge.changes(sinceGeneration, limit) }

    override fun mediaChanges(sinceGeneration: Long): String = hostCall { bridge.media_changes(sinceGeneration) }

    override fun exists(mediaIds: String): String = hostCall { bridge.exists(mediaIds) }

    override fun openFd(uri: String, requireOriginal: Boolean): Int = hostCall { bridge.openFd(uri, requireOriginal) }
}

internal class RustDeviceConditions(private val bridge: DeviceConditions) : FfiDeviceConditions {
    override fun snapshot(): String = hostCall { bridge.snapshot() }

    override fun timeZoneId(): String = hostCall { bridge.time_zone_id() }
}

internal class RustNotifier(private val bridge: Notifier) : FfiNotifier {
    override fun emit(event: String, payloadJson: String) = hostCall { bridge.emit(event, payloadJson) }
}

internal class RustContentImports(private val bridge: ContentImports) : FfiContentImports {
    override fun describe(handle: Long): String = hostCall { bridge.describe(handle) }

    override fun adopt(handle: Long): Int = hostCall { bridge.adopt(handle) }

    override fun openDocument(uri: String): Int = hostCall { bridge.openDocument(uri) }
}
