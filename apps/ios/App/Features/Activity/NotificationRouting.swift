import BentoEngine
import Foundation
import Observation
import UIKit
import UserNotifications

/// Taps on Bento's notifications and the permission to show them. The app's `UNUserNotificationCenterDelegate`:
/// a tap leaves its `NotificationTarget` in `pending`, which the shell turns into a route (Actividad, Dispositivos,
/// the review of a new device…). Permission is asked only at a moment the person understands (turning on backup,
/// or from the card in Actividad), never at launch (`architecture/ios-runtime.md` §5).
@MainActor
@Observable
final class NotificationRouter: NSObject, UNUserNotificationCenterDelegate {
    /// Where the last tap leads; the shell consumes it.
    var pending: NotificationTarget?
    private(set) var authorization: UNAuthorizationStatus = .notDetermined

    /// Call once at launch, before the first scene finishes connecting, so a tap that launched the app is delivered.
    func install() {
        UNUserNotificationCenter.current().delegate = self
        Task { await refreshAuthorization() }
    }

    func refreshAuthorization() async {
        authorization = await withCheckedContinuation { continuation in
            UNUserNotificationCenter.current().getNotificationSettings { continuation.resume(returning: $0.authorizationStatus) }
        }
    }

    /// Asks the system once; later calls only read the answer. True when notifications may be shown.
    @discardableResult
    func requestIfNeeded() async -> Bool {
        await refreshAuthorization()
        if authorization == .notDetermined {
            _ = await BentoNotifications.requestAuthorization()
            await refreshAuthorization()
        }
        return [.authorized, .provisional, .ephemeral].contains(authorization)
    }

    /// Notifications are off in the system: the only way back is the app's page in Settings.
    func openSystemSettings() {
        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { UIApplication.shared.open(url) }
    }

    // MARK: UNUserNotificationCenterDelegate

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        guard let target = NotificationTarget(userInfo: response.notification.request.content.userInfo) else { return }
        await MainActor.run { self.pending = target }
    }

    /// In the foreground the notice still shows as a banner (the app may be on another screen), without sound.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list]
    }
}

extension NotificationTarget {
    /// The screen a tap opens, pushed on the current tab's stack.
    var route: AppRoute {
        switch self {
        case .activity, .spaces, .deviceRemoved: .activity
        case .backup: .settingsPage(.backup)
        case .storage: .settingsPage(.storage)
        case .recovery, .reconnect: .settingsPage(.account)
        case .devices, .pairingRequest: .devices
        case let .deviceReview(deviceID): .deviceReview(deviceID)
        }
    }
}
