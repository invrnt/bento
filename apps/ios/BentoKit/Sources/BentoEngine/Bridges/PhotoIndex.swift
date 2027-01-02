import Foundation
import SQLite3

/// The photo library's numeric ids and change generations (the `media_store` bridge needs both and PhotoKit has
/// neither): one SQLite row per PHAsset `localIdentifier` ever seen.
///
/// - `media_id` is `INTEGER PRIMARY KEY AUTOINCREMENT`: assigned once, never reused, stable across launches. The engine
///   stores it as `backup_files.source_key`, so it must outlive the app process; it lives next to (not inside) the
///   engine's data directory, which must stay empty until the engine creates it (the key-lost check).
/// - `generation` is a counter bumped for every insert or change (the Android `GENERATION_MODIFIED`): the engine's
///   `media_changes(since)` cursor. Rows are never deleted; `present = 0` marks assets that are gone or hidden.
/// - `volume` names the current numbering of generations; a new value makes the engine reconcile in full.
///
/// Not thread-safe: `IOSPhotoLibrary` serializes every use with its lock.
final class PhotoIndex {
    struct Entry: Equatable {
        var localID: String
        var bucket: String
        var modifiedMs: Int64?
        var isVideo: Bool
    }

    struct Row: Equatable {
        var mediaID: Int64
        var localID: String
        var bucket: String
        var generation: Int64
        var isVideo: Bool
    }

    struct BucketCount: Equatable {
        var bucket: String
        var count: Int
        var videoCount: Int
        var sizeBytes: Int64
    }

    enum Failure: Error {
        case sqlite(Int32)
    }

    private let db: OpaquePointer
    /// The highest generation handed out so far.
    private(set) var lastGeneration: Int64 = 0

    init(url: URL) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        var handle: OpaquePointer?
        let opened = sqlite3_open_v2(url.path, &handle, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil)
        guard opened == SQLITE_OK, let handle else {
            sqlite3_close(handle)
            throw Failure.sqlite(opened)
        }
        db = handle
        try execute("PRAGMA journal_mode = WAL")
        try execute("""
            CREATE TABLE IF NOT EXISTS assets (
                media_id INTEGER PRIMARY KEY AUTOINCREMENT,
                local_id TEXT NOT NULL UNIQUE,
                bucket TEXT NOT NULL,
                generation INTEGER NOT NULL,
                modified_ms INTEGER,
                is_video INTEGER NOT NULL DEFAULT 0,
                present INTEGER NOT NULL DEFAULT 1,
                size_bytes INTEGER
            );
            CREATE INDEX IF NOT EXISTS assets_generation ON assets (generation);
            CREATE INDEX IF NOT EXISTS assets_bucket ON assets (bucket, media_id);
            CREATE TABLE IF NOT EXISTS state (key TEXT PRIMARY KEY, value BLOB);
            """)
        lastGeneration = try query("SELECT COALESCE(MAX(generation), 0) FROM assets") { $0.int64(0) }.first ?? 0
    }

    deinit { sqlite3_close(db) }

    // MARK: State

    /// The current volume version, created on first use.
    func volumeVersion() throws -> String {
        if let data = try state("volume"), let text = String(data: data, encoding: .utf8), !text.isEmpty {
            return text
        }
        return try resetVolume()
    }

    /// Starts a new numbering (the stored change history could not be read): the engine reconciles in full.
    @discardableResult
    func resetVolume() throws -> String {
        let version = "ios-" + UUID().uuidString.lowercased()
        try setState("volume", Data(version.utf8))
        return version
    }

    func changeToken() throws -> Data? { try state("change_token") }

    func setChangeToken(_ data: Data?) throws { try setState("change_token", data) }

    private func state(_ key: String) throws -> Data? {
        try query("SELECT value FROM state WHERE key = ?", [.text(key)]) { $0.blob(0) }.first ?? nil
    }

    private func setState(_ key: String, _ value: Data?) throws {
        if let value {
            let sql = "INSERT INTO state (key, value) VALUES (?, ?) "
                + "ON CONFLICT (key) DO UPDATE SET value = excluded.value"
            try run(sql, [.text(key), .blob(value)])
        } else {
            try run("DELETE FROM state WHERE key = ?", [.text(key)])
        }
    }

    // MARK: Writes

    /// Records `entries` as present: new ones get an id, and new or changed ones (bucket, modification time, or back
    /// from absent) get the next generation. Unchanged rows keep theirs.
    func upsert(_ entries: [Entry]) throws {
        guard !entries.isEmpty else { return }
        try transaction {
            let known = try existing(localIDs: entries.map(\.localID))
            try apply(entries, known: known)
        }
    }

    /// A full listing: `entries` are everything present now; every other row becomes absent.
    func reconcile(_ entries: [Entry]) throws {
        try transaction {
            let known = try existing(localIDs: nil)
            try apply(entries, known: known)
            let seen = Set(entries.map(\.localID))
            let gone = known.filter { $0.value.present && !seen.contains($0.key) }.map(\.key)
            try markAbsentRows(gone)
        }
    }

    func markAbsent(_ localIDs: [String]) throws {
        guard !localIDs.isEmpty else { return }
        try transaction { try markAbsentRows(localIDs) }
    }

    /// Remembers the size of the resource the bridge reads, for the buckets' `size_bytes`.
    func setSizes(_ sizes: [(mediaID: Int64, sizeBytes: Int64)]) throws {
        guard !sizes.isEmpty else { return }
        try transaction {
            let statement = try Statement(db, "UPDATE assets SET size_bytes = ? WHERE media_id = ?")
            for size in sizes {
                try statement.run([.int(size.sizeBytes), .int(size.mediaID)])
            }
        }
    }

    private struct Known {
        var bucket: String
        var modifiedMs: Int64?
        var present: Bool
        var isVideo: Bool
    }

    private func existing(localIDs: [String]?) throws -> [String: Known] {
        var known: [String: Known] = [:]
        let read: (Statement) -> Void = { row in
            known[row.text(0)] = Known(bucket: row.text(1), modifiedMs: row.optionalInt64(2),
                                       present: row.int64(3) != 0, isVideo: row.int64(4) != 0)
        }
        let columns = "SELECT local_id, bucket, modified_ms, present, is_video FROM assets"
        guard let localIDs else {
            _ = try query(columns) { read($0) }
            return known
        }
        for chunk in localIDs.chunked(into: 500) {
            let marks = Array(repeating: "?", count: chunk.count).joined(separator: ",")
            _ = try query("\(columns) WHERE local_id IN (\(marks))", chunk.map { .text($0) }) { read($0) }
        }
        return known
    }

    private func apply(_ entries: [Entry], known: [String: Known]) throws {
        let insert = try Statement(db, """
            INSERT INTO assets (local_id, bucket, generation, modified_ms, is_video, present) VALUES (?, ?, ?, ?, ?, 1)
            """)
        let update = try Statement(db, """
            UPDATE assets SET bucket = ?, generation = ?, modified_ms = ?, is_video = ?, present = 1 WHERE local_id = ?
            """)
        var seen = Set<String>()
        for entry in entries where seen.insert(entry.localID).inserted {
            let modified: SQLValue = entry.modifiedMs.map { .int($0) } ?? .null
            let video: SQLValue = .int(entry.isVideo ? 1 : 0)
            guard let current = known[entry.localID] else {
                lastGeneration += 1
                try insert.run([.text(entry.localID), .text(entry.bucket), .int(lastGeneration), modified, video])
                continue
            }
            let changed = !current.present || current.bucket != entry.bucket || current.modifiedMs != entry.modifiedMs
                || current.isVideo != entry.isVideo
            guard changed else { continue }
            lastGeneration += 1
            try update.run([.text(entry.bucket), .int(lastGeneration), modified, video, .text(entry.localID)])
        }
    }

    private func markAbsentRows(_ localIDs: [String]) throws {
        let statement = try Statement(db, "UPDATE assets SET present = 0 WHERE local_id = ?")
        for localID in localIDs {
            try statement.run([.text(localID)])
        }
    }

    // MARK: Reads

    /// Present rows changed after `generation`, oldest change first.
    func changed(since generation: Int64, limit: Int) throws -> [Row] {
        try query("""
            SELECT media_id, local_id, bucket, generation, is_video FROM assets
            WHERE present = 1 AND generation > ? ORDER BY generation, media_id LIMIT ?
            """, [.int(generation), .int(Int64(max(1, limit)))], read: Self.row)
    }

    /// Present rows of `bucket` with an id above `after`, by id.
    func bucketRows(_ bucket: String, after: Int64, limit: Int) throws -> [Row] {
        try query("""
            SELECT media_id, local_id, bucket, generation, is_video FROM assets
            WHERE present = 1 AND bucket = ? AND media_id > ? ORDER BY media_id LIMIT ?
            """, [.text(bucket), .int(after), .int(Int64(max(1, limit)))], read: Self.row)
    }

    func bucketCounts() throws -> [BucketCount] {
        try query("""
            SELECT bucket, COUNT(*), SUM(is_video), SUM(COALESCE(size_bytes, 0)) FROM assets
            WHERE present = 1 GROUP BY bucket ORDER BY bucket
            """) {
            BucketCount(bucket: $0.text(0), count: Int($0.int64(1)), videoCount: Int($0.int64(2)),
                        sizeBytes: $0.int64(3))
        }
    }

    /// The local identifiers of `mediaIDs` (present or not).
    func localIDs(for mediaIDs: [Int64]) throws -> [Int64: String] {
        var found: [Int64: String] = [:]
        for chunk in mediaIDs.chunked(into: 500) {
            let marks = Array(repeating: "?", count: chunk.count).joined(separator: ",")
            let sql = "SELECT media_id, local_id FROM assets WHERE media_id IN (\(marks))"
            _ = try query(sql, chunk.map { .int($0) }) { found[$0.int64(0)] = $0.text(1) }
        }
        return found
    }

    func mediaID(for localID: String) throws -> Int64? {
        try query("SELECT media_id FROM assets WHERE local_id = ?", [.text(localID)]) { $0.int64(0) }.first
    }

    private static func row(_ statement: Statement) -> Row {
        Row(mediaID: statement.int64(0), localID: statement.text(1), bucket: statement.text(2),
            generation: statement.int64(3), isVideo: statement.int64(4) != 0)
    }

    // MARK: SQLite

    private func execute(_ sql: String) throws {
        let code = sqlite3_exec(db, sql, nil, nil, nil)
        guard code == SQLITE_OK else { throw Failure.sqlite(code) }
    }

    private func run(_ sql: String, _ values: [SQLValue] = []) throws {
        try Statement(db, sql).run(values)
    }

    private func query<T>(_ sql: String, _ values: [SQLValue] = [], read: (Statement) throws -> T) throws -> [T] {
        let statement = try Statement(db, sql)
        try statement.bind(values)
        var rows: [T] = []
        while try statement.step() {
            rows.append(try read(statement))
        }
        return rows
    }

    private func transaction(_ body: () throws -> Void) throws {
        try execute("BEGIN IMMEDIATE")
        do {
            try body()
            try execute("COMMIT")
        } catch {
            try? execute("ROLLBACK")
            throw error
        }
    }
}

enum SQLValue {
    case int(Int64)
    case text(String)
    case blob(Data)
    case null
}

/// One prepared statement (finalized on deinit).
final class Statement {
    private let handle: OpaquePointer
    private let db: OpaquePointer

    /// SQLite copies bound text and blobs (`SQLITE_TRANSIENT`).
    private static var transient: sqlite3_destructor_type { unsafeBitCast(-1, to: sqlite3_destructor_type.self) }

    init(_ db: OpaquePointer, _ sql: String) throws {
        var prepared: OpaquePointer?
        let code = sqlite3_prepare_v2(db, sql, -1, &prepared, nil)
        guard code == SQLITE_OK, let prepared else { throw PhotoIndex.Failure.sqlite(code) }
        handle = prepared
        self.db = db
    }

    deinit { sqlite3_finalize(handle) }

    func bind(_ values: [SQLValue]) throws {
        sqlite3_reset(handle)
        sqlite3_clear_bindings(handle)
        for (offset, value) in values.enumerated() {
            let index = Int32(offset + 1)
            let code: Int32 = switch value {
            case let .int(number): sqlite3_bind_int64(handle, index, number)
            case let .text(text): sqlite3_bind_text(handle, index, text, -1, Self.transient)
            case let .blob(data):
                data.withUnsafeBytes {
                    sqlite3_bind_blob(handle, index, $0.baseAddress, Int32($0.count), Self.transient)
                }
            case .null: sqlite3_bind_null(handle, index)
            }
            guard code == SQLITE_OK else { throw PhotoIndex.Failure.sqlite(code) }
        }
    }

    func step() throws -> Bool {
        switch sqlite3_step(handle) {
        case SQLITE_ROW: return true
        case SQLITE_DONE: return false
        case let code: throw PhotoIndex.Failure.sqlite(code)
        }
    }

    func run(_ values: [SQLValue]) throws {
        try bind(values)
        while try step() {}
    }

    func int64(_ column: Int32) -> Int64 { sqlite3_column_int64(handle, column) }

    func optionalInt64(_ column: Int32) -> Int64? {
        sqlite3_column_type(handle, column) == SQLITE_NULL ? nil : sqlite3_column_int64(handle, column)
    }

    func text(_ column: Int32) -> String {
        guard let text = sqlite3_column_text(handle, column) else { return "" }
        return String(cString: text)
    }

    func blob(_ column: Int32) -> Data? {
        guard sqlite3_column_type(handle, column) != SQLITE_NULL else { return nil }
        let count = Int(sqlite3_column_bytes(handle, column))
        guard count > 0, let bytes = sqlite3_column_blob(handle, column) else { return Data() }
        return Data(bytes: bytes, count: count)
    }
}

extension Array {
    func chunked(into size: Int) -> [[Element]] {
        stride(from: 0, to: count, by: size).map { Array(self[$0..<Swift.min($0 + size, count)]) }
    }
}
