import BentoAPI
import Foundation
import Observation

/// What changed; screens reload what shows it (Android's `Topic`). `timeline`: photos were added, removed, redated
/// or refiled, so timeline pages and the month index refresh. `timelineContent`: photos changed in place (rename,
/// rotate, offline pin): pages refresh, the month index is kept.
public enum Topic: String, Sendable, Hashable, CaseIterable {
    case timeline
    case timelineContent
    case drive
    case search
    case albums
    case trash
    case activity
    case devices
    case settings
    case account
    /// Shared spaces: the list, its people, invites and joins.
    case spaces
    /// People (faces found by desktop, names and corrections).
    case people

    /// Coalesced by `Invalidations` (timeline pages and the month index).
    public static let timelineTopics: Set<Topic> = [.timeline, .timelineContent]

    /// What each `/api/events` topic feeds (`api/android-endpoints.md` §11 Events).
    public static let eventTopics: [String: Set<Topic>] = [
        "library": [.timeline, .timelineContent, .drive, .search, .albums, .trash, .people],
        "jobs": [.activity, .settings],
        "imports": [.activity],
        "sync": [.activity, .devices, .account],
        "spaces": [.spaces, .activity],
    ]

    /// The topics a `change` event names; nil when its data is unreadable (callers invalidate everything). An unknown
    /// topic from a newer engine refreshes everything rather than miss it.
    public static func of(_ event: ServerEvent) -> Set<Topic>? {
        guard let names = event.topics else { return nil }
        if names.contains(where: { eventTopics[$0] == nil }) { return Set(allCases) }
        return names.reduce(into: Set<Topic>()) { $0.formUnion(eventTopics[$1] ?? []) }
    }
}

/// Fan-out of invalidations from server events and local mutations (Android's `Invalidations`). Timeline topics are
/// coalesced to at most one emission per `timelineWindow` (leading edge at once, one merged trailing emission), so a
/// backup's stream of `library` events refreshes Fotos calmly (`design/photo-backup.md` §5). Other topics pass at once.
public final class Invalidations: Sendable {
    /// At most one timeline refresh per this window.
    public static let defaultTimelineWindow: Duration = .seconds(2)

    private let broadcast = Broadcast<Set<Topic>>()
    private let timelineWindow: Duration?
    private let clock = ContinuousClock()
    private let state = Locked<CoalesceState>(CoalesceState())

    private struct CoalesceState: Sendable {
        var lastTimelineAt: ContinuousClock.Instant?
        var pending: Set<Topic> = []
        var trailingScheduled = false
    }

    /// `timelineWindow: nil` passes everything at once (tests).
    public init(timelineWindow: Duration? = Invalidations.defaultTimelineWindow) {
        self.timelineWindow = timelineWindow
    }

    /// A subscription to what changes from now on.
    public func topics() -> AsyncStream<Set<Topic>> {
        broadcast.stream()
    }

    /// The changes that touch any of `wanted` (for one screen).
    public func changes(of wanted: Set<Topic>) -> AsyncFilterSequence<AsyncStream<Set<Topic>>> {
        topics().filter { !$0.isDisjoint(with: wanted) }
    }

    public func invalidate(_ topics: Topic...) {
        emit(Set(topics))
    }

    public func invalidate(_ topics: Set<Topic>) {
        emit(topics)
    }

    public func invalidateAll() {
        emit(Set(Topic.allCases))
    }

    /// Follows the engine's event stream until the returned task is cancelled: a `change` invalidates what its topics
    /// feed; a polling `changed` (topic unknown) everything.
    @discardableResult
    public func follow(_ events: EventsClient) -> Task<Void, Never> {
        Task { [weak self] in
            for await event in events.events() {
                guard let self else { return }
                switch event.event {
                case EventsClient.change: emit(Topic.of(event) ?? Set(Topic.allCases))
                case EventsClient.changed: invalidateAll()
                default: break
                }
            }
        }
    }

    private func emit(_ topics: Set<Topic>) {
        guard !topics.isEmpty else { return }
        let timeline = topics.intersection(Topic.timelineTopics)
        guard let window = timelineWindow, !timeline.isEmpty else {
            broadcast.send(topics)
            return
        }
        let rest = topics.subtracting(Topic.timelineTopics)
        if !rest.isEmpty { broadcast.send(rest) }
        let now = clock.now
        let wait: Duration? = state.update { state in
            if state.trailingScheduled {
                state.pending.formUnion(timeline)
                return nil
            }
            if let last = state.lastTimelineAt, now - last < window {
                state.pending = timeline
                state.trailingScheduled = true
                return window - (now - last)
            }
            state.lastTimelineAt = now
            return .zero
        }
        switch wait {
        case nil: return
        case .zero?: broadcast.send(timeline)
        case let delay?:
            Task { [weak self] in
                try? await Task.sleep(for: delay)
                self?.flushTrailing()
            }
        }
    }

    private func flushTrailing() {
        let now = clock.now
        let merged = state.update { state in
            state.lastTimelineAt = now
            state.trailingScheduled = false
            defer { state.pending = [] }
            return state.pending
        }
        if !merged.isEmpty { broadcast.send(merged) }
    }
}

/// A version number per topic that SwiftUI observes: `.task(id: live.version(.drive)) { await pager.refresh() }`
/// reloads a screen each time its topics change, and stops listening with the view.
@MainActor
@Observable
public final class LiveTopics {
    public private(set) var versions: [Topic: Int] = [:]
    @ObservationIgnored private let listening = CancelOnDeinit()

    public init(_ invalidations: Invalidations) {
        let stream = invalidations.topics()
        listening.task = Task { [weak self] in
            for await topics in stream {
                guard let self else { return }
                self.bump(topics)
            }
        }
    }

    /// Changes whenever any of `topics` is invalidated.
    public func version(_ topics: Topic...) -> Int {
        topics.reduce(0) { $0 &+ (versions[$1] ?? 0) }
    }

    func bump(_ topics: Set<Topic>) {
        for topic in topics { versions[topic, default: 0] += 1 }
    }
}

/// Cancels its task when its owner goes away (a main-actor owner cannot touch its own state in `deinit`).
final class CancelOnDeinit: @unchecked Sendable {
    var task: Task<Void, Never>?

    deinit {
        task?.cancel()
    }
}
