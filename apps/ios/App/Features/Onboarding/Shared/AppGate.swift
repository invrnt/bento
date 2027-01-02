import BentoAPI
import Foundation
import Observation

/// What the app shows at start (product/android.md §4.1, §11; Android `Gate`, web `useAppGate`), decided from
/// `GET /api/vault` and the "Probar sin cuenta" choice.
enum Gate: Equatable, Sendable {
    /// Bienvenida.
    case firstRun
    /// This phone was in a cloud and lost its Telegram session: reconnect, the library stays visible.
    case reconnect
    /// Another device removed this phone: read-only library and `Volver a unirme`.
    case removed
    /// The account has a cloud but this phone has no keys yet: join (pair, ask, or recovery code).
    case locked
    /// The library.
    case app

    /// Pure decision (Android `decideGate`). An unreadable status never blocks the library.
    static func decide(_ vault: VaultStatusResponse?, localChosen: Bool) -> Gate {
        switch vault?.state {
        case "signed_out":
            if localChosen { return .app }
            switch vault?.reason {
            case "session_closed": return .reconnect
            case "device_removed": return .removed
            default: return .firstRun
            }
        case "no_vault":
            return localChosen ? .app : .firstRun
        case "locked":
            return vault?.reason == "device_removed" ? .removed : .locked
        default:
            // local_only, bootstrapping, ready.
            return .app
        }
    }

    /// The library sits under these gates (the reconnect and removed screens are shown over it).
    var showsLibrary: Bool { self == .app || self == .reconnect || self == .removed }
}

/// Two booleans read before the first frame so a returning person lands in the library at once (principle 1,
/// "never opens to a spinner"). Nothing secret.
struct GateStore {
    private static let appKey = "bento.gate.app"
    private static let localKey = "bento.gate.local_mode"
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The last decision was the library.
    var cachedApp: Bool {
        get { defaults.bool(forKey: Self.appKey) }
        nonmutating set { defaults.set(newValue, forKey: Self.appKey) }
    }

    /// "Probar sin cuenta": the person chose not to connect Telegram on this phone.
    var localMode: Bool {
        get { defaults.bool(forKey: Self.localKey) }
        nonmutating set { defaults.set(newValue, forKey: Self.localKey) }
    }

    func reset() {
        defaults.removeObject(forKey: Self.appKey)
        defaults.removeObject(forKey: Self.localKey)
    }
}

/// Resolves the gate against the engine and remembers whether it was the library (Android `AppGateResolver`).
@MainActor
@Observable
final class AppGate {
    @ObservationIgnored let store: GateStore

    init(store: GateStore = GateStore()) {
        self.store = store
    }

    /// Instant guess for the first frame.
    var cached: Gate { store.cachedApp ? .app : .firstRun }

    /// The gate and whether `/vault` still says `bootstrapping`; `nil` when the status could not be read.
    func resolve(_ api: BentoEndpoints) async -> (gate: Gate, bootstrapping: Bool)? {
        guard let status = await trustCall({ try await api.vaultStatus() }).value else { return nil }
        let gate = Gate.decide(status, localChosen: store.localMode)
        store.cachedApp = gate.showsLibrary
        return (gate, status.state == "bootstrapping")
    }

    /// The gate, then its corrections while `/vault` is `bootstrapping` (every 2 s, up to a minute): after a lost
    /// session the engine pulls once before it says `ready`, and a removal found by that pull turns the gate into
    /// `.removed` (api/android-endpoints.md §11 Removed devices). Ends when the calling task is cancelled.
    func follow(_ api: BentoEndpoints, onGate: @MainActor (Gate?) -> Void) async {
        guard var current = await resolve(api) else {
            onGate(nil)
            return
        }
        onGate(current.gate)
        var waited = 0
        while current.bootstrapping, waited < 60_000, !Task.isCancelled {
            await trustPause(milliseconds: 2_000)
            waited += 2_000
            guard let next = await resolve(api) else { continue }
            if next.gate != current.gate { onGate(next.gate) }
            current = next
        }
    }

    func chooseLocalMode() {
        store.localMode = true
        store.cachedApp = true
    }

    /// Finished onboarding or joined: the library is the start destination from now on.
    func finishedSetup() {
        store.localMode = false
        store.cachedApp = true
    }
}
