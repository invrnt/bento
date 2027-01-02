import Foundation
import Security

/// The device wrapping key the engine's `WrappedFileKeyStore` needs (`BENTO_DEVICE_WRAPPING_KEY`, 32 bytes).
/// On Android the Keystore wraps it in a file; on iOS the Keychain keeps it, encrypted by the device's
/// Secure Enclave-backed data protection keys (`architecture/ios-runtime.md` §4).
public protocol WrappingKeyStore: Sendable {
    /// The stored key, or `nil` when there is none.
    func load() throws -> Data?
    /// Stores a new key (only when `load()` returned `nil`).
    func save(_ key: Data) throws
    /// Forgets the key (device reset).
    func delete() throws
}

public enum WrappingKeyError: Error, Equatable {
    /// The engine's data exists but its key is gone (restored from a backup to another phone, or the Keychain was
    /// wiped). The data can no longer be opened: the person resets this phone and links it again.
    case keyLost
    case keychain(OSStatus)
    case invalidKey
}

public enum WrappingKey {
    public static let length = 32

    /// The key for `dataDirectory`: the stored one, or a new one when this phone has no engine data yet. Never makes
    /// a new key next to existing data (that would silently orphan it).
    public static func resolve(store: WrappingKeyStore, dataDirectory: URL) throws -> Data {
        if let key = try store.load() {
            guard key.count == length else { throw WrappingKeyError.invalidKey }
            return key
        }
        if hasEngineData(dataDirectory) {
            throw WrappingKeyError.keyLost
        }
        let key = Data.secureRandom(count: length)
        try store.save(key)
        return key
    }

    static func hasEngineData(_ directory: URL) -> Bool {
        let contents = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        return !contents.isEmpty
    }
}

/// Keychain generic password `dev.bento.wrapping.v1`, readable after the first unlock so background tasks can start
/// the engine, and never synced or restored to another device (`ThisDeviceOnly`).
public struct KeychainWrappingKeyStore: WrappingKeyStore {
    public static let defaultService = "dev.bento.wrapping.v1"
    let service: String
    let accessGroup: String?

    public init(service: String = KeychainWrappingKeyStore.defaultService, accessGroup: String? = nil) {
        self.service = service
        self.accessGroup = accessGroup
    }

    private func query() -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: "device",
        ]
        if let accessGroup { query[kSecAttrAccessGroup as String] = accessGroup }
        return query
    }

    public func load() throws -> Data? {
        var query = query()
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess: return result as? Data
        case errSecItemNotFound: return nil
        default: throw WrappingKeyError.keychain(status)
        }
    }

    public func save(_ key: Data) throws {
        var query = query()
        query[kSecValueData as String] = key
        query[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        query[kSecAttrSynchronizable as String] = false
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw WrappingKeyError.keychain(status) }
    }

    public func delete() throws {
        let status = SecItemDelete(query() as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw WrappingKeyError.keychain(status) }
    }
}

/// A key store that lives in memory (tests, previews).
public final class InMemoryWrappingKeyStore: WrappingKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var key: Data?

    public init(key: Data? = nil) { self.key = key }

    public func load() throws -> Data? { lock.withLock { key } }
    public func save(_ key: Data) throws { lock.withLock { self.key = key } }
    public func delete() throws { lock.withLock { key = nil } }
}
