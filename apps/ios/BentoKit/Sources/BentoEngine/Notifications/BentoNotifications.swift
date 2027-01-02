import Foundation
import UserNotifications

/// Where a tap on a notification leads. Travels in `userInfo` (`bento_target`, plus `request_id`/`device_id`), so
/// the app's `UNUserNotificationCenterDelegate` routes with `NotificationTarget(userInfo:)`.
public enum NotificationTarget: Equatable, Sendable {
    case activity, backup, reconnect, recovery, deviceRemoved, storage, devices, spaces
    case pairingRequest(requestID: String)
    case deviceReview(deviceID: String)

    var userInfo: [String: String] {
        switch self {
        case .activity: ["bento_target": "activity"]
        case .backup: ["bento_target": "backup"]
        case .reconnect: ["bento_target": "reconnect"]
        case .recovery: ["bento_target": "recovery"]
        case .deviceRemoved: ["bento_target": "device_removed"]
        case .storage: ["bento_target": "storage"]
        case .devices: ["bento_target": "devices"]
        case .spaces: ["bento_target": "spaces"]
        case let .pairingRequest(id): ["bento_target": "pairing_request", "request_id": id]
        case let .deviceReview(id): ["bento_target": "device_review", "device_id": id]
        }
    }

    public init?(userInfo: [AnyHashable: Any]) {
        switch userInfo["bento_target"] as? String {
        case "activity": self = .activity
        case "backup": self = .backup
        case "reconnect": self = .reconnect
        case "recovery": self = .recovery
        case "device_removed": self = .deviceRemoved
        case "storage": self = .storage
        case "devices": self = .devices
        case "spaces": self = .spaces
        case "pairing_request":
            guard let id = userInfo["request_id"] as? String else { return nil }
            self = .pairingRequest(requestID: id)
        case "device_review":
            guard let id = userInfo["device_id"] as? String else { return nil }
            self = .deviceReview(deviceID: id)
        default: return nil
        }
    }
}

/// What an `attention {code}` event is about (codes are the Activity item kinds; Kotlin's `AttentionTopic`).
enum AttentionTopic: Equatable {
    case signIn, recoveryKit, deviceRemoved, storageFull, uploadFailed, newDevice, space(String), generic

    static let spaceCodes: Set<String> = [
        "space_join_request", "space_joined", "space_member_joined", "space_removed", "space_closed",
        "space_key_changed", "space_keys_unreadable", "space_bulk_trash",
    ]

    static func isSpace(_ code: String) -> Bool { spaceCodes.contains(code) }

    static func of(_ code: String) -> AttentionTopic {
        switch code {
        case "session_revoked", "signed_out", "telegram_signed_out", "reconnect": .signIn
        case "recovery_kit": .recoveryKit
        case "device_removed": .deviceRemoved
        case "storage_full", "phone_storage_low", "storage_low": .storageFull
        case "upload_failed", "backup_failed": .uploadFailed
        case "new_device": .newDevice
        default: isSpace(code) ? .space(code) : .generic
        }
    }
}

/// One notification's words and destination (pure; tested per language).
public struct NotificationText: Equatable, Sendable {
    public var title: String
    public var body: String
    public var target: NotificationTarget
}

/// Notification copy per decision, from the String Catalog (the Android strings of `strings_activity.xml`).
struct NotificationContent {
    var strings = HostStrings()

    func backupSummary(count: Int) -> NotificationText {
        NotificationText(
            title: strings.plural("notif.backup.done", count),
            body: strings.text("notif.backup.done.text"),
            target: .backup
        )
    }

    func attention(code: String, count: Int) -> NotificationText {
        func text(_ key: String, _ target: NotificationTarget) -> NotificationText {
            NotificationText(title: strings.text("\(key).title"), body: strings.text("\(key).text"), target: target)
        }
        switch AttentionTopic.of(code) {
        case .signIn: return text("notif.signin", .reconnect)
        case .recoveryKit: return text("notif.kit", .recovery)
        case .deviceRemoved: return text("notif.removed", .deviceRemoved)
        case .storageFull: return text("notif.storage", .storage)
        case .uploadFailed:
            return NotificationText(title: strings.plural("notif.failed.title", count),
                                    body: strings.text("notif.failed.text"), target: .activity)
        case .newDevice:
            return NotificationText(title: strings.text("notif.newDevice.title"),
                                    body: strings.text("notif.device.review"), target: .devices)
        case let .space(code):
            let target: NotificationTarget = ["space_joined", "space_member_joined", "space_key_changed",
                                              "space_bulk_trash"].contains(code) ? .activity : .spaces
            return text("notif.\(code)", target)
        case .generic: return text("notif.attention", .activity)
        }
    }

    func pairingRequest(requestID: String, deviceName: String) -> NotificationText {
        NotificationText(title: strings.text("notif.pairing.title"),
                         body: strings.format("notif.pairing.text", deviceName),
                         target: .pairingRequest(requestID: requestID))
    }

    func deviceAdded(deviceID: String, name: String) -> NotificationText {
        NotificationText(title: strings.format("notif.deviceAdded.title", name),
                         body: strings.text("notif.device.review"), target: .deviceReview(deviceID: deviceID))
    }
}

/// Where notifications are posted (the system center, or a fake in tests).
public protocol NotificationPosting: Sendable {
    func post(identifier: String, thread: String, text: NotificationText, passive: Bool)
    func remove(identifiers: [String])
}

/// `UNUserNotificationCenter`: delivered notifications with the same identifier are replaced, which is the
/// coalescing the system offers. Posting without permission does nothing.
public struct SystemNotificationCenter: NotificationPosting {
    public init() {}

    public func post(identifier: String, thread: String, text: NotificationText, passive: Bool) {
        let content = UNMutableNotificationContent()
        content.title = text.title
        content.body = text.body
        content.threadIdentifier = thread
        content.userInfo = text.target.userInfo
        content.interruptionLevel = passive ? .passive : .active
        content.sound = passive ? nil : .default
        let request = UNNotificationRequest(identifier: identifier, content: content, trigger: nil)
        UNUserNotificationCenter.current().add(request, withCompletionHandler: nil)
    }

    public func remove(identifiers: [String]) {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: identifiers)
    }
}

/// Turns notifier events into local notifications (`api/android-endpoints.md` §7, the iOS side of Kotlin's
/// `TransferNotifier`/`NotificationPolicy`). No user strings come from the engine: titles and bodies are the app's,
/// in Spanish or English; device names are the only values from the payload. Progress is not posted (iOS has no
/// ongoing notification); it goes to `onProgress` for the in-app state.
///
/// Wire it as the notifier handler: `notifier.setHandler { notifications.handle(event: $0, payloadJSON: $1) }`.
public final class BentoNotifications: @unchecked Sendable {
    public typealias ProgressHandler = @Sendable (NotifierEvent) -> Void

    private let policy: NotificationPolicy
    private let center: any NotificationPosting
    private let content: NotificationContent
    private let lock = NSLock()
    private var onProgress: ProgressHandler?

    public convenience init() {
        self.init(center: SystemNotificationCenter())
    }

    init(center: any NotificationPosting, policy: NotificationPolicy = NotificationPolicy(),
         strings: HostStrings = HostStrings()) {
        self.center = center
        self.policy = policy
        content = NotificationContent(strings: strings)
    }

    public func setProgressHandler(_ handler: ProgressHandler?) { lock.withLock { onProgress = handler } }

    /// Asks for permission once, at a moment the person understands (after turning on backup), never at launch.
    public static func requestAuthorization() async -> Bool {
        (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .badge, .sound]))
            ?? false
    }

    public func handle(event: String, payloadJSON: String) {
        let parsed = NotifierEvent.parse(event: event, payloadJSON: payloadJSON)
        switch policy.decide(parsed) {
        case .ignore:
            return
        case let .progress(progress):
            lock.withLock { onProgress }?(progress)
        case let .finished(kind, summaryCount):
            lock.withLock { onProgress }?(parsed)
            guard kind == .backup, summaryCount > 0 else { return }
            center.post(identifier: "transfer.summary", thread: "transfers",
                        text: content.backupSummary(count: summaryCount), passive: true)
        case let .attention(code, count):
            center.post(identifier: Self.attentionID(code), thread: "attention",
                        text: content.attention(code: code, count: count), passive: false)
        case let .deviceRequest(requestID, deviceName):
            center.post(identifier: "device.request.\(requestID)", thread: "devices",
                        text: content.pairingRequest(requestID: requestID, deviceName: deviceName), passive: false)
        case let .deviceAdded(deviceID, name):
            center.post(identifier: "device.added.\(deviceID)", thread: "devices",
                        text: content.deviceAdded(deviceID: deviceID, name: name), passive: false)
        }
    }

    /// Takes down the notices of `codes`: what they were about was answered or is gone.
    public func clearAttention(codes: [String]) {
        center.remove(identifiers: codes.map(Self.attentionID))
    }

    static func attentionID(_ code: String) -> String { "attention.\(code)" }
}
