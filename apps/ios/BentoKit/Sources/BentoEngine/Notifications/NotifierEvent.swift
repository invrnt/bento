import Foundation

/// The engine's semantic notifier events (`api/android-endpoints.md` §7), parsed the way Kotlin's `EngineEvent` does:
/// a malformed payload is `.unknown` and never throws back into the engine.
public enum NotifierEvent: Equatable, Sendable {
    public enum TransferKind: String, Sendable {
        case backup, upload, download, `import`, unknown
    }

    case transferProgress(kind: TransferKind, done: Int, total: Int, bytesDone: Int64, bytesTotal: Int64, paused: Bool)
    case transferFinished(kind: TransferKind, count: Int, failed: Int)
    case attention(code: String, count: Int)
    case pairingRequest(requestID: String, deviceName: String, platform: String)
    case newDevice(deviceID: String, name: String)
    case unknown(String)

    public static func parse(event: String, payloadJSON: String) -> NotifierEvent {
        guard let payload = BridgeJSON.decode(payloadJSON) as? [String: Any] else { return .unknown(event) }
        func int(_ key: String) -> Int { (payload[key] as? NSNumber)?.intValue ?? 0 }
        func long(_ key: String) -> Int64 { (payload[key] as? NSNumber)?.int64Value ?? 0 }
        func text(_ key: String) -> String? {
            switch payload[key] {
            case let value as String: value
            case let value as NSNumber: value.stringValue
            default: nil
            }
        }
        let kind = TransferKind(rawValue: text("kind")?.lowercased() ?? "") ?? .unknown
        switch event {
        case "transfer_progress":
            return .transferProgress(kind: kind, done: int("done"), total: int("total"), bytesDone: long("bytes_done"),
                                     bytesTotal: long("bytes_total"), paused: payload["paused"] as? Bool ?? false)
        case "transfer_finished":
            return .transferFinished(kind: kind, count: int("count"), failed: int("failed"))
        case "attention":
            guard let code = text("code") else { return .unknown(event) }
            return .attention(code: code, count: int("count"))
        case "pairing_request":
            guard let id = text("request_id"), let name = text("device_name"), let platform = text("platform") else {
                return .unknown(event)
            }
            return .pairingRequest(requestID: id, deviceName: name, platform: platform)
        case "new_device":
            guard let id = text("device_id"), let name = text("name") else { return .unknown(event) }
            return .newDevice(deviceID: id, name: name)
        default:
            return .unknown(event)
        }
    }
}

/// What to do with an event (pure; `BentoNotifications` renders it).
public enum NotificationDecision: Equatable, Sendable {
    case ignore
    /// In-app only: iOS has no ongoing progress notification (a Live Activity is stage 5 of ios-runtime.md).
    case progress(NotifierEvent)
    /// `summaryCount` > 0 posts "Listo: N fotos respaldadas".
    case finished(kind: NotifierEvent.TransferKind, summaryCount: Int)
    case attention(code: String, count: Int)
    case deviceRequest(requestID: String, deviceName: String)
    case deviceAdded(deviceID: String, name: String)
}

/// Coalescing, as Kotlin's `NotificationPolicy`: progress at most once per second (always on the first event and on
/// pause changes); a completion summary only after a backup that transferred files; attention at most once a day per
/// code, except the shared-space codes (each one is news the engine says once).
public final class NotificationPolicy: @unchecked Sendable {
    public static let progressInterval: TimeInterval = 1
    public static let attentionInterval: TimeInterval = 24 * 60 * 60

    private let lock = NSLock()
    private let clock: @Sendable () -> Date
    private var lastProgressAt: Date?
    private var lastPaused: Bool?
    private var attentionShownAt: [String: Date] = [:]

    public init(clock: @escaping @Sendable () -> Date = { Date() }) {
        self.clock = clock
    }

    public func decide(_ event: NotifierEvent) -> NotificationDecision {
        lock.withLock {
            let now = clock()
            switch event {
            case let .transferProgress(_, _, _, _, _, paused):
                let pauseChanged = lastPaused != paused
                if !pauseChanged, let last = lastProgressAt, now.timeIntervalSince(last) < Self.progressInterval {
                    return .ignore
                }
                lastProgressAt = now
                lastPaused = paused
                return .progress(event)
            case let .transferFinished(kind, count, failed):
                lastProgressAt = nil
                lastPaused = nil
                return .finished(kind: kind, summaryCount: kind == .backup ? max(0, count - failed) : 0)
            case let .attention(code, count):
                if let last = attentionShownAt[code], now.timeIntervalSince(last) < Self.attentionInterval,
                   !AttentionTopic.isSpace(code) {
                    return .ignore
                }
                attentionShownAt[code] = now
                return .attention(code: code, count: max(1, count))
            case let .pairingRequest(requestID, deviceName, _):
                return .deviceRequest(requestID: requestID, deviceName: deviceName)
            case let .newDevice(deviceID, name):
                return .deviceAdded(deviceID: deviceID, name: name)
            case .unknown:
                return .ignore
            }
        }
    }
}
