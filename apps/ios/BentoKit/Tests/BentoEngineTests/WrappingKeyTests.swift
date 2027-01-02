import XCTest
@testable import BentoEngine

final class WrappingKeyTests: XCTestCase {
    private func temporaryDirectory() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    func testCreatesAKeyForANewPhoneAndReusesIt() throws {
        let store = InMemoryWrappingKeyStore()
        let directory = try temporaryDirectory().appendingPathComponent("bento")
        let key = try WrappingKey.resolve(store: store, dataDirectory: directory)
        XCTAssertEqual(key.count, 32)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: directory.appendingPathComponent("bento.db").path, contents: Data())
        XCTAssertEqual(try WrappingKey.resolve(store: store, dataDirectory: directory), key)
    }

    func testNeverMakesANewKeyNextToExistingData() throws {
        let directory = try temporaryDirectory()
        FileManager.default.createFile(atPath: directory.appendingPathComponent("bento.db").path, contents: Data())
        let store = InMemoryWrappingKeyStore()
        XCTAssertThrowsError(try WrappingKey.resolve(store: store, dataDirectory: directory)) { error in
            XCTAssertEqual(error as? WrappingKeyError, .keyLost)
        }
        XCTAssertNil(try store.load())
    }
}
