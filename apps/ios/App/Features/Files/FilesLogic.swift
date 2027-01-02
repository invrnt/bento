import BentoAPI
import BentoDesign
import Foundation
import SwiftUI

// Pure rules of Archivos, Buscar and the Papelera (Android's FileFormat.kt, FilesSort.kt, DisplayNames.kt, SafeNames.kt
// and the badges of FilesComponents.kt). No view code and no IO here.

// MARK: - Sort

/// Sort fields of a folder (product/android.md §4.5): Nombre, Fecha de modificación, Tamaño, Tipo.
enum SortField: String, Codable, CaseIterable, Hashable, Sendable {
    case name, modified, size, type

    var title: LocalizedStringKey {
        switch self {
        case .name: "Nombre"
        case .modified: "Fecha de modificación"
        case .size: "Tamaño"
        case .type: "Tipo"
        }
    }

    /// For "Ordenado por …" (lowercase first letter in Spanish, as Android).
    var inlineTitle: String {
        switch self {
        case .name: String(localized: "nombre")
        case .modified: String(localized: "fecha de modificación")
        case .size: String(localized: "tamaño")
        case .type: String(localized: "tipo")
        }
    }
}

/// Remembered per folder; folders always come first, as the engine lists them.
struct FolderSort: Codable, Hashable, Sendable {
    var field: SortField = .name
    var descending = false

    /// `sort` of `GET /api/drive/items`.
    var wireSort: DriveSort {
        switch field {
        case .name: .name
        case .modified: .modified
        case .size: .size
        case .type: .kind
        }
    }

    /// `order` of `GET /api/drive/items`.
    var wireOrder: BentoAPI.SortOrder { descending ? .desc : .asc }

    /// Sorts what is on screen the way the engine would (folders by item count for size, by name for type).
    func apply(_ items: [DriveItemResponse]) -> [DriveItemResponse] {
        let folders = items.filter { $0.folder != nil || $0.asset == nil }
        let files = items.filter { $0.asset != nil && $0.folder == nil }
        return folders.sorted(by: folderLess) + files.sorted(by: fileLess)
    }

    private func byName(_ a: DriveItemResponse, _ b: DriveItemResponse) -> ComparisonResult {
        a.name.compare(b.name, options: [.caseInsensitive, .numeric], range: nil, locale: .current)
    }

    private func tieBreak(_ a: DriveItemResponse, _ b: DriveItemResponse) -> Bool {
        let names = byName(a, b)
        return names == .orderedSame ? a.id < b.id : names == .orderedAscending
    }

    private func folderLess(_ a: DriveItemResponse, _ b: DriveItemResponse) -> Bool {
        switch field {
        case .size:
            let (left, right) = (a.itemCount ?? 0, b.itemCount ?? 0)
            if left != right { return descending ? left > right : left < right }
            return tieBreak(a, b)
        case .type:
            return tieBreak(a, b)
        case .name, .modified:
            return fileLess(a, b)
        }
    }

    private func fileLess(_ a: DriveItemResponse, _ b: DriveItemResponse) -> Bool {
        let order: ComparisonResult
        switch field {
        case .name:
            order = byName(a, b)
        case .modified:
            order = compare(FileDates.epoch(a.updatedAt), FileDates.epoch(b.updatedAt))
        case .size:
            order = compare(a.asset?.sizeBytes ?? 0, b.asset?.sizeBytes ?? 0)
        case .type:
            order = FileKinds.typeKey(a).compare(FileKinds.typeKey(b))
        }
        if order == .orderedSame { return tieBreak(a, b) }
        return descending ? order == .orderedDescending : order == .orderedAscending
    }

    private func compare<T: Comparable>(_ a: T, _ b: T) -> ComparisonResult {
        a < b ? .orderedAscending : a > b ? .orderedDescending : .orderedSame
    }
}

enum FilesLayout: String, Codable, Hashable, Sendable {
    case list, grid
}

// MARK: - Kinds

/// How Archivos, Buscar and the previews open a file.
enum OpenKind: Sendable, Hashable {
    case folder, image, video, pdf, text, audio, other

    /// Openers that read the original (the viewer works from thumbnails and previews).
    var needsOriginal: Bool { [.pdf, .text, .other, .audio].contains(self) }
}

enum FileKinds {
    static let textExtensions: Set<String> = [
        "txt", "md", "markdown", "csv", "tsv", "json", "xml", "yaml", "yml", "toml", "ini", "log",
        "kt", "kts", "java", "py", "js", "ts", "tsx", "jsx", "html", "css", "sh", "c", "h", "cpp",
        "rs", "go", "rb", "swift", "sql", "gradle", "properties",
    ]
    static let sheetExtensions: Set<String> = ["xls", "xlsx", "ods", "numbers", "csv", "tsv"]
    static let slideExtensions: Set<String> = ["ppt", "pptx", "odp", "key"]
    static let docExtensions: Set<String> = ["doc", "docx", "odt", "rtf", "pages"]
    static let archiveExtensions: Set<String> = ["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz"]
    static let imageExtensions: Set<String> = ["jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "dng", "bmp"]
    static let videoExtensions: Set<String> = ["mp4", "mov", "m4v", "mkv", "webm", "3gp", "avi"]
    static let audioExtensions: Set<String> = ["mp3", "m4a", "aac", "ogg", "opus", "wav", "flac", "amr"]

    static func fileExtension(_ name: String) -> String {
        guard let dot = name.lastIndex(of: "."), dot != name.startIndex else { return "" }
        return String(name[name.index(after: dot)...]).lowercased()
    }

    static func openKind(mime: String?, name: String) -> OpenKind {
        let type = (mime ?? "").lowercased()
        let ext = fileExtension(name)
        if type.hasPrefix("image/") { return .image }
        if type.hasPrefix("video/") { return .video }
        if type == "application/pdf" || ext == "pdf" { return .pdf }
        if type.hasPrefix("audio/") { return .audio }
        // No (or a generic) MIME type: the extension decides (search hits carry only a title).
        if type.isEmpty || type == "application/octet-stream" { return byExtension(ext) }
        if type.hasPrefix("text/") || textExtensions.contains(ext) || type == "application/json"
            || type == "application/xml" {
            return .text
        }
        return .other
    }

    private static func byExtension(_ ext: String) -> OpenKind {
        if imageExtensions.contains(ext) { return .image }
        if videoExtensions.contains(ext) { return .video }
        if audioExtensions.contains(ext) { return .audio }
        if textExtensions.contains(ext) { return .text }
        return .other
    }

    static func openKind(_ asset: AssetResponse) -> OpenKind {
        openKind(mime: asset.mimeType, name: asset.filename)
    }

    /// Tile color and icon (design-system `kind-*`).
    static func fileKind(mime: String?, name: String) -> BentoFileKind {
        let ext = fileExtension(name)
        switch openKind(mime: mime, name: name) {
        case .folder: return .folder
        case .image: return .image
        case .video: return .video
        case .pdf: return .pdf
        case .audio: return .audio
        case .text, .other:
            if sheetExtensions.contains(ext) { return .sheet }
            if slideExtensions.contains(ext) { return .slides }
            if docExtensions.contains(ext) { return .doc }
            if archiveExtensions.contains(ext) { return .archive }
            return .text
        }
    }

    static func fileKind(_ item: DriveItemResponse) -> BentoFileKind {
        item.asset.map { fileKind(mime: $0.mimeType, name: $0.filename) } ?? .folder
    }

    /// Sort key for "Tipo": folders, then by kind and extension.
    static func typeKey(_ item: DriveItemResponse) -> String {
        guard item.folder == nil, item.asset != nil else { return "" }
        let kind = BentoFileKind.allCases.firstIndex(of: fileKind(item)) ?? 0
        return "\(kind < 10 ? "0" : "")\(kind):\(fileExtension(item.name))"
    }

    /// Images and videos have thumbnails worth showing in rows and tiles.
    static func hasThumbnail(_ asset: AssetResponse) -> Bool {
        if asset.thumbnailUrl != nil || asset.thumbnailEtag != nil { return true }
        let kind = openKind(asset)
        return kind == .image || kind == .video || kind == .pdf && asset.thumbnailUrl != nil
    }

    /// The MIME type of a file about to be uploaded (the engine sniffs it again).
    static func mimeType(forFileName name: String) -> String {
        let ext = fileExtension(name)
        switch ext {
        case "jpg", "jpeg": return "image/jpeg"
        case "png": return "image/png"
        case "heic": return "image/heic"
        case "heif": return "image/heif"
        case "gif": return "image/gif"
        case "webp": return "image/webp"
        case "mov": return "video/quicktime"
        case "mp4", "m4v": return "video/mp4"
        case "pdf": return "application/pdf"
        case "txt", "md", "log": return "text/plain"
        case "csv": return "text/csv"
        case "json": return "application/json"
        case "zip": return "application/zip"
        case "mp3": return "audio/mpeg"
        case "m4a": return "audio/mp4"
        default: return "application/octet-stream"
        }
    }
}

// MARK: - Dates and sizes

/// API timestamps (RFC 3339) as calm, localized dates.
enum FileDates {
    private static let fractional = Date.ISO8601FormatStyle(includingFractionalSeconds: true)
    private static let plain = Date.ISO8601FormatStyle()

    static func parse(_ iso: String?) -> Date? {
        guard let iso, !iso.isEmpty else { return nil }
        if let date = try? fractional.parse(iso) { return date }
        if let date = try? plain.parse(iso) { return date }
        // A naive timestamp ("2026-01-02T10:00:00") or a bare day: read it as UTC.
        let trimmed = iso.count >= 19 ? String(iso.prefix(19)) + "Z" : iso + "T00:00:00Z"
        return try? plain.parse(trimmed)
    }

    static func epoch(_ iso: String?) -> TimeInterval {
        parse(iso)?.timeIntervalSince1970 ?? 0
    }

    /// "3 mar 2026".
    static func medium(_ iso: String?) -> String? {
        parse(iso)?.formatted(date: .abbreviated, time: .omitted)
    }

    /// "3 mar 2026, 10:41".
    static func mediumWithTime(_ iso: String?) -> String? {
        parse(iso)?.formatted(date: .abbreviated, time: .shortened)
    }
}

enum FileSizes {
    static func format(_ bytes: Int) -> String {
        Int64(bytes).formatted(.byteCount(style: .file))
    }
}

/// The supporting line of a Drive row: "2,4 MB · 3 mar 2026" or "12 elementos · 3 mar 2026".
enum FileSupporting {
    static func line(_ item: DriveItemResponse) -> String {
        let first: String
        if let asset = item.asset {
            first = FileSizes.format(asset.sizeBytes)
        } else if let count = item.itemCount {
            first = String(localized: "\(count) elementos")
        } else {
            first = String(localized: "Carpeta")
        }
        guard let date = FileDates.medium(item.updatedAt) else { return first }
        return "\(first) · \(date)"
    }
}

// MARK: - Names

/// Names from other apps (document picker, Photos, scans) are untrusted. Cleaned with the engine's upload rules before
/// they reach it: no path components, no control or bidi-override characters, no leading/trailing dots or spaces,
/// Windows reserved stems prefixed, at most 255 characters (extension kept). The engine sanitizes again.
enum SafeNames {
    static let maxLength = 255
    private static let reserved: Set<String> = Set(["CON", "PRN", "AUX", "NUL"]
        + (1...9).flatMap { ["COM\($0)", "LPT\($0)"] })

    static func file(_ raw: String?, fallback: String = "archivo") -> String {
        let normalized = (raw ?? "").replacingOccurrences(of: "\\", with: "/")
        let last = normalized.split(separator: "/", omittingEmptySubsequences: false).last.map(String.init) ?? ""
        return clean(last, fallback: fallback)
    }

    /// One folder segment of a Drive path: a `/` inside a name never creates a level.
    static func folder(_ raw: String?, fallback: String = "carpeta") -> String {
        clean((raw ?? "").replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "\\", with: "_"),
              fallback: fallback)
    }

    static func clean(_ value: String, fallback: String) -> String {
        let scalars = value.precomposedStringWithCanonicalMapping.unicodeScalars.filter { scalar in
            let v = scalar.value
            if CharacterSet.controlCharacters.contains(scalar) { return false }
            if (0x200B...0x200F).contains(v) || (0x202A...0x202E).contains(v) || (0x2066...0x2069).contains(v)
                || v == 0xFEFF {
                return false
            }
            return true
        }
        var name = String(String.UnicodeScalarView(scalars))
        name = name.trimmingCharacters(in: .whitespaces)
        while name.hasPrefix(".") { name.removeFirst() }
        while name.hasSuffix(".") { name.removeLast() }
        name = name.trimmingCharacters(in: .whitespaces)
        if name.isEmpty || name == ".." { name = fallback }
        let stem = name.split(separator: ".", maxSplits: 1).first.map(String.init) ?? name
        if reserved.contains(stem.uppercased()) { name = "_" + name }
        if name.count > maxLength {
            let ext: String
            if let dot = name.lastIndex(of: "."), dot != name.startIndex,
               name.distance(from: dot, to: name.endIndex) <= 16 {
                ext = String(name[dot...])
            } else {
                ext = ""
            }
            name = String(name.prefix(maxLength - ext.count)) + ext
        }
        return name
    }

    /// "Escaneo 2026-11-24 10.41.pdf" (product/android.md §4.5).
    static func scan(prefix: String, at date: Date, calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: date)
        return String(format: "%@ %04ld-%02ld-%02ld %02ld.%02ld.pdf", prefix, c.year ?? 0, c.month ?? 0, c.day ?? 0,
                      c.hour ?? 0, c.minute ?? 0)
    }
}

// MARK: - Badges

/// Honest state of a file (product/android.md §1.4).
enum ItemBadge: Hashable, Sendable {
    case offline, onDevice, localOnly, uploading, failed

    var label: LocalizedStringKey {
        switch self {
        case .offline: "Disponible sin conexión"
        case .onDevice: "En este teléfono"
        case .localOnly: "Solo en este teléfono"
        case .uploading: "Subiendo a tu nube"
        case .failed: "No se pudo subir; se reintentará"
        }
    }

    var icon: BentoIcon {
        switch self {
        case .offline: .download
        case .onDevice: .thisPhone
        case .localOnly: .thisPhone
        case .uploading: .cloudUpload
        case .failed: .warning
        }
    }

    var tint: Color {
        switch self {
        case .offline, .uploading: BentoColor.accent
        case .onDevice, .localOnly: BentoColor.inkSubtle
        case .failed: BentoColor.warning
        }
    }

    /// Pinned for offline: the engine's `offline_pinned`, or a pin this phone just made.
    static func isPinned(_ asset: AssetResponse, pinned: Set<String>) -> Bool {
        asset.offlinePinned || pinned.contains(asset.id)
    }

    /// The original opens without a connection: pinned, or `locally_available`.
    static func opensOffline(_ asset: AssetResponse, pinned: Set<String>) -> Bool {
        isPinned(asset, pinned: pinned) || asset.locallyAvailable
    }

    static func of(_ item: DriveItemResponse, pinned: Set<String>) -> [ItemBadge] {
        guard let asset = item.asset else { return [] }
        let remote: ItemBadge? = switch asset.remoteState {
        case "local_only": .localOnly
        case "uploading": .uploading
        case "failed": .failed
        default: nil
        }
        let offline = isPinned(asset, pinned: pinned)
        let onDevice = !offline && asset.locallyAvailable && remote == nil
        return [offline ? .offline : nil, onDevice ? .onDevice : nil, remote].compactMap { $0 }
    }
}

// MARK: - Destinations and disclosures

/// A Drive folder used as a destination (move, upload). `id == nil` is the Archivos root of `spaceID`.
struct Destination: Codable, Hashable, Sendable, Identifiable {
    var id: String?
    var name: String
    var spaceID: String = "personal"
}

/// Plaintext notices shown the first time per action type (product/android.md §10).
enum FilesDisclosure: String, Codable, Hashable, Sendable {
    case share, openWith, saveToPhone

    var message: LocalizedStringKey {
        switch self {
        case .share: "Se compartirá una copia sin cifrar."
        case .openWith: "La otra app recibirá una copia sin cifrar."
        case .saveToPhone: "Se guardará una copia sin cifrar en el teléfono, fuera de Bento."
        }
    }
}

// MARK: - Trash

enum TrashDays {
    /// Whole days left before `purgeAt` (0 = today), from `now`.
    static func left(_ purgeAt: String?, now: Date = .now) -> Int? {
        guard let date = FileDates.parse(purgeAt) else { return nil }
        return max(0, Int(date.timeIntervalSince(now) / 86_400))
    }

    static func label(_ purgeAt: String?, now: Date = .now) -> String? {
        guard let days = left(purgeAt, now: now) else { return nil }
        return days == 0 ? String(localized: "Se eliminará hoy") : String(localized: "Se eliminará en \(days) días")
    }
}

extension DriveItemResponse {
    var isFolder: Bool { folder != nil || asset == nil }
}
