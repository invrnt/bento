import BentoDesign
import Foundation
import ImageIO
import LocalAuthentication
import Observation
import UIKit
import UniformTypeIdentifiers

/// One thing that arrived in the share sheet, already copied into the batch directory (or not readable).
struct ShareEntry: Identifiable, Hashable, Sendable {
    let id: Int
    let name: String
    let mimeType: String
    let sizeBytes: Int?
    /// The file inside the batch directory; nil when the other app did not hand it over.
    let file: String?
    /// Text or a link shared alone, saved as a `.txt` note (Android's share sheet does the same).
    var isNote = false

    var readable: Bool { file != nil }
    var isImage: Bool { mimeType.hasPrefix("image/") }
    var isMedia: Bool { isImage || mimeType.hasPrefix("video/") }
}

/// Where the batch goes: the engine's own placement (photos and videos in Fotos by date, other files at the root of
/// Archivos) or one of the recent folders the app published.
enum ShareDestination: Hashable, Sendable {
    case automatic
    case folder(ShareInboxFolder)
}

/// The share sheet ("Guardar en Bento", Android's `ShareViewModel` without the engine): reads what the other app
/// shared, copies it into the App Group inbox while the sheet is open, lets the person pick the destination and
/// commits the batch for the app to import. The app lock is honored: with it on, nothing is read or shown before the
/// phone's owner confirms.
@MainActor
@Observable
final class ShareExtensionModel {
    enum Phase: Equatable {
        case loading, locked, unavailable, nothing, ready, saving, failed, saved
    }

    static let maxThumbnails = 8

    private(set) var phase: Phase = .loading
    private(set) var entries: [ShareEntry] = []
    private(set) var thumbnails: [Int: UIImage] = [:]
    let context: ShareInboxContext
    var destination: ShareDestination = .automatic

    @ObservationIgnored var onFinish: (Bool) -> Void = { _ in }
    @ObservationIgnored private let items: [NSExtensionItem]
    @ObservationIgnored private let batchID = UUID().uuidString.lowercased()
    @ObservationIgnored private var batch: URL?
    @ObservationIgnored private var work: Task<Void, Never>?
    @ObservationIgnored private var finished = false

    init(items: [NSExtensionItem], context: ShareInboxContext? = ShareInbox.readContext()) {
        self.items = items
        self.context = context ?? ShareInboxContext(spaceID: ShareInboxContext.personalSpaceID, spaceName: nil,
                                                    folders: [], locked: false, updatedAt: .distantPast)
    }

    // MARK: State

    var readable: [ShareEntry] { entries.filter(\.readable) }
    var unreadable: [ShareEntry] { entries.filter { !$0.readable } }
    var note: ShareEntry? { entries.first(where: \.isNote) }
    var totalBytes: Int { readable.reduce(0) { $0 + ($1.sizeBytes ?? 0) } }

    /// Only photos and videos: without a folder they go to Fotos by the date they were taken.
    var allMedia: Bool { !readable.isEmpty && readable.allSatisfy(\.isMedia) }

    var spaceName: String {
        context.spaceName?.trimmingCharacters(in: .whitespaces).nonEmptyShare
            ?? String(localized: "Espacio sin nombre")
    }

    // MARK: Lifecycle

    func start() {
        guard work == nil else { return }
        work = Task { await run() }
    }

    /// "Desbloquear" after the owner check was cancelled.
    func retryUnlock() {
        guard phase == .locked else { return }
        phase = .loading
        work = Task { await run() }
    }

    func cancel() {
        guard !finished else { return }
        finished = true
        work?.cancel()
        if let batch { ShareInbox.discard(batch) }
        batch = nil
        onFinish(false)
    }

    /// "Guardar en Bento": the batch becomes visible to the app, which imports it the next time it is open.
    func save() {
        guard phase == .ready || phase == .failed, let batch else { return }
        phase = .saving
        let shared = entries.compactMap { entry in
            entry.file.map {
                ShareInboxItem(file: $0, displayName: entry.name, mimeType: entry.mimeType, sizeBytes: entry.sizeBytes)
            }
        }
        var folderID: String?
        var folderName: String?
        if case let .folder(folder) = destination {
            folderID = folder.id
            folderName = folder.name
        }
        let manifest = ShareInboxManifest(id: batchID, createdAt: Date(), folderID: folderID, folderName: folderName,
                                          spaceID: context.spaceID, items: shared)
        do {
            try ShareInbox.commit(manifest, from: batch)
        } catch {
            BentoHaptics.perform(.reject)
            withBentoAnimation(.settle) { phase = .failed }
            return
        }
        self.batch = nil
        finished = true
        BentoHaptics.perform(.confirm)
        withBentoAnimation(.settle) { phase = .saved }
        Task {
            try? await Task.sleep(for: .milliseconds(1_400))
            onFinish(true)
        }
    }

    private func run() async {
        if context.locked {
            guard await Self.confirmOwner() else {
                phase = .locked
                return
            }
        }
        await load()
    }

    /// The app lock's check (Face ID, Touch ID or the passcode). A phone without any of them cannot have the lock on.
    private static func confirmOwner() async -> Bool {
        let context = LAContext()
        context.localizedCancelTitle = String(localized: "Cancelar")
        var error: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &error) else { return true }
        do {
            return try await context.evaluatePolicy(
                .deviceOwnerAuthentication,
                localizedReason: String(localized: "Desbloquea Bento para guardar lo que compartiste.")
            )
        } catch {
            return false
        }
    }

    // MARK: Loading

    private func load() async {
        guard let directory = try? ShareInbox.makeBatchDirectory(id: batchID) else {
            phase = .unavailable
            return
        }
        batch = directory
        var loaded: [ShareEntry] = []
        var texts: [String] = []
        var subject: String?
        for item in items {
            if subject == nil { subject = item.attributedTitle?.string.trimmingCharacters(in: .whitespaces).nonEmptyShare }
            let providers = item.attachments ?? []
            if providers.isEmpty, let text = item.attributedContentText?.string { texts.append(text) }
            for provider in providers {
                guard !Task.isCancelled else { return }
                let index = loaded.count
                switch ShareProviderKind.classify(provider.registeredTypeIdentifiers) {
                case let .file(type):
                    loaded.append(await copyFile(provider, type: type, index: index, into: directory))
                case .fileURL:
                    loaded.append(await copyFileURL(provider, index: index, into: directory))
                case .url:
                    if let text = await loadText(provider, type: UTType.url.identifier) { texts.append(text) }
                case .text:
                    if let text = await loadText(provider, type: UTType.plainText.identifier) { texts.append(text) }
                case .unsupported:
                    break
                }
            }
        }
        guard !Task.isCancelled, !finished else { return }
        // Text or a link shared alone becomes a note; next to files it is left out, as on Android.
        if loaded.isEmpty, let text = ShareNotes.text(texts),
           let note = writeNote(text, subject: subject, index: 0, into: directory) {
            loaded.append(note)
        }
        entries = loaded
        if loaded.contains(where: \.readable) {
            withBentoAnimation(.settle) { phase = .ready }
            await loadThumbnails(in: directory)
        } else {
            ShareInbox.discard(directory)
            batch = nil
            withBentoAnimation(.settle) { phase = .nothing }
        }
    }

    private func copyFile(_ provider: NSItemProvider, type: String, index: Int, into directory: URL) async
        -> ShareEntry {
        let suggested = provider.suggestedName
        return await withCheckedContinuation { continuation in
            _ = provider.loadFileRepresentation(forTypeIdentifier: type) { @Sendable url, _ in
                // The file only exists until this handler returns: copy it now.
                continuation.resume(returning: ShareFiles.copy(url, type: type, suggestedName: suggested,
                                                               index: index, into: directory))
            }
        }
    }

    /// Files shared as a URL only (some document providers): read through the security scope.
    private func copyFileURL(_ provider: NSItemProvider, index: Int, into directory: URL) async -> ShareEntry {
        let suggested = provider.suggestedName
        return await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { @Sendable item, _ in
                var url: URL?
                if let value = item as? URL {
                    url = value
                } else if let data = item as? Data {
                    url = URL(dataRepresentation: data, relativeTo: nil)
                }
                let scoped = url?.startAccessingSecurityScopedResource() ?? false
                defer { if scoped { url?.stopAccessingSecurityScopedResource() } }
                let type = url.flatMap { UTType(filenameExtension: $0.pathExtension) }?.identifier
                    ?? UTType.data.identifier
                continuation.resume(returning: ShareFiles.copy(url, type: type, suggestedName: suggested,
                                                               index: index, into: directory))
            }
        }
    }

    private func loadText(_ provider: NSItemProvider, type: String) async -> String? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: type, options: nil) { @Sendable item, _ in
                var text: String?
                if let url = item as? URL {
                    text = url.isFileURL ? nil : url.absoluteString
                } else if let string = item as? String {
                    text = string
                } else if let attributed = item as? NSAttributedString {
                    text = attributed.string
                } else if let data = item as? Data {
                    text = String(data: data, encoding: .utf8)
                }
                continuation.resume(returning: text)
            }
        }
    }

    private func writeNote(_ text: String, subject: String?, index: Int, into directory: URL) -> ShareEntry? {
        let name = ShareNotes.name(subject ?? text, fallback: String(localized: "Nota"))
        let file = "\(index).txt"
        let data = Data(text.utf8)
        do {
            try data.write(to: directory.appendingPathComponent(file, isDirectory: false))
        } catch {
            return nil
        }
        return ShareEntry(id: index, name: name, mimeType: "text/plain", sizeBytes: data.count, file: file,
                          isNote: true)
    }

    /// Small thumbnails of the first images, decoded off the main thread with ImageIO (never the full image).
    private func loadThumbnails(in directory: URL) async {
        for entry in entries.prefix(Self.maxThumbnails) where entry.isImage {
            guard let file = entry.file, !Task.isCancelled else { continue }
            let url = directory.appendingPathComponent(file, isDirectory: false)
            let image = await Task.detached(priority: .utility) { ShareFiles.thumbnail(url) }.value
            if let image { thumbnails[entry.id] = image }
        }
    }
}

// MARK: - Pure helpers

/// How one attachment is read, from the types its provider registered (most faithful first).
enum ShareProviderKind: Equatable, Sendable {
    /// A file representation of this type (photos, videos, PDFs, any document).
    case file(String)
    /// Only a `file://` URL.
    case fileURL
    /// A web link (saved as a note when shared alone).
    case url
    /// Plain text (saved as a note when shared alone).
    case text
    case unsupported

    static func classify(_ identifiers: [String]) -> ShareProviderKind {
        let types = identifiers.compactMap { UTType($0) }
        let hasFileURL = types.contains { $0.conforms(to: .fileURL) }
        if let media = types.first(where: { $0.conforms(to: .movie) }) ?? types.first(where: { $0.conforms(to: .image) }) {
            return .file(media.identifier)
        }
        // Text counts as a file only when it is one (a .txt from Files); typed text becomes a note.
        if let data = types.first(where: { type in
            type.conforms(to: .data) && !type.conforms(to: .url) && (hasFileURL || !type.conforms(to: .text))
        }) {
            return .file(data.identifier)
        }
        if hasFileURL { return .fileURL }
        if types.contains(where: { $0.conforms(to: .url) }) { return .url }
        if types.contains(where: { $0.conforms(to: .text) }) { return .text }
        return .unsupported
    }
}

/// Untrusted names from other apps, cleaned before they are shown (the app and the engine sanitize them again).
enum ShareNames {
    static let maxLength = 200

    static func clean(_ raw: String) -> String {
        let scalars = raw.precomposedStringWithCanonicalMapping.unicodeScalars.filter { scalar in
            let value = scalar.value
            if CharacterSet.controlCharacters.contains(scalar) { return false }
            if (0x200B...0x200F).contains(value) || (0x202A...0x202E).contains(value)
                || (0x2066...0x2069).contains(value) || value == 0xFEFF {
                return false
            }
            return true
        }
        var name = String(String.UnicodeScalarView(scalars)).trimmingCharacters(in: .whitespaces)
        while name.hasPrefix(".") { name.removeFirst() }
        while name.hasSuffix(".") { name.removeLast() }
        return String(name.prefix(maxLength)).trimmingCharacters(in: .whitespaces)
    }

    static func lastComponent(_ raw: String) -> String {
        raw.replacingOccurrences(of: "\\", with: "/").split(separator: "/").last.map(String.init) ?? ""
    }

    /// The shared name, with the extension of the file or its type when the other app left it out.
    static func display(_ suggested: String?, source: URL?, type: UTType?) -> String {
        var name = clean(lastComponent(suggested ?? ""))
        if name.isEmpty { name = clean(lastComponent(source?.lastPathComponent ?? "")) }
        if name.isEmpty { name = "archivo" }
        if (name as NSString).pathExtension.isEmpty,
           let ext = safeExtension(source?.pathExtension) ?? safeExtension(type?.preferredFilenameExtension) {
            name += "." + ext
        }
        return name
    }

    static func mimeType(name: String, type: UTType?) -> String {
        if let mime = type?.preferredMIMEType { return mime }
        let ext = (name as NSString).pathExtension
        return UTType(filenameExtension: ext)?.preferredMIMEType ?? "application/octet-stream"
    }

    /// Letters and digits only, at most 10: the batch files are named `<index>.<ext>`.
    static func safeExtension(_ raw: String?) -> String? {
        guard let raw else { return nil }
        let ext = raw.lowercased().filter { $0.isASCII && ($0.isLetter || $0.isNumber) }
        return ext.isEmpty ? nil : String(ext.prefix(10))
    }
}

/// Notes from shared text (Android's `DisplayNames.note`).
enum ShareNotes {
    private static let stemLength = 60

    /// The distinct pieces of text, in order (a link that is also in the text appears once).
    static func text(_ parts: [String]) -> String? {
        var kept: [String] = []
        for part in parts {
            let value = part.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !value.isEmpty, !kept.contains(where: { $0.contains(value) }) else { continue }
            kept.removeAll { value.contains($0) }
            kept.append(value)
        }
        return kept.isEmpty ? nil : kept.joined(separator: "\n")
    }

    /// "Lista de compras.txt": the first line without its scheme, at most 60 characters.
    static func name(_ text: String, fallback: String) -> String {
        let first = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty } ?? ""
        var stem = first.replacingOccurrences(of: "^https?://", with: "",
                                              options: [.regularExpression, .caseInsensitive])
        stem = stem.replacingOccurrences(of: "/", with: " ").replacingOccurrences(of: "\\", with: " ")
        stem = String(stem.prefix(stemLength)).trimmingCharacters(in: .whitespaces)
        if stem.lowercased().hasSuffix(".txt") { stem = String(stem.dropLast(4)).trimmingCharacters(in: .whitespaces) }
        let clean = ShareNames.clean(stem)
        return (clean.isEmpty ? fallback : clean) + ".txt"
    }
}

/// File work that runs in the providers' callbacks, off the main actor.
enum ShareFiles {
    static func copy(_ source: URL?, type: String, suggestedName: String?, index: Int, into directory: URL)
        -> ShareEntry {
        let utType = UTType(type)
        let name = ShareNames.display(suggestedName, source: source, type: utType)
        let mime = ShareNames.mimeType(name: name, type: utType)
        guard let source else {
            return ShareEntry(id: index, name: name, mimeType: mime, sizeBytes: nil, file: nil)
        }
        let ext = ShareNames.safeExtension((name as NSString).pathExtension) ?? "bin"
        let file = "\(index).\(ext)"
        let target = directory.appendingPathComponent(file, isDirectory: false)
        do {
            try FileManager.default.copyItem(at: source, to: target)
        } catch {
            return ShareEntry(id: index, name: name, mimeType: mime, sizeBytes: nil, file: nil)
        }
        let size = (try? target.resourceValues(forKeys: [.fileSizeKey]))?.fileSize
        return ShareEntry(id: index, name: name, mimeType: mime, sizeBytes: size, file: file)
    }

    static func thumbnail(_ url: URL, maxPixels: Int = 216) -> UIImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary)
        else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixels,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        return UIImage(cgImage: image)
    }
}

extension String {
    /// Nil when empty (named for the extension so it never clashes with app helpers).
    var nonEmptyShare: String? { isEmpty ? nil : self }
}
