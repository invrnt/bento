import BentoFFI
import Foundation

/// Bridge `notifier`: the engine's semantic events (`api/android-endpoints.md` §7: `transfer_progress`, `attention`,
/// `pairing_request`, `new_device`, …). No user strings cross the bridge; the app turns events into its own localized
/// notifications and in-app state through `handler`.
public final class IOSNotifier: BentoFFI.Notifier, @unchecked Sendable {
    public typealias Handler = @Sendable (_ event: String, _ payloadJSON: String) -> Void
    private let lock = NSLock()
    private var handler: Handler?

    public init() {}

    public func setHandler(_ handler: Handler?) { lock.withLock { self.handler = handler } }

    public func emit(event: String, payloadJson: String) throws {
        let handler = lock.withLock { self.handler }
        handler?(event, payloadJson)
    }
}
