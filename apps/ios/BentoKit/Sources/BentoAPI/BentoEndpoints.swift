import Foundation
import BentoEngine

/// The engine's HTTP API, one typed `async throws` function per operation (`Generated/Endpoints.swift`, from
/// `apps/engine/contracts/openapi.json`). Binary, multipart and streaming routes are on `BinaryEndpoints` and
/// `EventsClient`. Every failure is an `APIError`; cancelling the calling task cancels the request.
///
/// ```swift
/// let api = BentoEndpoints(client: EngineAPIClient(engine: engine))
/// let page = try await api.photosTimeline(cursor: nil, limit: PageSizes.grid, space: space.wire)
/// ```
public struct BentoEndpoints: Sendable {
    public let transport: any APITransport

    public init(transport: any APITransport) {
        self.transport = transport
    }

    /// The app's client over the engine's loopback API.
    public init(client: EngineAPIClient) {
        self.init(transport: EngineTransport(client: client))
    }

    // Used by the generated functions.

    func call<Response: Decodable>(
        _ method: String,
        _ path: String,
        query: [URLQueryItem?] = [],
        as type: Response.Type
    ) async throws -> Response {
        let response = try await transport.send(APIRequest(method: method, path: path, query: query.compactMap { $0 }))
        return try Self.decode(Response.self, from: response.body)
    }

    func call<Body: Encodable, Response: Decodable>(
        _ method: String,
        _ path: String,
        query: [URLQueryItem?] = [],
        body: Body?,
        as type: Response.Type
    ) async throws -> Response {
        let response = try await transport.send(
            APIRequest(method: method, path: path, query: query.compactMap { $0 }, body: try Self.encode(body))
        )
        return try Self.decode(Response.self, from: response.body)
    }

    func send(_ method: String, _ path: String, query: [URLQueryItem?] = []) async throws {
        _ = try await transport.send(APIRequest(method: method, path: path, query: query.compactMap { $0 }))
    }

    func send<Body: Encodable>(_ method: String, _ path: String, query: [URLQueryItem?] = [], body: Body?)
        async throws {
        _ = try await transport.send(
            APIRequest(method: method, path: path, query: query.compactMap { $0 }, body: try Self.encode(body))
        )
    }

    static func queryItem(_ name: String, _ value: (some QueryValue)?) -> URLQueryItem? {
        value.map { URLQueryItem(name: name, value: $0.queryValue) }
    }

    /// One path segment, percent-encoded (ids never contain `/`, but a bad one must not change the route).
    public static func segment(_ value: String) -> String {
        APIRequest.escape(value)
    }

    /// The JSON body, or none for a nil optional body.
    static func encode<Body: Encodable>(_ body: Body?) throws -> Data? {
        guard let body else { return nil }
        do {
            return try APICoding.encoder.encode(body)
        } catch {
            throw APIError.decoding("request body: \(error)")
        }
    }

    public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        do {
            return try APICoding.decoder.decode(T.self, from: data.isEmpty ? Data("null".utf8) : data)
        } catch let error as DecodingError {
            throw APIError.decoding(APIError.describe(error))
        }
    }
}

/// A value the generated functions put in a query string.
public protocol QueryValue {
    var queryValue: String { get }
}

extension String: QueryValue {
    public var queryValue: String { self }
}

extension Int: QueryValue {
    public var queryValue: String { String(self) }
}

extension Double: QueryValue {
    public var queryValue: String { String(self) }
}

extension Bool: QueryValue {
    public var queryValue: String { self ? "true" : "false" }
}

extension QueryValue where Self: RawRepresentable, RawValue == String {
    public var queryValue: String { rawValue }
}
