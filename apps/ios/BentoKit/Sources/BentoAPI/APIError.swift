import Foundation
import BentoEngine
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// Machine-readable error categories (`docs/api/error-model.md` HTTP mapping). Screens map `code` to localized copy.
public enum APIErrorKind: String, Sendable, Hashable {
    case badRequest
    case unauthorized
    case notFound
    case conflict
    case gone
    case payloadTooLarge
    case unsupportedMedia
    case validation
    case rateLimited
    case server
    case unavailable

    public init(status: Int) {
        switch status {
        case 401, 403: self = .unauthorized
        case 404: self = .notFound
        case 409: self = .conflict
        case 410: self = .gone
        case 413: self = .payloadTooLarge
        case 415: self = .unsupportedMedia
        case 422: self = .validation
        case 429: self = .rateLimited
        case 503: self = .unavailable
        case 500...599: self = .server
        default: self = .badRequest
        }
    }
}

/// An error answer of the engine: `{"error": {code, message, details, request_id}}`.
public struct HTTPProblem: Sendable, Hashable {
    public let status: Int
    public let kind: APIErrorKind
    public let code: String
    public let message: String
    public let details: JSONObject?
    public let requestID: String?
    public let retryAfterSeconds: Int?

    public init(status: Int, code: String, message: String? = nil, details: JSONObject? = nil,
                requestID: String? = nil, retryAfterSeconds: Int? = nil) {
        self.status = status
        kind = APIErrorKind(status: status)
        self.code = code
        self.message = message ?? code
        self.details = details
        self.requestID = requestID
        self.retryAfterSeconds = retryAfterSeconds
    }

    /// Parses an error response; any body (or none) gives a problem with at least a code (Android's `ApiErrors.from`).
    public static func from(status: Int, body: Data?, retryAfter: String? = nil) -> HTTPProblem {
        let root = body.flatMap { try? APICoding.decoder.decode(JSONValue.self, from: $0) }?.objectValue
        let error = root?["error"]?.objectValue
        let detail = root?["detail"]
        let code: String
        if let given = error?["code"]?.stringValue {
            code = given
        } else if status == 422, detail?.arrayValue != nil {
            code = "validation_failed"
        } else {
            code = defaultCode(status)
        }
        let details = error?["details"]?.objectValue
        let retry = retryAfter.flatMap { Int($0.trimmingCharacters(in: .whitespaces)) }
            ?? details?["retry_after"]?.intValue ?? details?["retry_after_seconds"]?.intValue
        return HTTPProblem(
            status: status,
            code: code,
            message: error?["message"]?.stringValue ?? detail?.stringValue,
            details: details,
            requestID: error?["request_id"]?.stringValue,
            retryAfterSeconds: retry
        )
    }

    private static func defaultCode(_ status: Int) -> String {
        switch status {
        case 401: "api_token_required"
        case 404: "not_found"
        default: "http_\(status)"
        }
    }
}

/// Every failure a screen can see from the local API (Android's `ApiException`).
public enum APIError: Error, Sendable, Hashable {
    /// The engine answered with an error status.
    case http(HTTPProblem)
    /// The engine is not running (starting too long, stopped, or degraded).
    case engineUnavailable
    /// The response did not prove it came from this engine; the engine restarts its API.
    case unverifiedServer
    /// The loopback call timed out.
    case stalled
    /// Transport failure other than a timeout (`URLError` code).
    case network(Int)
    /// The body did not match the generated model (contract drift); the description names the field.
    case decoding(String)

    public var problem: HTTPProblem? {
        if case let .http(problem) = self { problem } else { nil }
    }

    public var code: String? { problem?.code }

    public var isRetryable: Bool {
        switch self {
        case let .http(problem): [.rateLimited, .unavailable, .server].contains(problem.kind)
        case .engineUnavailable, .unverifiedServer, .stalled, .network: true
        case .decoding: false
        }
    }

    /// Maps anything a call threw. Cancellation is not an `APIError`: callers rethrow `CancellationError` as is.
    public static func from(_ error: any Error) -> APIError? {
        switch error {
        case let error as APIError:
            return error
        case let error as EngineAPIError:
            switch error {
            case .unverifiedServer: return .unverifiedServer
            case let .http(status, code): return .http(HTTPProblem(status: status, code: code ?? "http_\(status)"))
            case .invalidResponse: return .network(URLError.badServerResponse.rawValue)
            }
        case let error as URLError:
            switch error.code {
            case .cancelled: return nil
            case .timedOut: return .stalled
            default: return .network(error.code.rawValue)
            }
        case is CancellationError:
            return nil
        case let error as DecodingError:
            return .decoding(describe(error))
        default:
            return .engineUnavailable
        }
    }

    static func describe(_ error: DecodingError) -> String {
        func path(_ context: DecodingError.Context) -> String {
            context.codingPath.map { $0.intValue.map(String.init) ?? $0.stringValue }.joined(separator: ".")
        }
        switch error {
        case let .keyNotFound(key, context): return "missing \(path(context)).\(key.stringValue)"
        case let .typeMismatch(_, context): return "type mismatch at \(path(context))"
        case let .valueNotFound(_, context): return "null at \(path(context))"
        case let .dataCorrupted(context): return "corrupted at \(path(context))"
        @unknown default: return "undecodable"
        }
    }
}

/// What a screen needs to know about a failed call (Android's `ApiProblem`): the error code and, for Telegram flood
/// waits, how long to wait.
public struct APIProblem: Sendable, Hashable {
    public static let network = "network_error"
    public static let engine = "engine_unavailable"
    public static let unknown = "request_failed"

    public let code: String
    public let retryAfterSeconds: Int?
    public let status: Int?

    public init(code: String, retryAfterSeconds: Int? = nil, status: Int? = nil) {
        self.code = code
        self.retryAfterSeconds = retryAfterSeconds
        self.status = status
    }

    public var isNetwork: Bool { code == Self.network || code == "telegram_network" }

    public init(_ error: any Error) {
        switch APIError.from(error) {
        case let .http(problem)?:
            self.init(code: problem.code, retryAfterSeconds: problem.retryAfterSeconds, status: problem.status)
        case .network?, .stalled?, .unverifiedServer?:
            self.init(code: Self.network)
        case .engineUnavailable?:
            self.init(code: Self.engine)
        case .decoding?, nil:
            self.init(code: Self.unknown)
        }
    }
}

/// Runs `body`, turning API failures into `APIProblem`s; cancellation still propagates.
public func attempt<T: Sendable>(_ body: () async throws -> T) async throws -> Result<T, APIProblem> {
    do {
        return .success(try await body())
    } catch {
        if error is CancellationError || (error as? URLError)?.code == .cancelled { throw CancellationError() }
        return .failure(APIProblem(error))
    }
}

extension APIProblem: Error {}
