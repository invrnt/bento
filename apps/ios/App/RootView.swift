import BentoDesign
import BentoEngine
import SwiftUI

/// The person's theme choice (Ajustes › Apariencia), like `bento:theme` on the web: system by default.
enum AppTheme: String, CaseIterable {
    case system, light, dark

    var colorScheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// Boot screen while the engine starts, then the app shell. The boot screen stays when the engine cannot start, so
/// its state (and the `engine-degraded` identifier) remains visible.
struct RootView: View {
    let model: AppModel
    @AppStorage("bento.theme") private var theme: AppTheme = .system
    @State private var showsShell = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if model.settings.resetDone {
                ResetDoneView()
                    .transition(.opacity)
                    .zIndex(2)
            } else if showsShell {
                // Onboarding gate: first run, joining and the reconnect / removed screens (Features/Onboarding).
                Group {
                    if let services = model.onboardingServices {
                        StartRoot(services: services, gate: model.gate) { AppShell(model: model) }
                    } else {
                        AppShell(model: model)
                    }
                }
                .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.985)))
            } else if isKeyLost, let engine = model.engine {
                KeyLostView(engine: engine)
                    .transition(.opacity)
            } else {
                BootView(model: model)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 1.04)))
                    .zIndex(1)
            }
        }
        .bentoAppLock()
        .preferredColorScheme(theme.colorScheme)
        // Pairing and invitation links, also the one that launched the app (Features/Links).
        .environment(model.links)
        .onOpenURL { model.links.open($0) }
        .onChange(of: isReady, initial: true) { _, ready in
            guard ready, !showsShell else { return }
            Task {
                // Long enough to read "Motor listo"; the engine is already serving by now.
                try? await Task.sleep(for: .milliseconds(reduceMotion ? 250 : 650))
                withAnimation(reduceMotion ? .easeOut(duration: BentoDuration.fast)
                    : .spring(response: 0.55, dampingFraction: 0.9)) {
                    showsShell = true
                }
            }
        }
    }

    private var isReady: Bool {
        if case .ready = model.engine?.state { true } else { false }
    }

    private var isKeyLost: Bool { model.engine?.state == .degraded(.keyLost) }
}
