import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

public enum EngineAPIError: Error, Equatable {
    /// The response did not carry this engine's proof: another app may hold the port. The response was dropped unread.
    case unverifiedServer
    /// The engine answered with an error status; `code` is the API's error code when the body has one.
    case http(status: Int, code: String?)
    case invalidResponse
}

/// The one HTTP client of the iPhone app, over the engine's loopback API (`docs/api/*.md`, `openapi.json`). Every
/// request carries the bearer token and a fresh nonce; every response must prove it came from this start of the
/// engine (`X-Bento-Proof`), else it is dropped and the engine restarts its API.
public final class EngineAPIClient: @unchecked Sendable {
    private let endpoint: @Sendable () async throws -> EngineEndpoint
    private let unverified: @Sendable (Int) async -> Void
    private let session: URLSession

    public let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }()

    public let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return encoder
    }()

    /// The session settings; streams open their own session with the same values.
    private let configuration: URLSessionConfiguration

    public convenience init(
        endpoint: @escaping @Sendable () async throws -> EngineEndpoint,
        onUnverifiedServer: @escaping @Sendable (Int) async -> Void = { _ in }
    ) {
        self.init(endpoint: endpoint, onUnverifiedServer: onUnverifiedServer, configuration: .ephemeral)
    }

    /// `configuration` is a test seam (a `URLProtocol` stub); proxies are always off and the proof always checked.
    init(
        endpoint: @escaping @Sendable () async throws -> EngineEndpoint,
        onUnverifiedServer: @escaping @Sendable (Int) async -> Void,
        configuration: URLSessionConfiguration
    ) {
        self.endpoint = endpoint
        unverified = onUnverifiedServer
        configuration.connectionProxyDictionary = [:]
        configuration.httpMaximumConnectionsPerHost = 8
        configuration.timeoutIntervalForRequest = 60
        configuration.urlCache = nil
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        self.configuration = configuration
        session = URLSession(configuration: configuration)
    }

    @MainActor
    public convenience init(engine: BentoEngine) {
        self.init(
            endpoint: { try await engine.ready() },
            onUnverifiedServer: { port in await engine.reportUnverifiedServer(port: port) }
        )
    }

    /// Sends a request to `path` (`/api/...`, with any query) and returns the verified body of a 2xx answer.
    public func send(
        _ path: String,
        method: String = "GET",
        body: Data? = nil,
        contentType: String = "application/json"
    ) async throws -> (Data, HTTPURLResponse) {
        let headers = body == nil ? [:] : ["Content-Type": contentType]
        let (data, http) = try await send(method: method, path: path, headers: headers, body: body)
        guard (200..<300).contains(http.statusCode) else {
            throw EngineAPIError.http(status: http.statusCode, code: Self.errorCode(data))
        }
        return (data, http)
    }

    /// The raw request every typed call goes through: `path` is `/api/...` with its query already encoded. Returns the
    /// body and response of any status, once the response proved it came from this engine; an unverified response is
    /// dropped unread (`EngineAPIError.unverifiedServer`). `headers` cannot replace the authorization or the nonce.
    /// `timeout` overrides the 60 s idle limit (calls that answer only after long work, such as sending to Telegram).
    public func send(
        method: String,
        path: String,
        headers: [String: String] = [:],
        body: Data? = nil,
        timeout: TimeInterval? = nil
    ) async throws -> (Data, HTTPURLResponse) {
        let endpoint = try await endpoint()
        let (request, nonce) = try Self.request(method: method, path: path, headers: headers, endpoint: endpoint,
                                                timeout: timeout)
        var sent = request
        sent.httpBody = body
        let (data, response) = try await session.data(for: sent)
        let http = try await verified(response, endpoint: endpoint, nonce: nonce)
        return (data, http)
    }

    /// Uploads the file at `fileURL` as the request body (streamed from disk, never loaded whole), with the rules of
    /// `send`.
    public func upload(
        method: String = "POST",
        path: String,
        headers: [String: String] = [:],
        fromFile fileURL: URL,
        timeout: TimeInterval? = nil
    ) async throws -> (Data, HTTPURLResponse) {
        let endpoint = try await endpoint()
        let (request, nonce) = try Self.request(method: method, path: path, headers: headers, endpoint: endpoint,
                                                timeout: timeout)
        let box = TaskBox()
        let (data, response): (Data, URLResponse) = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let task = session.uploadTask(with: request, fromFile: fileURL) { data, response, error in
                    if let error {
                        continuation.resume(throwing: error)
                    } else if let response {
                        continuation.resume(returning: (data ?? Data(), response))
                    } else {
                        continuation.resume(throwing: EngineAPIError.invalidResponse)
                    }
                }
                box.set(task)
                task.resume()
            }
        } onCancel: {
            box.cancel()
        }
        let http = try await verified(response, endpoint: endpoint, nonce: nonce)
        return (data, http)
    }

    /// Opens a streamed response (the event stream, video ranges, downloads to a file). Returns once the headers
    /// arrived and the proof checked out; the body then arrives through `EngineStream.chunks`. Any status is returned,
    /// the caller reads the error body when it is not 2xx.
    public func open(
        method: String = "GET",
        path: String,
        headers: [String: String] = [:],
        timeout: TimeInterval? = nil
    ) async throws -> EngineStream {
        let endpoint = try await endpoint()
        let (request, nonce) = try Self.request(method: method, path: path, headers: headers, endpoint: endpoint,
                                                timeout: timeout)
        let stream = EngineStream(request: request, configuration: configuration)
        let response: URLResponse
        do {
            response = try await withTaskCancellationHandler {
                try await stream.start()
            } onCancel: {
                stream.cancel()
            }
        } catch {
            stream.cancel()
            throw error
        }
        do {
            _ = try await verified(response, endpoint: endpoint, nonce: nonce)
        } catch {
            stream.cancel()
            throw error
        }
        return stream
    }

    private static func request(
        method: String,
        path: String,
        headers: [String: String],
        endpoint: EngineEndpoint,
        timeout: TimeInterval?
    ) throws -> (URLRequest, String) {
        guard path.hasPrefix("/"), let url = URL(string: path, relativeTo: endpoint.baseURL),
              url.host == "127.0.0.1", url.port == endpoint.port else { throw EngineAPIError.invalidResponse }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let timeout { request.timeoutInterval = timeout }
        for (name, value) in headers where !Self.protectedHeaders.contains(name.lowercased()) {
            request.setValue(value, forHTTPHeaderField: name)
        }
        request.setValue("Bearer \(endpoint.credentials.token)", forHTTPHeaderField: "Authorization")
        let nonce = ServerProof.nonce()
        request.setValue(nonce, forHTTPHeaderField: ServerProof.nonceHeader)
        return (request, nonce)
    }

    private static let protectedHeaders: Set<String> = [
        "authorization", ServerProof.nonceHeader.lowercased(), ServerProof.proofHeader.lowercased(),
    ]

    private func verified(_ response: URLResponse, endpoint: EngineEndpoint, nonce: String) async throws
        -> HTTPURLResponse {
        guard let http = response as? HTTPURLResponse else { throw EngineAPIError.invalidResponse }
        let proof = http.value(forHTTPHeaderField: ServerProof.proofHeader)
        guard ServerProof.verify(proof, serverKey: endpoint.credentials.serverKey, port: endpoint.port,
                                 nonce: nonce) else {
            await unverified(endpoint.port)
            throw EngineAPIError.unverifiedServer
        }
        return http
    }

    public func get<T: Decodable>(_ path: String, as type: T.Type = T.self) async throws -> T {
        let (data, _) = try await send(path)
        return try decoder.decode(T.self, from: data)
    }

    public func post<Body: Encodable, T: Decodable>(_ path: String, body: Body, as type: T.Type = T.self)
        async throws -> T {
        let (data, _) = try await send(path, method: "POST", body: try encoder.encode(body))
        return try decoder.decode(T.self, from: data)
    }

    static func errorCode(_ data: Data) -> String? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        if let code = object["code"] as? String { return code }
        if let error = object["error"] as? [String: Any], let code = error["code"] as? String { return code }
        if let detail = object["detail"] as? [String: Any], let code = detail["code"] as? String { return code }
        return nil
    }
}

/// `GET /api/health` (BentoAPI has the generated `HealthResponse`; this one keeps BentoEngine standalone).
public struct EngineHealth: Decodable, Sendable, Equatable {
    public let status: String
    public let storageBackend: String
    public let telegramConfigured: Bool
}
