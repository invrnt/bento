import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
import XCTest
@testable import BentoAPI
@testable import BentoEngine

/// The typed client keeps every rule of `EngineAPIClient`: token, nonce, and a response that must prove it came from
/// this engine (`architecture/android-runtime.md` §2.1), streams and uploads included.
final class TransportTests: XCTestCase {
    func testVerifiedAnswersDecodeIntoGeneratedModels() async throws {
        StubEngine.reset { _ in .json(#"{"status":"ok","storage_backend":"fake","telegram_configured":false}"#) }
        let (client, reported) = StubEngine.client()
        let api = BentoEndpoints(client: client)

        let health = try await api.health()

        XCTAssertEqual(health.status, "ok")
        let request = try XCTUnwrap(StubEngine.recorded.last)
        XCTAssertEqual(request.url?.path, "/api/health")
        XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer test-token")
        XCTAssertEqual(request.value(forHTTPHeaderField: ServerProof.nonceHeader)?.count, 22)
        XCTAssertEqual(reported.get(), [])
    }

    func testAnAnswerWithoutTheProofIsRefusedAndReported() async throws {
        for proof in [StubAnswer.Proof.missing, .wrongKey] {
            StubEngine.reset { _ in StubAnswer(body: Data(#"{"status":"ok"}"#.utf8), proof: proof) }
            let (client, reported) = StubEngine.client()
            do {
                _ = try await BentoEndpoints(client: client).health()
                XCTFail("expected unverifiedServer")
            } catch let error as APIError {
                XCTAssertEqual(error, .unverifiedServer)
            }
            XCTAssertEqual(reported.get(), [StubEngine.port])
        }
    }

    func testAnErrorAnswerIsRefusedWithoutProofToo() async throws {
        StubEngine.reset { _ in StubAnswer(status: 404, body: Data(#"{"error":{"code":"asset_not_found"}}"#.utf8),
                                           proof: .missing) }
        let (client, _) = StubEngine.client()
        do {
            _ = try await BentoEndpoints(client: client).assetDetail(assetId: "a1")
            XCTFail("expected unverifiedServer")
        } catch let error as APIError {
            XCTAssertEqual(error, .unverifiedServer)
        }
    }

    func testCallerHeadersCannotReplaceTheTokenOrTheNonce() async throws {
        StubEngine.reset { _ in .json("{}") }
        let (client, _) = StubEngine.client()
        _ = try await client.send(method: "GET", path: "/api/health", headers: [
            "authorization": "Bearer stolen", "X-Bento-Nonce": "fixed", "X-Extra": "1",
        ])
        let request = try XCTUnwrap(StubEngine.recorded.last)
        XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer test-token")
        XCTAssertNotEqual(request.value(forHTTPHeaderField: ServerProof.nonceHeader), "fixed")
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Extra"), "1")
    }

    func testPathsThatLeaveTheLoopbackOriginAreRefused() async throws {
        StubEngine.reset { _ in .json("{}") }
        let (client, _) = StubEngine.client()
        for path in ["//bento.example/api/health", "http://bento.example/api/health", "api/health"] {
            do {
                _ = try await client.send(method: "GET", path: path)
                XCTFail("expected a refusal for \(path)")
            } catch {
                XCTAssertEqual(error as? EngineAPIError, .invalidResponse)
            }
        }
        XCTAssertTrue(StubEngine.recorded.isEmpty)
    }

    func testErrorAnswersMapToTypedProblems() async throws {
        StubEngine.reset { _ in
            var answer = StubAnswer.json(
                #"{"error":{"code":"telegram_flood_wait","message":"wait","details":{"x":1},"request_id":"r1"}}"#,
                status: 429
            )
            answer.headers["Retry-After"] = "30"
            return answer
        }
        let (client, _) = StubEngine.client()
        do {
            _ = try await BentoEndpoints(client: client).syncNow()
            XCTFail("expected an error")
        } catch let APIError.http(problem) {
            XCTAssertEqual(problem.status, 429)
            XCTAssertEqual(problem.kind, .rateLimited)
            XCTAssertEqual(problem.code, "telegram_flood_wait")
            XCTAssertEqual(problem.requestID, "r1")
            XCTAssertEqual(problem.retryAfterSeconds, 30)
            XCTAssertEqual(problem.details?["x"], .int(1))
        }
    }

    func testStreamsCheckTheProofBeforeAnyByteIsRead() async throws {
        StubEngine.reset { _ in StubAnswer(body: Data("event: ready\ndata: {}\n\n".utf8), proof: .wrongKey) }
        let (client, reported) = StubEngine.client()
        do {
            _ = try await client.open(path: "/api/events")
            XCTFail("expected unverifiedServer")
        } catch {
            XCTAssertEqual(error as? EngineAPIError, .unverifiedServer)
        }
        XCTAssertEqual(reported.get(), [StubEngine.port])

        StubEngine.reset { _ in StubAnswer(body: Data("event: ready\ndata: {}\n\n".utf8)) }
        let stream = try await client.open(path: "/api/events")
        let body = try await stream.readAll()
        XCTAssertEqual(String(decoding: body, as: UTF8.self), "event: ready\ndata: {}\n\n")
        XCTAssertEqual(StubEngine.recorded.last?.value(forHTTPHeaderField: "Authorization"), "Bearer test-token")
    }

    func testUploadsStreamAMultipartBodyAndCheckTheProof() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("upload-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("photo.jpg")
        try Data("JPEGBYTES".utf8).write(to: file)

        StubEngine.reset { _ in .json(sampleAssetJSON) }
        let (client, _) = StubEngine.client()
        let binary = BinaryEndpoints(client: client, temporaryDirectory: directory)
        let asset = try await binary.uploadAsset(UploadFile(url: file, fileName: "a\"b.jpg", mimeType: "image/jpeg"),
                                                 folderID: "f1", spaceID: "s1")

        XCTAssertEqual(asset.id, "a1")
        let request = try XCTUnwrap(StubEngine.recorded.last)
        XCTAssertEqual(request.httpMethod, "POST")
        XCTAssertEqual(request.url?.path, "/api/assets/upload")
        let contentType = try XCTUnwrap(request.value(forHTTPHeaderField: "Content-Type"))
        XCTAssertTrue(contentType.hasPrefix("multipart/form-data; boundary=bento-"))
        // The assembled body is removed after the upload.
        let left = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        XCTAssertEqual(left, ["photo.jpg"])

        StubEngine.reset { _ in StubAnswer(body: Data(sampleAssetJSON.utf8), proof: .missing) }
        do {
            _ = try await binary.uploadAsset(UploadFile(url: file))
            XCTFail("expected unverifiedServer")
        } catch let error as APIError {
            XCTAssertEqual(error, .unverifiedServer)
        }
    }

    func testMultipartBodiesStreamTheFileBetweenTheFields() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("multipart-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("photo.jpg")
        try Data("JPEGBYTES".utf8).write(to: file)
        let multipart = Multipart()
        let output = directory.appendingPathComponent("body")
        try multipart.write(fields: [("folder_id", "f1"), ("space_id", "s1")],
                            file: UploadFile(url: file, fileName: "a\"b\r\n.jpg", mimeType: "image/jpeg"), to: output)
        let body = String(decoding: try Data(contentsOf: output), as: UTF8.self)
        let b = multipart.boundary
        XCTAssertEqual(body, """
        --\(b)\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\nf1\r\n\
        --\(b)\r\nContent-Disposition: form-data; name="space_id"\r\n\r\ns1\r\n\
        --\(b)\r\nContent-Disposition: form-data; name="file"; filename="a\\"b.jpg"\r\n\
        Content-Type: image/jpeg\r\n\r\nJPEGBYTES\r\n--\(b)--\r\n
        """)
        XCTAssertEqual(Data(body.utf8), multipart.body(fields: [("folder_id", "f1"), ("space_id", "s1")],
                                                       fileName: "a\"b.jpg", mimeType: "image/jpeg",
                                                       data: Data("JPEGBYTES".utf8)))
    }

    func testQueryValuesAreStrictlyEncoded() {
        let request = APIRequest(method: "GET", path: "/api/search", query: [
            URLQueryItem(name: "q", value: "a+b c&d=é"),
            URLQueryItem(name: "cursor", value: nil),
            URLQueryItem(name: "limit", value: "50"),
        ])
        XCTAssertEqual(request.pathWithQuery, "/api/search?q=a%2Bb%20c%26d%3D%C3%A9&limit=50")
    }

    func testTheSlowTelegramShareGetsTheLongTimeout() {
        XCTAssertTrue(EngineTransport.isSlow(method: "POST", path: "/api/assets/a1/share/telegram"))
        XCTAssertFalse(EngineTransport.isSlow(method: "GET", path: "/api/assets/a1"))
    }
}
