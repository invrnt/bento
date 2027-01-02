import Foundation
import XCTest
@testable import BentoAPI

/// Sample payloads decode into the generated models, defaults fill in, and requests carry the right path, query and
/// body.
final class ModelTests: XCTestCase {
    func testAnAssetDecodesWithNullsAndDefaults() throws {
        let asset = try BentoEndpoints.decode(AssetResponse.self, from: Data(sampleAssetJSON.utf8))
        XCTAssertEqual(asset.id, "a1")
        XCTAssertNil(asset.folderId)
        XCTAssertNil(asset.takenAt)
        XCTAssertEqual(asset.thumbnailEtag, "t-9")
        XCTAssertEqual(asset.width, 4032)
        // Absent, with a literal default in the contract.
        XCTAssertEqual(asset.spaceId, "personal")
        XCTAssertFalse(asset.locallyAvailable)
        XCTAssertEqual(asset.rotation, 0)
    }

    func testATimelinePageDecodes() throws {
        let json = """
        {"groups":[{"date":"2026-01-01","assets":[\(sampleAssetJSON)]}],"next_cursor":"c2"}
        """
        let page = try BentoEndpoints.decode(PhotoTimelineResponse.self, from: Data(json.utf8))
        XCTAssertEqual(page.groups.first?.assets.first?.id, "a1")
        XCTAssertEqual(page.nextCursor, "c2")
        let last = try BentoEndpoints.decode(PhotoTimelineResponse.self, from: Data(#"{"groups":[],"next_cursor":null}"#.utf8))
        XCTAssertNil(last.nextCursor)
    }

    func testAMissingRequiredFieldIsADecodingError() {
        XCTAssertThrowsError(try BentoEndpoints.decode(PhotoTimelineResponse.self, from: Data("{}".utf8))) { error in
            guard case let .decoding(description)? = error as? APIError else { return XCTFail("\(error)") }
            XCTAssertTrue(description.contains("groups"), description)
        }
    }

    func testDefaultsAreLeftOutOfRequestBodies() throws {
        func object(_ body: some Encodable) throws -> [String: Any] {
            try XCTUnwrap(try JSONSerialization.jsonObject(with: APICoding.encoder.encode(body)) as? [String: Any])
        }
        let standard = try object(CreatePublicLinkRequest())
        XCTAssertNil(standard["quality"], "a default is not sent, as on Android")
        XCTAssertNil(standard["ttl_days"])
        let custom = try object(CreatePublicLinkRequest(quality: "original", ttlDays: 30))
        XCTAssertEqual(custom["quality"] as? String, "original")
        XCTAssertEqual(custom["ttl_days"] as? Int, 30)
        // Optional fields are left out when nil.
        XCTAssertEqual(try object(FolderCreateRequest(name: "Viajes")).keys.sorted(), ["name"])
        // And a defaulted field still decodes when absent.
        let decoded = try APICoding.decoder.decode(CreatePublicLinkRequest.self, from: Data("{}".utf8))
        XCTAssertEqual(decoded.ttlDays, 7)
    }

    func testEnumsDecodeTheirWireValues() throws {
        XCTAssertEqual(try APICoding.decoder.decode(DriveSort.self, from: Data(#""name""#.utf8)), .name)
        XCTAssertEqual(SortOrder.desc.queryValue, "desc")
    }

    func testFreeFormAnswersAreJSONValues() throws {
        let value = try APICoding.decoder.decode(JSONValue.self, from: Data(#"{"paths":{"a_b":"/Fotos"},"n":2}"#.utf8))
        // Map keys keep their spelling (no snake-case key strategy).
        XCTAssertEqual(value["paths"]?["a_b"]?.stringValue, "/Fotos")
        XCTAssertEqual(value["n"]?.intValue, 2)
        struct Paths: Decodable { let paths: [String: String] }
        XCTAssertEqual(try value.decode(Paths.self).paths["a_b"], "/Fotos")
    }

    func testGeneratedCallsBuildPathQueryAndBody() async throws {
        let transport = RecordingTransport.json(#"{"items":[],"next_cursor":null}"#)
        let api = BentoEndpoints(transport: transport)
        _ = try await api.driveItems(folderId: "f 1", cursor: "c+1", sort: .name, space: "personal")
        var request = try XCTUnwrap(transport.requests.last)
        XCTAssertEqual(request.method, "GET")
        XCTAssertEqual(request.pathWithQuery, "/api/drive/items?folder_id=f%201&cursor=c%2B1&limit=50&sort=name&space=personal")

        let folders = RecordingTransport.json(#"{"id":"f2","name":"Viajes","parent_id":null}"#)
        _ = try? await BentoEndpoints(transport: folders).createFolder(body: FolderCreateRequest(name: "Viajes"))
        request = try XCTUnwrap(folders.requests.last)
        XCTAssertEqual(request.method, "POST")
        XCTAssertEqual(request.path, "/api/drive/folders")
        XCTAssertEqual(String(decoding: try XCTUnwrap(request.body), as: UTF8.self), #"{"name":"Viajes"}"#)

        let links = RecordingTransport { _ in APIResponse(status: 204, body: Data()) }
        try await BentoEndpoints(transport: links).deletePublicLink(linkId: "l/1")
        XCTAssertEqual(links.requests.last?.path, "/api/public-links/l%2F1")
        XCTAssertEqual(links.requests.last?.method, "DELETE")
    }

    func testTheHandWrittenOperationsAreNotGenerated() {
        XCTAssertTrue(handWrittenOperations.contains("uploadAsset"))
        XCTAssertTrue(handWrittenOperations.contains("libraryEvents"))
        XCTAssertFalse(BentoAPIInfo.contractHash.isEmpty)
    }
}
