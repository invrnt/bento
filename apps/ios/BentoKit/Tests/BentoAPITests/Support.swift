import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
import XCTest
@testable import BentoAPI
@testable import BentoEngine

/// What a stubbed engine answers: status, headers and body, and whether it signs the answer with the right key.
struct StubAnswer: Sendable {
    enum Proof: Sendable { case valid, missing, wrongKey }

    var status = 200
    var headers: [String: String] = ["Content-Type": "application/json"]
    var body = Data()
    var proof: Proof = .valid

    static func json(_ text: String, status: Int = 200) -> StubAnswer {
        StubAnswer(status: status, body: Data(text.utf8))
    }
}

/// A `URLProtocol` that plays the engine on 127.0.0.1: it records every request and answers with `StubAnswer`,
/// computing `X-Bento-Proof` from the request's nonce like `ServerProofMiddleware`.
final class StubEngine: URLProtocol, @unchecked Sendable {
    static let port = 41234
    static let credentials = ApiCredentials(token: "test-token", serverKey: "test-server-key")
    nonisolated(unsafe) static var answer: @Sendable (URLRequest) -> StubAnswer = { _ in .json("{}") }
    nonisolated(unsafe) static var requests: [URLRequest] = []
    nonisolated(unsafe) static var bodies: [Data] = []
    private static let lock = NSLock()

    static func reset(_ answer: @escaping @Sendable (URLRequest) -> StubAnswer) {
        lock.withLock {
            self.answer = answer
            requests = []
            bodies = []
        }
    }

    static var recorded: [URLRequest] { lock.withLock { requests } }
    static var recordedBodies: [Data] { lock.withLock { bodies } }

    override class func canInit(with request: URLRequest) -> Bool { request.url?.host == "127.0.0.1" }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let body = Self.readBody(request)
        let respond = Self.lock.withLock {
            Self.requests.append(request)
            Self.bodies.append(body)
            return Self.answer
        }
        let answer = respond(request)
        var headers = answer.headers
        let nonce = request.value(forHTTPHeaderField: ServerProof.nonceHeader) ?? ""
        switch answer.proof {
        case .valid:
            headers[ServerProof.proofHeader] = ServerProof.proof(serverKey: Self.credentials.serverKey, port: Self.port,
                                                                  nonce: nonce)
        case .wrongKey:
            headers[ServerProof.proofHeader] = ServerProof.proof(serverKey: "someone-else", port: Self.port,
                                                                  nonce: nonce)
        case .missing:
            break
        }
        let response = HTTPURLResponse(url: request.url!, statusCode: answer.status, httpVersion: "HTTP/1.1",
                                       headerFields: headers)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        #if canImport(Darwin)
        // Split the body in two so streaming readers see more than one chunk.
        let half = answer.body.count / 2
        if half > 0 { client?.urlProtocol(self, didLoad: Data(answer.body.prefix(half))) }
        client?.urlProtocol(self, didLoad: Data(answer.body.dropFirst(half)))
        #else
        // swift-corelibs-foundation's async `data(for:)` keeps only the last chunk a URLProtocol loads.
        client?.urlProtocol(self, didLoad: answer.body)
        #endif
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    private static func readBody(_ request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        while stream.hasBytesAvailable {
            let read = stream.read(&buffer, maxLength: buffer.count)
            if read <= 0 { break }
            data.append(buffer, count: read)
        }
        return data
    }

    /// A client whose session answers through this stub, and the ports it reported as unverified.
    static func client() -> (EngineAPIClient, Locked<[Int]>) {
        let reported = Locked<[Int]>([])
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [StubEngine.self]
        let endpoint = EngineEndpoint(port: port, credentials: credentials)
        let client = EngineAPIClient(endpoint: { endpoint }, onUnverifiedServer: { port in
            reported.update { $0.append(port) }
        }, configuration: configuration)
        return (client, reported)
    }
}

/// Records requests and answers them in process, for the generated client and the data layer.
final class RecordingTransport: APITransport, @unchecked Sendable {
    private let lock = NSLock()
    private var sent: [APIRequest] = []
    private let answer: @Sendable (APIRequest) throws -> APIResponse

    init(_ answer: @escaping @Sendable (APIRequest) throws -> APIResponse) {
        self.answer = answer
    }

    var requests: [APIRequest] { lock.withLock { sent } }

    func send(_ request: APIRequest) async throws -> APIResponse {
        lock.withLock { sent.append(request) }
        return try answer(request)
    }

    static func json(_ text: String) -> RecordingTransport {
        RecordingTransport { _ in APIResponse(status: 200, body: Data(text.utf8)) }
    }
}

/// A minimal asset, as the engine sends it (required fields, a few nullable ones as null).
let sampleAssetJSON = """
{"id":"a1","kind":"image","mode":"photos","folder_id":null,"filename":"IMG_0001.HEIC","mime_type":"image/heic",
"size_bytes":2048,"sha256":"abc","favorite":false,"processing_state":"ready","created_at":"2026-01-01T00:00:00Z",
"updated_at":"2026-01-02T00:00:00Z","thumbnail_etag":"t-9","width":4032,"height":3024,"taken_at":null}
"""
