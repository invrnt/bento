import Foundation

// The hand-off between the share extension ("Guardar en Bento") and the app. The extension cannot start the engine
// (about 120 MB of memory, no engine data), so it copies what was shared into the App Group container with a small
// manifest; the app imports every finished batch through `POST /api/android/imports` when it comes to the foreground
// and deletes it. The engine's own data never lives in the group container. Compiled into both targets: Foundation
// only, no user-facing strings.

/// One shared file inside a batch directory.
struct ShareInboxItem: Codable, Hashable, Sendable {
    /// The file's name inside the batch directory (`0.heic`, `1.pdf`, …), never the shared name.
    var file: String
    /// The name the person sees in Bento (the engine sanitizes it again).
    var displayName: String
    var mimeType: String
    var sizeBytes: Int?
}

/// A finished share: where it goes and what it holds.
struct ShareInboxManifest: Codable, Hashable, Sendable {
    static let currentVersion = 1

    var version: Int = ShareInboxManifest.currentVersion
    var id: String
    var createdAt: Date
    /// The folder chosen in the sheet; nil lets the engine place it (photos and videos in Fotos by the date they were
    /// taken, other files at the root of Archivos), as the Android share sheet does.
    var folderID: String?
    var folderName: String?
    /// The space it is saved to (`personal` for Mi espacio).
    var spaceID: String
    var items: [ShareInboxItem]
}

/// A recent destination folder the extension may offer.
struct ShareInboxFolder: Codable, Hashable, Sendable, Identifiable {
    var id: String
    var name: String
}

/// What the app tells the extension before it is needed (the extension cannot ask the engine): the space shares go
/// to, its recent folders and whether the app lock is on (then nothing, not even a folder name, shows before the
/// person unlocks).
struct ShareInboxContext: Codable, Hashable, Sendable {
    var spaceID: String
    var spaceName: String?
    var folders: [ShareInboxFolder]
    var locked: Bool
    var updatedAt: Date

    static let personalSpaceID = "personal"
    static let maxFolders = 4

    var isPersonal: Bool { spaceID == Self.personalSpaceID }
}

/// Paths and file operations of the inbox. Every function is safe to call from any thread.
enum ShareInbox {
    static let appGroup = "group.dev.bento.app"
    static let manifestName = "manifest.json"
    static let partialSuffix = ".partial"
    /// A batch the extension never finished (it was killed) is deleted after this long.
    static let partialMaxAge: TimeInterval = 24 * 60 * 60

    /// The group container; nil when the build has no App Group entitlement (unsigned builds on a device).
    static func container(_ fileManager: FileManager = .default) -> URL? {
        fileManager.containerURL(forSecurityApplicationGroupIdentifier: appGroup)
    }

    static func inboxDirectory(_ fileManager: FileManager = .default) -> URL? {
        container(fileManager)?.appendingPathComponent("Inbox", isDirectory: true)
    }

    static func contextURL(_ fileManager: FileManager = .default) -> URL? {
        container(fileManager)?.appendingPathComponent("share-context.json", isDirectory: false)
    }

    // MARK: Context

    static func readContext() -> ShareInboxContext? {
        guard let url = contextURL(), let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(ShareInboxContext.self, from: data)
    }

    static func writeContext(_ context: ShareInboxContext) {
        guard let url = contextURL(), let data = try? JSONEncoder().encode(context) else { return }
        try? data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    // MARK: Batches (extension side)

    /// A new, empty directory to copy a batch into; invisible to the app until `commit`.
    static func makeBatchDirectory(id: String, fileManager: FileManager = .default) throws -> URL {
        guard let inbox = inboxDirectory(fileManager) else { throw CocoaError(.fileNoSuchFile) }
        let directory = inbox.appendingPathComponent(id + partialSuffix, isDirectory: true)
        try fileManager.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }

    /// Writes the manifest and makes the batch visible to the app in one rename.
    static func commit(_ manifest: ShareInboxManifest, from partial: URL, fileManager: FileManager = .default) throws {
        let data = try JSONEncoder().encode(manifest)
        try data.write(to: partial.appendingPathComponent(manifestName), options: [.atomic])
        let final = partial.deletingLastPathComponent().appendingPathComponent(manifest.id, isDirectory: true)
        try fileManager.moveItem(at: partial, to: final)
    }

    static func discard(_ directory: URL, fileManager: FileManager = .default) {
        try? fileManager.removeItem(at: directory)
    }

    // MARK: Batches (app side)

    /// Finished batches, oldest first. Also deletes partial batches older than `partialMaxAge`.
    static func pendingBatches(now: Date = Date(), fileManager: FileManager = .default) -> [URL] {
        guard let inbox = inboxDirectory(fileManager),
              let entries = try? fileManager.contentsOfDirectory(
                  at: inbox, includingPropertiesForKeys: [.creationDateKey, .isDirectoryKey],
                  options: [.skipsHiddenFiles]) else { return [] }
        var finished: [(URL, Date)] = []
        for entry in entries {
            let values = try? entry.resourceValues(forKeys: [.creationDateKey, .isDirectoryKey])
            guard values?.isDirectory == true else { continue }
            let created = values?.creationDate ?? now
            if entry.lastPathComponent.hasSuffix(partialSuffix) {
                if now.timeIntervalSince(created) > partialMaxAge { discard(entry, fileManager: fileManager) }
            } else {
                finished.append((entry, created))
            }
        }
        return finished.sorted { $0.1 < $1.1 }.map(\.0)
    }

    static func readManifest(in batch: URL) -> ShareInboxManifest? {
        guard let data = try? Data(contentsOf: batch.appendingPathComponent(manifestName)) else { return nil }
        return try? JSONDecoder().decode(ShareInboxManifest.self, from: data)
    }

    /// The file of `item` inside `batch`; nil when the name tries to leave the directory.
    static func fileURL(of item: ShareInboxItem, in batch: URL) -> URL? {
        let name = item.file
        guard !name.isEmpty, !name.contains("/"), name != ".", name != ".." else { return nil }
        return batch.appendingPathComponent(name, isDirectory: false)
    }

    /// Everything the inbox holds, and the context (phone reset).
    static func removeAll(fileManager: FileManager = .default) {
        if let inbox = inboxDirectory(fileManager) { try? fileManager.removeItem(at: inbox) }
        if let context = contextURL(fileManager) { try? fileManager.removeItem(at: context) }
    }
}
