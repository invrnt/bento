import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// A setup flow shown over the library (reconnect, removed).
struct SetupCover: Identifiable {
    let id = UUID()
    let coordinator: SetupCoordinator
}

/// App start routing (product/android.md §1 "Instant", §4.1, §11; Android `StartRouter`). The first frame uses the
/// cached guess; when the engine answers, `apply` corrects the root only if the person has not moved yet, and shows
/// the reconnect / device-removed screens once per process over the visible library.
@MainActor
@Observable
final class StartRouter {
    enum Root {
        case shell
        case setup(SetupCoordinator)

        var isShell: Bool { if case .shell = self { true } else { false } }
    }

    private(set) var root: Root
    /// Changes with every new root, for the cross-fade.
    private(set) var rootID = 0
    var cover: SetupCover?

    @ObservationIgnored private let services: TrustServices
    @ObservationIgnored private let gate: AppGate
    @ObservationIgnored private var resolved = false
    @ObservationIgnored private var shownReconnect = false
    @ObservationIgnored private var shownRemoved = false

    init(services: TrustServices, gate: AppGate) {
        self.services = services
        self.gate = gate
        root = .shell
        if gate.cached != .app { root = .setup(makeCoordinator(.onboarding(.firstRun))) }
    }

    /// Follows `/vault` until it settles; ends when the calling task is cancelled.
    func follow() async {
        await gate.follow(services.api) { [weak self] gate in
            if let gate { self?.apply(gate) }
        }
    }

    func apply(_ gate: Gate) {
        let untouched: Bool = switch root {
        case .shell: !resolved
        case let .setup(coordinator): !resolved && coordinator.isPristine
        }
        let showsWelcome = showsFirstRunWelcome
        resolved = true
        switch gate {
        case .app:
            if untouched && showsWelcome { setRoot(.shell) }
        case .firstRun:
            if untouched && root.isShell { setRoot(.setup(makeCoordinator(.onboarding(.firstRun)))) }
        case .locked:
            if untouched { setRoot(.setup(makeCoordinator(.join(choose: true)))) }
        case .reconnect:
            if untouched && showsWelcome { setRoot(.shell) }
            if !shownReconnect && !inSetup {
                shownReconnect = true
                present(.onboarding(.reconnect))
            }
        case .removed:
            if untouched && showsWelcome { setRoot(.shell) }
            if !shownRemoved && !inSetup {
                shownRemoved = true
                present(.removed)
            }
        }
    }

    /// A pairing link: the join flow with its code filled in, in place of an untouched setup screen or over the
    /// library. It never joins by itself.
    func openJoin(link: String?) {
        if case let .setup(coordinator) = root {
            coordinator.show(.join(link: link))
        } else {
            present(.join(link: link))
        }
    }

    /// "Activar respaldo" and other setup flows opened from inside the app.
    func present(_ route: SetupRoute) {
        let coordinator = SetupCoordinator(services: services, gate: gate, route: route)
        coordinator.onOutcome = { [weak self] _ in self?.cover = nil }
        cover = SetupCover(coordinator: coordinator)
    }

    private var inSetup: Bool { !root.isShell || cover != nil }

    private var showsFirstRunWelcome: Bool {
        guard case let .setup(coordinator) = root else { return false }
        return coordinator.route == .onboarding(.firstRun)
    }

    private func makeCoordinator(_ route: SetupRoute) -> SetupCoordinator {
        let coordinator = SetupCoordinator(services: services, gate: gate, route: route)
        coordinator.onOutcome = { [weak self] _ in self?.setRoot(.shell) }
        return coordinator
    }

    private func setRoot(_ next: Root) {
        withBentoAnimation(.layer) {
            root = next
            rootID += 1
        }
    }
}

/// What `RootView` shows once the engine is ready: the library or a setup flow, with the reconnect and removed
/// screens over the library.
struct StartRoot<Shell: View>: View {
    let shell: () -> Shell
    @State private var router: StartRouter
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(services: TrustServices, gate: AppGate, @ViewBuilder shell: @escaping () -> Shell) {
        self.shell = shell
        _router = State(initialValue: StartRouter(services: services, gate: gate))
    }

    var body: some View {
        ZStack {
            switch router.root {
            case .shell:
                shell()
                    .id(router.rootID)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.985)))
            case let .setup(coordinator):
                SetupRoot(coordinator: coordinator)
                    .id(router.rootID)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 1.015)))
            }
        }
        .environment(router)
        .appLinkJoins(router)
        .fullScreenCover(item: $router.cover) { cover in
            SetupRoot(coordinator: cover.coordinator)
                .environment(router)
        }
        .task { await router.follow() }
    }
}
