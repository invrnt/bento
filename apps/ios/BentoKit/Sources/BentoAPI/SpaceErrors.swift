import Foundation

/// A library call the engine refused because of its space; `spaceID` is the `space` it asked for, when it named one.
public struct SpaceError: Sendable, Hashable {
    /// The space ended or never existed on this device (404).
    public static let notFound = "space_not_found"
    /// The space cannot be read or written yet (409): the person can try again.
    public static let notReady = "space_not_ready"
    /// The shared-spaces flag is off (404).
    public static let disabled = "spaces_disabled"

    public let code: String
    public let spaceID: String?

    public init(code: String, spaceID: String?) {
        self.code = code
        self.spaceID = spaceID
    }
}

/// `space_not_found` / `space_not_ready` answers of any screen's call, for the one place that handles them, and the
/// first good answer about the space it waits for (`watch`) — Android's `SpaceErrors`
/// (`architecture/android-runtime.md` §8).
public final class SpaceErrors: Sendable {
    public let errors: Broadcast<SpaceError>
    public let recovered: Broadcast<String>
    private let watched = Locked<String?>(nil)

    public init() {
        errors = Broadcast()
        recovered = Broadcast()
    }

    /// From now on a good answer about `spaceID` is told through `recovered`; nil stops.
    public func watch(_ spaceID: String?) {
        watched.set(spaceID)
    }

    func answered(_ spaceID: String?) {
        if let spaceID, spaceID == watched.get() { recovered.send(spaceID) }
    }

    func report(code: String, spaceID: String?) {
        if code == SpaceError.notFound || code == SpaceError.notReady {
            errors.send(SpaceError(code: code, spaceID: spaceID))
        }
    }
}

/// Reports space errors to `SpaceErrors` and rethrows them, so every caller keeps its own handling. The `/spaces`
/// routes are left out: their callers name the space they act on and show its error themselves.
public struct SpaceErrorTransport: APITransport {
    private let inner: any APITransport
    private let errors: SpaceErrors

    public init(_ inner: any APITransport, errors: SpaceErrors) {
        self.inner = inner
        self.errors = errors
    }

    public func send(_ request: APIRequest) async throws -> APIResponse {
        do {
            let response = try await inner.send(request)
            errors.answered(request.queryValue("space"))
            return response
        } catch let error as APIError {
            if case let .http(problem) = error, !request.path.hasPrefix("/api/spaces") {
                errors.report(code: problem.code, spaceID: Self.space(of: request))
            }
            throw error
        }
    }

    /// The space a request names: `space` when it reads, `space_id` in the body when it creates.
    static func space(of request: APIRequest) -> String? {
        if let space = request.queryValue("space") { return space }
        guard let body = request.body, let json = try? APICoding.decoder.decode(JSONValue.self, from: body) else {
            return nil
        }
        return json["space_id"]?.stringValue
    }
}
