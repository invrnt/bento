import Foundation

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

    public init(
        endpoint: @escaping @Sendable () async throws -> EngineEndpoint,
        onUnverifiedServer: @escaping @Sendable (Int) async -> Void = { _ in }
    ) {
        self.endpoint = endpoint
        unverified = onUnverifiedServer
        let configuration = URLSessionConfiguration.ephemeral
        configuration.connectionProxyDictionary = [:]
        configuration.httpMaximumConnectionsPerHost = 8
        configuration.timeoutIntervalForRequest = 60
        session = URLSession(configuration: configuration)
    }

    @MainActor
    public convenience init(engine: BentoEngine) {
        self.init(
            endpoint: { try await engine.ready() },
            onUnverifiedServer: { port in await engine.reportUnverifiedServer(port: port) }
        )
    }

    /// Sends a request to `path` (`/api/...`, with any query) and returns the verified body.
    public func send(
        _ path: String,
        method: String = "GET",
        body: Data? = nil,
        contentType: String = "application/json"
    ) async throws -> (Data, HTTPURLResponse) {
        let endpoint = try await endpoint()
        guard let url = URL(string: path, relativeTo: endpoint.baseURL) else { throw EngineAPIError.invalidResponse }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.httpBody = body
        if body != nil { request.setValue(contentType, forHTTPHeaderField: "Content-Type") }
        request.setValue("Bearer \(endpoint.credentials.token)", forHTTPHeaderField: "Authorization")
        let nonce = ServerProof.nonce()
        request.setValue(nonce, forHTTPHeaderField: ServerProof.nonceHeader)
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else { throw EngineAPIError.invalidResponse }
        let proof = http.value(forHTTPHeaderField: ServerProof.proofHeader)
        guard ServerProof.verify(proof, serverKey: endpoint.credentials.serverKey, port: endpoint.port,
                                 nonce: nonce) else {
            await unverified(endpoint.port)
            throw EngineAPIError.unverifiedServer
        }
        guard (200..<300).contains(http.statusCode) else {
            throw EngineAPIError.http(status: http.statusCode, code: Self.errorCode(data))
        }
        return (data, http)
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

/// `GET /api/health`.
public struct HealthResponse: Decodable, Sendable, Equatable {
    public let status: String
    public let storageBackend: String
    public let telegramConfigured: Bool
}
