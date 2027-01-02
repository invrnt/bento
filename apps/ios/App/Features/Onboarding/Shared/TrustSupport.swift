import BentoAPI
import BentoDesign
import BentoEngine
import Foundation
import LocalAuthentication
import SwiftUI
import UIKit

/// What the onboarding, pairing and recovery screens talk to: the typed API and the binary routes (the Telegram
/// avatar). Built from `AppModel` (`// MARK: - Onboarding`); `nil` pieces mean the engine could not be set up.
struct TrustServices: Sendable {
    let api: BentoEndpoints
    let binary: BinaryEndpoints?

    init(api: BentoEndpoints, binary: BinaryEndpoints? = nil) {
        self.api = api
        self.binary = binary
    }
}

/// The result of one API call for a screen's state machine (Android's `attempt { }` → `Outcome`). Cancellation is
/// `.cancelled`, so callers can stop without treating it as a failure.
enum CallOutcome<Value> {
    case ok(Value)
    case failed(APIProblem)
    case cancelled

    var value: Value? {
        if case let .ok(value) = self { value } else { nil }
    }
}

/// Runs one API call on the main actor and folds its failure into an `APIProblem` (codes of `api/error-model.md`).
@MainActor
func trustCall<Value>(_ body: @MainActor () async throws -> Value) async -> CallOutcome<Value> {
    do {
        let value = try await body()
        return Task.isCancelled ? .cancelled : .ok(value)
    } catch {
        if error is CancellationError || Task.isCancelled || (error as? URLError)?.code == .cancelled {
            return .cancelled
        }
        return .failed(APIProblem(error))
    }
}

/// A pause that ends early (and quietly) when the task is cancelled.
func trustPause(milliseconds: Int) async {
    try? await Task.sleep(for: .milliseconds(milliseconds))
}

// MARK: - Devices

/// Platform names and icons for devices and pairing peers (Android `TrustDeviceLabels`, web `deviceLabels.ts`).
enum TrustDeviceLabels {
    static func platformName(_ platform: String?) -> String {
        switch platform?.lowercased() {
        case "linux": "Linux"
        case "macos": "macOS"
        case "windows": "Windows"
        case "android": "Android"
        case "ios": "iOS"
        default: String(localized: "Otro dispositivo")
        }
    }

    static func symbol(_ platform: String?) -> String {
        switch platform?.lowercased() {
        case "android", "ios": "iphone"
        case "macos": "laptopcomputer"
        case "linux", "windows": "desktopcomputer"
        default: "laptopcomputer.and.iphone"
        }
    }

    /// "Portátil de Ana · Linux": appends the platform unless the name already ends with it.
    static func displayName(_ name: String, platform: String?) -> String {
        let label = platformName(platform)
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return label }
        return trimmed.lowercased().hasSuffix(label.lowercased()) ? trimmed : "\(trimmed) · \(label)"
    }

    /// Desktops are "computador" in pairing copy (product/android.md §13a); phones keep "dispositivo".
    static func isComputer(_ platform: String?) -> Bool {
        ["linux", "macos", "windows"].contains(platform?.lowercased() ?? "")
    }
}

/// ISO timestamps from the API as calm, localized dates ("24 de noviembre de 2026").
enum TrustDates {
    static func parse(_ iso: String?) -> Date? {
        guard let iso, !iso.isEmpty else { return nil }
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = fractional.date(from: iso) { return date }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: iso)
    }

    static func long(_ iso: String?) -> String? {
        parse(iso).map(long)
    }

    static func long(_ date: Date) -> String {
        date.formatted(date: .long, time: .omitted)
    }

    /// Whole seconds until `iso`, never negative; `nil` when it cannot be read.
    static func secondsUntil(_ iso: String?, now: Date = Date()) -> Int? {
        parse(iso).map { max(0, Int($0.timeIntervalSince(now).rounded(.down))) }
    }
}

/// "0:42" for countdowns.
func trustClock(_ seconds: Int) -> String {
    let safe = max(0, seconds)
    return String(format: "%d:%02d", safe / 60, safe % 60)
}

// MARK: - Telegram

/// The Telegram app on this phone: login-token links, opening it to read the code, password help. `canOpen` needs
/// `tg` in `LSApplicationQueriesSchemes`; without it iOS answers `false` and the phone number stays the way in.
@MainActor
enum TelegramAppLink {
    private static let passwordHelp = URL(string: "https://telegram.org/faq#q-i-forgot-my-password")!

    static var isInstalled: Bool {
        guard let url = URL(string: "tg://") else { return false }
        return UIApplication.shared.canOpenURL(url)
    }

    /// Opens a `tg://login?token=…` link; `false` when no app took it.
    static func openLogin(_ link: String) async -> Bool {
        guard let url = URL(string: link) else { return false }
        return await UIApplication.shared.open(url)
    }

    /// Opens Telegram, where the login code arrives.
    @discardableResult
    static func open() async -> Bool {
        guard let url = URL(string: "tg://") else { return false }
        return await UIApplication.shared.open(url)
    }

    static func openPasswordHelp() {
        UIApplication.shared.open(passwordHelp)
    }
}

// MARK: - Device owner

/// Face ID, Touch ID or the passcode before this phone hands its keys to a new device (Android `DeviceAuth`). Needs
/// `NSFaceIDUsageDescription`. Without a passcode the phone has no lock to ask for, and the approval goes ahead.
@MainActor
enum DeviceOwnerCheck {
    static var hasLock: Bool {
        LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
    }

    static func confirm(reason: String) async -> Bool {
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else { return true }
        return (try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)) ?? false
    }
}

// MARK: - Settings

@MainActor
func trustOpenAppSettings() {
    if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
}

// MARK: - Previews

/// A transport for `#Preview`s: every call fails as if the engine were not running.
struct OnboardingPreviewTransport: APITransport {
    func send(_ request: APIRequest) async throws -> APIResponse {
        throw APIError.engineUnavailable
    }
}

extension TrustServices {
    static var preview: TrustServices { TrustServices(api: BentoEndpoints(transport: OnboardingPreviewTransport())) }
}
