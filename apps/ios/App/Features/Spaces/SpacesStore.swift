import BentoAPI
import BentoData
import Foundation
import Observation

/// Values of `SpaceResponse.state`, `role` and `color`, and of a join's `state` (shared-spaces contract §4, §7).
enum SpaceValues {
    static let active = "active"
    static let left = "left"
    static let removed = "removed"
    static let closed = "closed"
    static let owner = "owner"
    static let colors = ["indigo", "shu", "green", "amber"]
    /// Joins that are over: they no longer show as pending in the switcher.
    static let finishedJoins: Set<String> = ["completed", "rejected", "expired", "cancelled", "failed"]
}

extension SpaceResponse {
    var isPersonal: Bool { id == SpaceRef.personalID }
    /// The space can no longer be opened here; it stays in the list until the person dismisses it.
    var hasEnded: Bool { [SpaceValues.left, SpaceValues.removed, SpaceValues.closed].contains(state) }
    /// The person left it or deleted it: nobody has to tell them.
    var endedByMe: Bool { state == SpaceValues.left || (state == SpaceValues.closed && isOwner) }
    var isBootstrapping: Bool { bootstrap != nil }
    var isOwner: Bool { role == SpaceValues.owner }
    var ref: SpaceRef { SpaceRef(id: id, name: name, color: color) }
    /// The dot of the switcher: a request to let in, an error, or a space somebody else ended.
    var needsAttention: Bool { pendingRequests > 0 || error != nil || (hasEnded && !endedByMe) }
    var isUsable: Bool { state == SpaceValues.active && !isBootstrapping }
}

extension SpaceJoinResponse {
    var isPending: Bool { !SpaceValues.finishedJoins.contains(state) }
}

/// What `GET /spaces` and `GET /spaces/joins` say.
struct SpacesSnapshot: Equatable {
    var spaces: [SpaceResponse]
    var limit: Int
    var canCreate: Bool
    var joins: [SpaceJoinResponse]

    var shared: [SpaceResponse] { spaces.filter { !$0.isPersonal } }
    var pendingJoins: [SpaceJoinResponse] { joins.filter(\.isPending) }
    var attention: Bool { shared.contains(where: \.needsAttention) }
    /// Shared spaces that can be opened, plus requests still under way: what the limit counts.
    var used: Int { shared.filter { !$0.hasEnded }.count + pendingJoins.count }

    func find(_ id: String) -> SpaceResponse? { spaces.first { $0.id == id } }
}

enum SpacesState: Equatable {
    /// Not answered yet: nothing is offered unless it was on the last time.
    case unknown
    /// `enabled: false`: the app behaves as if shared spaces did not exist.
    case disabled
    case ready(SpacesSnapshot)

    var snapshot: SpacesSnapshot? {
        if case let .ready(snapshot) = self { snapshot } else { nil }
    }
}

/// Something the person must be told about the space they were in.
enum SpaceNotice: Equatable {
    /// The space ended here; the app went back to Mi espacio.
    case unavailable(String?)
    /// The space on screen cannot be used yet; goes away by itself once it can.
    case notReady(String?)
    /// The space asked for could not be opened; the one on screen stays.
    case cannotOpen(String?)
}

/// Shared spaces (Android's `SpacesRepository`): the list that feeds the switcher and the one place that keeps
/// `CurrentSpace` honest when a space ends or is not ready. Nothing is asked until `start()`; after that the list
/// follows the `spaces` topic.
@MainActor
@Observable
final class SpacesStore {
    private(set) var state: SpacesState = .unknown
    private(set) var notice: SpaceNotice?
    /// Whether any entry point to shared spaces is shown (the last known answer until the engine gives a new one).
    private(set) var visible: Bool

    @ObservationIgnored private let api: BentoEndpoints
    @ObservationIgnored private let current: CurrentSpace
    @ObservationIgnored private let invalidations: Invalidations
    @ObservationIgnored private let errors: SpaceErrors
    @ObservationIgnored private var started = false
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private var tasks: [Task<Void, Never>] = []
    @ObservationIgnored private var retrying: Task<Void, Never>?

    /// The list is read a few more times while a space is not ready: the engine may not say when the keys arrive.
    private static let retryDelays: [Duration] = [.seconds(2), .seconds(5), .seconds(10), .seconds(30)]

    init(api: BentoEndpoints, current: CurrentSpace, invalidations: Invalidations, errors: SpaceErrors) {
        self.api = api
        self.current = current
        self.invalidations = invalidations
        self.errors = errors
        visible = current.enabled || !current.value.isPersonal
        current.onChange { [weak self] _ in self?.clearNotReady() }
    }

    func start() {
        guard !started else { return }
        started = true
        let changes = invalidations.changes(of: [.spaces, .account])
        tasks.append(Task { [weak self] in
            for await topics in changes {
                guard let self else { return }
                if topics.contains(.spaces) || self.syncing { await self.refresh() }
            }
        })
        let spaceErrors = errors.errors.stream()
        tasks.append(Task { [weak self] in
            for await error in spaceErrors {
                self?.handle(error)
            }
        })
        let recovered = errors.recovered.stream()
        tasks.append(Task { [weak self] in
            for await id in recovered {
                guard let self else { return }
                if id == self.current.value.id { self.clearNotReady() }
            }
        })
        Task { await refresh() }
    }

    var snapshot: SpacesSnapshot? { state.snapshot }

    /// The current space's entry in the list.
    var currentSpace: SpaceResponse? { snapshot?.find(current.value.id) }

    /// Reads the list and the joins. An error keeps what is on screen; `enabled: false` hides every entry point.
    @discardableResult
    func refresh() async -> APIProblem? {
        if state == .disabled { return nil }
        do {
            let list = try await api.listSpaces()
            guard list.enabled else {
                disable()
                return nil
            }
            let joins = (try? await api.listSpaceJoins().items) ?? state.snapshot?.joins ?? []
            accept(list, joins: joins)
            return nil
        } catch is CancellationError {
            return nil
        } catch {
            return APIProblem(error)
        }
    }

    private var syncing: Bool {
        guard let snapshot else { return false }
        return !snapshot.pendingJoins.isEmpty || snapshot.shared.contains(where: \.isBootstrapping)
    }

    private func disable() {
        current.enabled = false
        visible = false
        notice = nil
        state = .disabled
        current.reset()
    }

    private func accept(_ list: SpacesResponse, joins: [SpaceJoinResponse]) {
        let before = snapshot
        let ready = SpacesSnapshot(spaces: list.items, limit: list.limit, canCreate: list.canCreate, joins: joins)
        current.enabled = true
        visible = true
        state = .ready(ready)
        let shown = current.value
        guard !shown.isPersonal else { return }
        guard let now = ready.find(shown.id), !now.hasEnded else {
            leaveCurrent(ready.find(shown.id) ?? before?.find(shown.id), name: shown.name)
            return
        }
        current.select(now.ref)
        guard now.isUsable else { return }
        let waiting: Bool = if case .notReady = notice { true } else { false }
        if waiting { errors.watch(now.id) }
        let filledUp = before != nil && before?.find(shown.id)?.isUsable != true
        if waiting || filledUp { invalidations.invalidate(.timeline, .drive, .albums, .trash, .search) }
    }

    private func handle(_ error: SpaceError) {
        let shown = current.value
        if error.code == SpaceError.notReady {
            if error.spaceID == shown.id, !shown.isPersonal {
                notice = .notReady(shown.name)
                keepTrying()
            }
            return
        }
        if error.spaceID == shown.id, !shown.isPersonal {
            leaveCurrent(snapshot?.find(shown.id), name: shown.name)
        }
        if started { Task { await refresh() } }
    }

    private func keepTrying() {
        retrying?.cancel()
        retrying = Task { [weak self] in
            for delay in Self.retryDelays {
                try? await Task.sleep(for: delay)
                guard let self, !Task.isCancelled, case .notReady = self.notice else { return }
                await self.refresh()
            }
        }
    }

    /// Back to Mi espacio, saying so unless the person is the one who left or deleted it.
    private func leaveCurrent(_ space: SpaceResponse?, name: String?) {
        let mine = space.map { $0.endedByMe || $0.leaving || $0.deleting } ?? false
        if !mine { notice = .unavailable(space?.name ?? name) }
        current.reset()
    }

    private func clearNotReady() {
        errors.watch(nil)
        retrying?.cancel()
        if case .notReady = notice { notice = nil }
    }

    func noticeShown() {
        notice = nil
    }

    /// `Reintentar` on `notReady`: asks for the list and everything on screen again.
    func retryCurrent() {
        clearNotReady()
        invalidations.invalidate(.timeline, .drive, .albums, .trash, .search)
        Task { await refresh() }
    }

    /// Switches to `id`; false, with a `cannotOpen` notice, when it is not in the list or it ended.
    @discardableResult
    func select(_ id: String) -> Bool {
        if id == SpaceRef.personalID {
            current.reset()
            return true
        }
        guard let space = snapshot?.find(id), !space.hasEnded else {
            notice = .cannotOpen(snapshot?.find(id)?.name)
            return false
        }
        current.select(space.ref)
        return true
    }

    /// After an operation that changed the list.
    func reload() {
        invalidations.invalidate(.spaces)
        Task { await refresh() }
    }

    /// The space ended for the person here (left, deleted): back to Mi espacio quietly, and a fresh list.
    func ended(_ id: String) async {
        if current.value.id == id { current.reset() }
        await refresh()
    }
}
