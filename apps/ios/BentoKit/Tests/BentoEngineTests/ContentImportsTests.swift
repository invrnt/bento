import Foundation
import XCTest
@testable import BentoEngine

final class ContentImportsTests: XCTestCase {
    private final class Clock: @unchecked Sendable {
        var now = Date(timeIntervalSince1970: 1_000_000)
    }

    private var directory: URL!

    override func setUpWithError() throws {
        directory = try TestMedia.directory()
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: directory)
    }

    private func file(_ name: String, _ text: String) throws -> URL {
        let url = directory.appendingPathComponent(name)
        try Data(text.utf8).write(to: url)
        return url
    }

    func testAHandleIsDescribedThenAdoptedOnce() throws {
        let imports = IOSContentImports(stateDirectory: directory.appendingPathComponent("state"))
        let handle = try imports.register(url: try file("Factura marzo.pdf", "%PDF-1.7 hello"))
        let description = TestMedia.json(try imports.describe(handle: handle))
        XCTAssertEqual(description["display_name"] as? String, "Factura marzo.pdf")
        XCTAssertEqual(description["mime_type"] as? String, "application/pdf")
        XCTAssertEqual(description["size_bytes"] as? Int, 14)

        let fd = try imports.adopt(handle: handle)
        let content = try FileHandle(fileDescriptor: fd, closeOnDealloc: true).readToEnd()
        XCTAssertEqual(content, Data("%PDF-1.7 hello".utf8))
        XCTAssertEqual(TestMedia.code { try imports.adopt(handle: handle) }, "not_found")
        XCTAssertEqual(TestMedia.code { try imports.describe(handle: handle) }, "not_found")
        XCTAssertEqual(imports.pendingCount, 0)
    }

    func testOverridesAndUnknownTypes() throws {
        let imports = IOSContentImports(stateDirectory: directory)
        let handle = try imports.register(url: try file("blob", "x"), displayName: "Foto.heic", mimeType: nil)
        let description = TestMedia.json(try imports.describe(handle: handle))
        XCTAssertEqual(description["display_name"] as? String, "Foto.heic")
        XCTAssertEqual(description["mime_type"] as? String, "image/heic")
        let other = try imports.register(url: try file("data.unknownext", "x"))
        XCTAssertEqual(TestMedia.json(try imports.describe(handle: other))["mime_type"] as? String,
                       "application/octet-stream")
        XCTAssertNotEqual(handle, other)
        imports.clear()
        XCTAssertEqual(imports.pendingCount, 0)
    }

    func testUnclaimedHandlesExpireAndTheirDescriptorsClose() throws {
        let clock = Clock()
        let imports = IOSContentImports(stateDirectory: directory, ttl: 600, clock: { clock.now })
        let handle = try imports.register(url: try file("a.txt", "a"))
        clock.now += 601
        XCTAssertEqual(TestMedia.code { try imports.describe(handle: handle) }, "not_found")
        XCTAssertEqual(imports.pendingCount, 0)
    }

    func testRegisterErrors() throws {
        let imports = IOSContentImports(stateDirectory: directory)
        XCTAssertEqual(TestMedia.code { try imports.register(url: URL(fileURLWithPath: "/no/such/file")) },
                       "not_found")
        XCTAssertEqual(TestMedia.code { try imports.register(url: self.directory) }, "unsupported",
                       "folders are not imported")
    }

    func testDocumentsOpenOnlyWhileGranted() throws {
        let state = directory.appendingPathComponent("state")
        let imports = IOSContentImports(stateDirectory: state)
        let zip = try file("takeout-001.zip", "PK zip")
        let uri = try imports.grantDocument(url: zip)
        XCTAssertTrue(uri.hasPrefix("content://dev.bento.documents/"))

        let fd = try imports.openDocument(uri: uri)
        XCTAssertEqual(try FileHandle(fileDescriptor: fd, closeOnDealloc: true).readToEnd(), Data("PK zip".utf8))
        // The grant survives a restart.
        let reopened = IOSContentImports(stateDirectory: state)
        XCTAssertEqual(reopened.grantedDocuments, [uri])
        _ = close(try reopened.openDocument(uri: uri))

        XCTAssertEqual(TestMedia.code { try imports.openDocument(uri: "content://dev.bento.documents/ffff") },
                       "permission_denied")
        XCTAssertEqual(TestMedia.code { try imports.openDocument(uri: "file:///etc/hosts") }, "permission_denied")
        try FileManager.default.removeItem(at: zip)
        XCTAssertEqual(TestMedia.code { try imports.openDocument(uri: uri) }, "not_found")
        imports.revokeDocument(uri: uri)
        XCTAssertEqual(TestMedia.code { try imports.openDocument(uri: uri) }, "permission_denied")
        XCTAssertEqual(IOSContentImports(stateDirectory: state).grantedDocuments, [])
    }
}
