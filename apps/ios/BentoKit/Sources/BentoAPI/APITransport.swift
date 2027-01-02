import Foundation
import BentoEngine
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// One request of the typed client. `path` starts with `/api/` and has its segments already encoded.
public struct APIRequest: Sendable, Hashable {
    public var method: String
    public var path: String
    public var query: [URLQueryItem]
    public var headers: [String: String]
    public var body: Data?
    /// Overrides the idle timeout (calls that answer only after long work).
    public var timeout: TimeInterval?

    public init(method: String, path: String, query: [URLQueryItem] = [], headers: [String: String] = [:],
                body: Data? = nil, timeout: TimeInterval? = nil) {
        self.method = method
        self.path = path
        self.query = query
        self.headers = headers
        self.body = body
        self.timeout = timeout
    }

    /// `path?query`, each name and value percent-encoded strictly (a `+` stays a plus, not a space, for axum).
    public var pathWithQuery: String {
        let items = query.compactMap { item in
            item.value.map { "\(APIRequest.escape(item.name))=\(APIRequest.escape($0))" }
        }
        return items.isEmpty ? path : "\(path)?\(items.joined(separator: "&"))"
    }

    /// The value of query item `name`, if the request has one.
    public func queryValue(_ name: String) -> String? {
        query.first { $0.name == name }?.value
    }

    static let unreserved = CharacterSet(
        charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
    )

    static func escape(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: unreserved) ?? value
    }
}

/// A 2xx answer: transports throw `APIError` for everything else.
public struct APIResponse: Sendable, Hashable {
    public var status: Int
    public var headers: [String: String]
    public var body: Data

    public init(status: Int, headers: [String: String] = [:], body: Data) {
        self.status = status
        self.headers = headers
        self.body = body
    }

    /// Case-insensitive header lookup.
    public func header(_ name: String) -> String? {
        headers.first { $0.key.caseInsensitiveCompare(name) == .orderedSame }?.value
    }
}

/// What `BentoEndpoints` sends through: `EngineTransport` in the app, a stub in tests, `SpaceErrorTransport` around
/// either.
public protocol APITransport: Sendable {
    /// Sends `request`; returns a 2xx response or throws `APIError` (or `CancellationError`).
    func send(_ request: APIRequest) async throws -> APIResponse
}

/// The app's transport: every request goes through `EngineAPIClient` (bearer token, fresh nonce, server proof).
public struct EngineTransport: APITransport {
    public let client: EngineAPIClient

    /// An hour: sending a multi-gigabyte video to Telegram answers only once it is uploaded (Android's
    /// `SlowCallTimeouts`).
    public static let slowCallTimeout: TimeInterval = 60 * 60

    public init(client: EngineAPIClient) {
        self.client = client
    }

    public static func isSlow(method: String, path: String) -> Bool {
        method == "POST" && path.hasSuffix("/share/telegram")
    }

    public func send(_ request: APIRequest) async throws -> APIResponse {
        var headers = request.headers
        if request.body != nil, headers["Content-Type"] == nil { headers["Content-Type"] = "application/json" }
        let timeout = request.timeout ?? (Self.isSlow(method: request.method, path: request.path)
            ? Self.slowCallTimeout : nil)
        let (data, http) = try await Self.mapping {
            try await client.send(method: request.method, path: request.pathWithQuery, headers: headers,
                                  body: request.body, timeout: timeout)
        }
        return try Self.response(data: data, http: http)
    }

    /// Turns a verified answer into an `APIResponse`, or throws the `APIError` of an error status.
    public static func response(data: Data, http: HTTPURLResponse) throws -> APIResponse {
        var headers: [String: String] = [:]
        for (key, value) in http.allHeaderFields {
            if let key = key as? String, let value = value as? String { headers[key] = value }
        }
        guard (200..<300).contains(http.statusCode) else {
            throw APIError.http(HTTPProblem.from(status: http.statusCode, body: data,
                                                 retryAfter: http.value(forHTTPHeaderField: "Retry-After")))
        }
        return APIResponse(status: http.statusCode, headers: headers, body: data)
    }

    /// Runs `body`, mapping every failure to `APIError` and keeping cancellation a `CancellationError`.
    public static func mapping<T>(_ body: () async throws -> T) async throws -> T {
        do {
            return try await body()
        } catch {
            if let mapped = APIError.from(error) { throw mapped }
            throw CancellationError()
        }
    }
}
