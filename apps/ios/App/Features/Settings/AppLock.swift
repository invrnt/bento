import BentoDesign
import LocalAuthentication
import SwiftUI

/// Bloqueo de la app (Android's `AppLock`): Face ID, Touch ID or the phone's passcode before Bento shows anything,
/// at launch and after the chosen time away. The engine keeps working while the app is locked (backup, sync); the
/// lock only covers the interface. With "Ocultar contenido en el selector de apps" a plain cover hides the app's
/// content in the app switcher.
enum AppLockPrefs {
    static let enabledKey = "bento.lock.enabled"
    static let timeoutKey = "bento.lock.timeoutSeconds"
    static let hideKey = "bento.lock.hideInSwitcher"
    static let timeouts = [0, 60, 300, 900]

    /// Whether the phone has Face ID, Touch ID or a passcode set (the lock needs one of them).
    static var available: Bool {
        var error: NSError?
        return LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: &error)
    }

    /// Asks the system to confirm it is the owner. False when cancelled or failed.
    @MainActor
    static func authenticate(reason: String) async -> Bool {
        let context = LAContext()
        context.localizedCancelTitle = String(localized: "Cancelar")
        do {
            return try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)
        } catch {
            return false
        }
    }
}

/// Covers the app while it is locked or, when asked, while it is in the app switcher.
struct AppLockGate: ViewModifier {
    @AppStorage(AppLockPrefs.enabledKey) private var enabled = false
    @AppStorage(AppLockPrefs.timeoutKey) private var timeout = 0
    @AppStorage(AppLockPrefs.hideKey) private var hideInSwitcher = true
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var locked = UserDefaults.standard.bool(forKey: AppLockPrefs.enabledKey)
    @State private var leftAt: Date?
    @State private var unlocking = false

    func body(content: Content) -> some View {
        ZStack {
            content
                .accessibilityHidden(locked && enabled)
            if locked && enabled {
                LockedView(unlocking: unlocking, onUnlock: unlock)
                    .transition(.opacity)
                    .zIndex(3)
            } else if enabled && hideInSwitcher && scenePhase != .active {
                PrivacyCover()
                    .transition(.opacity)
                    .zIndex(2)
            }
        }
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: locked)
        .animation(.easeOut(duration: BentoDuration.fast), value: scenePhase)
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .background:
                if leftAt == nil { leftAt = .now }
                if enabled && timeout == 0 { locked = true }
            case .active:
                if enabled, let leftAt, Date.now.timeIntervalSince(leftAt) >= Double(timeout) { locked = true }
                leftAt = nil
                if locked && enabled { unlock() }
            default:
                break
            }
        }
        .onChange(of: enabled) { _, on in
            if !on { locked = false }
        }
        .task {
            if locked && enabled { unlock() }
        }
    }

    private func unlock() {
        guard !unlocking else { return }
        unlocking = true
        Task {
            let ok = await AppLockPrefs.authenticate(reason: String(localized: "Desbloquea para ver tu nube."))
            unlocking = false
            if ok {
                BentoHaptics.perform(.confirm)
                locked = false
            }
        }
    }
}

private struct LockedView: View {
    let unlocking: Bool
    let onUnlock: () -> Void

    var body: some View {
        VStack(spacing: BentoSpacing.s4) {
            Spacer()
            Image(systemName: "lock.fill")
                .font(.system(size: 34, weight: .semibold))
                .foregroundStyle(BentoColor.accentInk)
                .frame(width: 76, height: 76)
                .background(BentoColor.accentSoft, in: Circle())
                .accessibilityHidden(true)
            VStack(spacing: BentoSpacing.s1) {
                Text("Bento está bloqueado")
                    .bentoFont(.pageTitle)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                Text("Tus fotos siguen respaldándose.")
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.inkMuted)
            }
            .multilineTextAlignment(.center)
            Spacer()
            BentoButton("Desbloquear", variant: .primary, size: .large, fullWidth: true, isLoading: unlocking,
                        action: onUnlock)
                .accessibilityIdentifier("app-lock-unlock")
        }
        .padding(BentoSpacing.s6)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BentoColor.tray.ignoresSafeArea())
    }
}

/// What the app switcher shows instead of the person's photos.
private struct PrivacyCover: View {
    var body: some View {
        ZStack {
            BentoColor.tray.ignoresSafeArea()
            Image(systemName: "lock.fill")
                .font(.system(size: 30, weight: .semibold))
                .foregroundStyle(BentoColor.inkSubtle)
        }
        .accessibilityHidden(true)
    }
}

extension View {
    /// The app lock and the app switcher cover (Ajustes › General › Bloqueo de la app).
    func bentoAppLock() -> some View {
        modifier(AppLockGate())
    }
}
