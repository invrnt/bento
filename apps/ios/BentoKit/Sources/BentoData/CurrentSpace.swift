import Foundation
import Observation

/// A space as every call needs it: its id, and what the chip shows before `GET /api/spaces` answers.
public struct SpaceRef: Codable, Sendable, Hashable {
    public static let personalID = "personal"
    /// `space` of a search over every space ("Todos mis espacios").
    public static let all = "all"
    public static let personal = SpaceRef(id: personalID)

    public var id: String
    public var name: String?
    public var color: String?

    public init(id: String, name: String? = nil, color: String? = nil) {
        self.id = id
        self.name = name
        self.color = color
    }

    public var isPersonal: Bool { id == Self.personalID }

    /// Nil in Mi espacio: what caches are named after. Requests carry `CurrentSpace.wire` instead.
    public var sharedID: String? { isPersonal ? nil : id }
}

/// What this phone remembers about spaces between starts, read before the first frame.
public protocol SpaceStore: AnyObject {
    var space: SpaceRef { get set }
    /// Shared spaces were on the last time the engine answered: the chip shows at once instead of popping in.
    var enabled: Bool { get set }
    /// The last choice of "Guardar en" when sharing to Bento.
    var shareSpace: SpaceRef { get set }
}

public final class InMemorySpaceStore: SpaceStore {
    public var space: SpaceRef
    public var enabled: Bool
    public var shareSpace: SpaceRef

    public init(space: SpaceRef = .personal, enabled: Bool = false, shareSpace: SpaceRef = .personal) {
        self.space = space
        self.enabled = enabled
        self.shareSpace = shareSpace
    }
}

/// `UserDefaults` (suite `dev.bento.spaces`) store.
public final class DefaultsSpaceStore: SpaceStore {
    private let defaults: UserDefaults

    public init(defaults: UserDefaults = UserDefaults(suiteName: "dev.bento.spaces") ?? .standard) {
        self.defaults = defaults
    }

    public var space: SpaceRef {
        get { read("current") }
        set { write(newValue, "current") }
    }

    public var enabled: Bool {
        get { defaults.bool(forKey: "enabled") }
        set { defaults.set(newValue, forKey: "enabled") }
    }

    public var shareSpace: SpaceRef {
        get { read("share") }
        set { write(newValue, "share") }
    }

    private func read(_ key: String) -> SpaceRef {
        defaults.data(forKey: key).flatMap { try? JSONDecoder().decode(SpaceRef.self, from: $0) } ?? .personal
    }

    private func write(_ value: SpaceRef, _ key: String) {
        defaults.set(try? JSONEncoder().encode(value), forKey: key)
    }
}

/// The space this phone is looking at (Android's `CurrentSpace`, `architecture/android-runtime.md` §8). Everything
/// that lists, searches, counts, creates or uploads reads `value` once, when it is asked, and stays bound to it: an
/// answer that arrives after a switch lands in the caches of the space it was asked for, never in the new one's.
/// Screens are rebuilt per space (`.id(currentSpace.value.id)`), which drops their selection, scroll and paging.
@MainActor
@Observable
public final class CurrentSpace {
    public private(set) var value: SpaceRef
    @ObservationIgnored private let store: SpaceStore
    @ObservationIgnored private var listeners: [(SpaceRef) -> Void] = []

    public init(store: SpaceStore = InMemorySpaceStore()) {
        self.store = store
        value = store.space
        enabled = store.enabled
    }

    /// Shared spaces are on (the last known answer until the engine gives a new one).
    public var enabled: Bool {
        didSet { store.enabled = enabled }
    }

    /// Where sharing saves unless the person chooses again: the last choice, Mi espacio without shared spaces.
    public var shareSpace: SpaceRef {
        get { enabled ? store.shareSpace : .personal }
        set { store.shareSpace = newValue }
    }

    /// The `space` / `space_id` of a request about `space`. While shared spaces are on it is always sent, Mi espacio
    /// and requests that name a folder included, so a mix-up is a `space_mismatch`. While they are off nothing is sent.
    public func wire(_ space: SpaceRef? = nil) -> String? {
        let space = space ?? value
        return enabled ? space.id : space.sharedID
    }

    /// Runs `listener` on every switch (not on a rename), before the screens of the new space ask for anything.
    public func onChange(_ listener: @escaping (SpaceRef) -> Void) {
        listeners.append(listener)
    }

    /// Switches to `next`, or takes its new name and color when it is already the current one.
    public func select(_ next: SpaceRef) {
        let previous = value
        guard next != previous else { return }
        store.space = next
        value = next
        if next.id != previous.id { listeners.forEach { $0(next) } }
    }

    /// Back to Mi espacio (sign-out, another vault, the space ended).
    public func reset() {
        select(.personal)
    }
}
