import BentoAPI
import CryptoKit
import Foundation

/// Instant-start view cache (Android's `UiCache`, `architecture/android-runtime.md` §8): each top-level destination
/// stores its first screen (at most `maxItems` models) in `<directory>/<key>.json` after a successful load and shows
/// it on a cold start, before the engine is ready. It is a view cache, not a catalog: everything is dropped when the
/// vault changes (`bindVault`), on sign-out (`clear`) or when `schemaVersion` (the contract) changes. A shared space
/// keeps its own files (`<key>--<hash of the space>.json`).
public final class UiCache: Sendable {
    public static let maxItems = 300
    private static let separator = "--"

    private let directory: URL
    private let schemaVersion: String
    private let lock = Locked<Void>(())

    private struct Envelope: Codable {
        var schema: String
        var vault: String?
        var savedAtMs: Int
        var items: JSONValue
        /// Nil for Mi espacio.
        var space: String?

        enum CodingKeys: String, CodingKey {
            case schema
            case vault
            case savedAtMs = "saved_at_ms"
            case items
            case space
        }
    }

    /// `directory`: `Application Support/Bento/ui-cache` in the app. `schemaVersion`: changes with the contract
    /// (`UiCache.contractVersion`), so a model change never decodes old files.
    public init(directory: URL, schemaVersion: String = UiCache.contractVersion) {
        self.directory = directory
        self.schemaVersion = schemaVersion
    }

    /// A fingerprint of the generated models: a new contract invalidates every cached screen.
    public static let contractVersion = BentoAPIInfo.contractHash

    private var marker: URL { directory.appendingPathComponent("vault.id") }

    /// The vault the cached screens belong to (nil before the first successful vault status).
    public func currentVault() -> String? {
        lock.update { _ in readVault() }
    }

    /// Records the active vault; a vault other than the cached one clears every entry.
    public func bindVault(_ vaultID: String?) {
        lock.update { _ in
            guard vaultID != readVault() else { return }
            removeAll()
            try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try? Data((vaultID ?? "").utf8).write(to: marker, options: .atomic)
        }
    }

    public func write<Item: Encodable>(_ key: String, items: [Item], space: SpaceRef = .personal,
                                       now: Date = Date()) {
        lock.update { _ in
            guard let file = file(key, space),
                  let data = try? APICoding.encoder.encode(Array(items.prefix(Self.maxItems))),
                  let json = try? APICoding.decoder.decode(JSONValue.self, from: data) else { return }
            let envelope = Envelope(schema: schemaVersion, vault: readVault(),
                                    savedAtMs: Int(now.timeIntervalSince1970 * 1000), items: json,
                                    space: space.sharedID)
            try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try? APICoding.encoder.encode(envelope).write(to: file, options: .atomic)
        }
    }

    /// The cached items, or nil when missing, from another vault, space or schema version.
    public func read<Item: Decodable>(_ key: String, as type: Item.Type = Item.self, space: SpaceRef = .personal)
        -> [Item]? {
        lock.update { _ in
            guard let file = file(key, space), let data = try? Data(contentsOf: file) else { return nil }
            guard let envelope = try? APICoding.decoder.decode(Envelope.self, from: data),
                  envelope.schema == schemaVersion, envelope.vault == readVault(), envelope.space == space.sharedID,
                  let items = try? envelope.items.decode([Item].self) else {
                try? FileManager.default.removeItem(at: file)
                return nil
            }
            return items
        }
    }

    /// Sign-out, reset, vault change.
    public func clear() {
        lock.update { _ in removeAll() }
    }

    /// Drops the cached screens of every shared space not in `spaceIDs` (left, removed, deleted).
    public func retainSpaces(_ spaceIDs: some Collection<String>) {
        lock.update { _ in
            let kept = spaceIDs.map { Self.separator + Self.hash($0) + ".json" }
            let files = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
            for name in files where name.contains(Self.separator) && !kept.contains(where: { name.hasSuffix($0) }) {
                try? FileManager.default.removeItem(at: directory.appendingPathComponent(name))
            }
        }
    }

    private func readVault() -> String? {
        guard let data = try? Data(contentsOf: marker) else { return nil }
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }

    private func removeAll() {
        let files = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        for name in files { try? FileManager.default.removeItem(at: directory.appendingPathComponent(name)) }
    }

    private func file(_ key: String, _ space: SpaceRef) -> URL? {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyz0123456789_-")
        let valid = !key.isEmpty && key.count <= 64 && !key.contains(Self.separator)
            && key.unicodeScalars.allSatisfy { allowed.contains($0) }
        guard valid else {
            assertionFailure("bad cache key \(key)")
            return nil
        }
        let suffix = space.sharedID.map { Self.separator + Self.hash($0) } ?? ""
        return directory.appendingPathComponent("\(key)\(suffix).json")
    }

    static func hash(_ value: String) -> String {
        SHA256.hash(data: Data(value.utf8)).prefix(12).map { String(format: "%02x", $0) }.joined()
    }
}
