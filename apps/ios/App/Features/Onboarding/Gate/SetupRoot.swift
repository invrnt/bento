import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// Which setup flow is on screen.
enum SetupRoute: Hashable {
    case onboarding(OnboardingMode)
    /// `link`: a `bento://join` code to prefill; `choose`: start at "Tu nube ya existe"; `recovery`: at the kit.
    case join(link: String? = nil, choose: Bool = false, recovery: Bool = false)
    /// "Este teléfono se quitó de tu nube".
    case removed
}

/// How a setup flow ended, for its host.
enum SetupOutcome: Equatable {
    /// Onboarding or joining finished: show the library.
    case finished
    /// The person backed out (reconnect later, activate backup cancelled, removed › Ver mi biblioteca).
    case dismissed
}

/// Moves between onboarding and joining (Android `TrustDestinations`): "Ya uso Bento en otro dispositivo" opens the
/// join flow, a join that finds no cloud comes back to create one, and a sign-in that finds an existing cloud
/// continues with the join choice.
@MainActor
@Observable
final class SetupCoordinator {
    private(set) var route: SetupRoute
    private(set) var onboarding: OnboardingModel?
    private(set) var join: JoinModel?
    /// Relative depth of each route shown so far, so transitions know their direction.
    private(set) var depths: [SetupRoute: Int] = [:]

    @ObservationIgnored let services: TrustServices
    @ObservationIgnored let gate: AppGate
    @ObservationIgnored private let initial: SetupRoute
    @ObservationIgnored var onOutcome: (SetupOutcome) -> Void = { _ in }

    init(services: TrustServices, gate: AppGate, route: SetupRoute) {
        self.services = services
        self.gate = gate
        self.route = route
        initial = route
        build(route)
    }

    /// Nothing moved yet: the start router may still replace this screen with the library.
    var isPristine: Bool {
        guard route == initial else { return false }
        switch route {
        case .onboarding: return onboarding?.step == .welcome || onboarding?.step == .reconnect
        case .join: return [.checking, .entry, .choose].contains(join?.step ?? .checking)
        case .removed: return true
        }
    }

    func depth(of route: SetupRoute) -> Int { depths[route] ?? 0 }

    func show(_ next: SetupRoute, forward: Bool = true) {
        depths[next] = depth(of: route) + (forward ? 1 : -1)
        build(next)
        withBentoStepAnimation { route = next }
    }

    private func build(_ route: SetupRoute) {
        switch route {
        case let .onboarding(mode):
            let model = OnboardingModel(services: services, gate: gate, mode: mode)
            model.onExit = { [weak self] exit in self?.onboardingExit(exit, mode: mode) }
            // The previous flow stays in memory until it has slid out; only its polling stops.
            onboarding = model
            join?.signIn.stop()
        case let .join(link, choose, recovery):
            let model = JoinModel(services: services, gate: gate)
            model.onExit = { [weak self] exit in self?.joinExit(exit) }
            model.start(link: link, choose: choose, recovery: recovery)
            join = model
            onboarding?.signIn.stop()
        case .removed:
            break
        }
    }

    private func onboardingExit(_ exit: OnboardingExit, mode: OnboardingMode) {
        switch exit {
        case .finished: onOutcome(.finished)
        case .join: show(.join())
        case .existingVault: show(.join(choose: true))
        case .removedWhileAway: show(.removed)
        case .cancelled:
            if mode == .createVault { show(.join(choose: true), forward: false) } else { onOutcome(.dismissed) }
        }
    }

    private func joinExit(_ exit: JoinExit) {
        switch exit {
        case .done: onOutcome(.finished)
        case .createVault: show(.onboarding(.createVault))
        case .cancelled:
            // Back from the join flow opened on the welcome screen returns there; otherwise the host closes it.
            if case .onboarding = initial {
                show(initial, forward: false)
            } else if gate.store.cachedApp {
                onOutcome(.dismissed)
            } else {
                show(.onboarding(.firstRun), forward: false)
            }
        }
    }

    /// From "Este teléfono se quitó de tu nube".
    func rejoin() { show(.join()) }
    func rejoinWithRecovery() { show(.join(recovery: true)) }
    func keepBrowsing() { onOutcome(.dismissed) }
}

/// The setup flows as one screen. Present it as the root (first run, locked) or over the library (reconnect,
/// removed, activate backup).
struct SetupRoot: View {
    @Bindable var coordinator: SetupCoordinator

    var body: some View {
        SetupStepHost(step: coordinator.route, depth: coordinator.depth(of:)) { route in
            switch route {
            case .onboarding:
                if let onboarding = coordinator.onboarding {
                    OnboardingFlow(model: onboarding, services: coordinator.services)
                }
            case .join:
                if let join = coordinator.join {
                    JoinFlow(model: join)
                }
            case .removed:
                RemovedFromCloudView(onRejoin: coordinator.rejoin, onRecovery: coordinator.rejoinWithRecovery,
                                     onLater: coordinator.keepBrowsing)
            }
        }
        .background(BentoColor.surface.ignoresSafeArea())
    }
}

/// "Este teléfono se quitó de tu nube" (Android `DeviceRemovedScreen`): the library stays read-only; rejoin as a new
/// device from another one or with the recovery kit.
struct RemovedFromCloudView: View {
    let onRejoin: () -> Void
    let onRecovery: () -> Void
    let onLater: () -> Void

    var body: some View {
        SetupScaffold(
            "Este teléfono se quitó de tu nube",
            message: """
            Otro de tus dispositivos lo quitó, así que dejó de sincronizarse. Tu biblioteca sigue en este teléfono: no \
            se borró nada.
            """,
            hero: .icon("iphone.slash", .warning),
            onBack: onLater,
            backIcon: .close
        ) {
            Text("""
            Para volver a sincronizar, únelo otra vez desde otro dispositivo o con tu kit de recuperación. Bento lo \
            añadirá como un dispositivo nuevo.
            """)
            .bentoFont(.body)
            .foregroundStyle(BentoColor.inkMuted)
            .fixedSize(horizontal: false, vertical: true)
        } actions: {
            BentoButton("Volver a unirme", icon: .devices, variant: .primary, size: .large, fullWidth: true,
                        action: onRejoin)
                .accessibilityIdentifier("removed-rejoin")
            BentoButton("Usar mi kit de recuperación", icon: .key, size: .large, fullWidth: true, action: onRecovery)
            BentoButton("Ver mi biblioteca", variant: .ghost, fullWidth: true, action: onLater)
        }
    }
}

/// "Activar respaldo" from the library ("Probar sin cuenta"): Telegram sign-in and creating the cloud, then back to
/// Fotos. Present it full screen; `onClose` runs when it is done or cancelled.
struct ActivateBackupFlow: View {
    @State private var coordinator: SetupCoordinator
    let onClose: () -> Void

    init(services: TrustServices, gate: AppGate, onClose: @escaping () -> Void) {
        _coordinator = State(initialValue: SetupCoordinator(services: services, gate: gate,
                                                            route: .onboarding(.activateBackup)))
        self.onClose = onClose
    }

    var body: some View {
        SetupRoot(coordinator: coordinator)
            .onAppear { coordinator.onOutcome = { _ in onClose() } }
    }
}

#Preview("Removed") {
    RemovedFromCloudView(onRejoin: {}, onRecovery: {}, onLater: {})
}
