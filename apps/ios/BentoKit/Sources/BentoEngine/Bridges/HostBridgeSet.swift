import BentoFFI
import Foundation

/// The Swift host bridges handed to `configure` (the uniffi foreign traits of `bento-ffi/src/engine/bridges.rs`,
/// the same ones Android implements in Kotlin). A missing bridge disables its engine adapter.
public struct HostBridgeSet: Sendable {
    public var conditions: (any BentoFFI.DeviceConditions)?
    public var notifier: (any BentoFFI.Notifier)?
    public var mediaTools: (any BentoFFI.MediaTools)?
    public var ocr: (any BentoFFI.Ocr)?
    public var mediaStore: (any BentoFFI.MediaStoreSource)?
    public var contentImports: (any BentoFFI.ContentImports)?

    public init(
        conditions: (any BentoFFI.DeviceConditions)? = nil,
        notifier: (any BentoFFI.Notifier)? = nil,
        mediaTools: (any BentoFFI.MediaTools)? = nil,
        ocr: (any BentoFFI.Ocr)? = nil,
        mediaStore: (any BentoFFI.MediaStoreSource)? = nil,
        contentImports: (any BentoFFI.ContentImports)? = nil
    ) {
        self.conditions = conditions
        self.notifier = notifier
        self.mediaTools = mediaTools
        self.ocr = ocr
        self.mediaStore = mediaStore
        self.contentImports = contentImports
    }

    var ffi: BentoFFI.HostBridges {
        BentoFFI.HostBridges(mediaTools: mediaTools, ocr: ocr, mediaStore: mediaStore, conditions: conditions,
                             notifier: notifier, contentImports: contentImports)
    }
}

/// A bridge failure: `code` is one the engine knows (`unsupported`, `not_found`, `permission_denied`, `io`,
/// `cancelled`, `transcode_unsupported`). The reason never reaches the engine.
enum BridgeFailure {
    static func error(_ code: String) -> BentoFFI.HostBridgeError { .Failed(code: code, reason: "") }
}

enum BridgeJSON {
    static func encode(_ object: Any) throws -> String {
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return String(decoding: data, as: UTF8.self)
    }
}
