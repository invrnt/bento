import BentoAPI
import BentoDesign
import Foundation
import SwiftUI

// Pure search rules shared by the view model and the screen (Android's SearchModel.kt and SearchUiLogic.kt).

/// Type filter and suggestion chip: Fotos, Videos, PDF, Documentos, Hojas de cálculo, Carpetas, Álbumes.
enum SearchKind: String, CaseIterable, Identifiable, Sendable {
    case photos, videos, pdf, documents, sheets, folders, albums

    var id: String { rawValue }

    /// Kinds offered as suggestion chips before typing.
    static let suggested: [SearchKind] = [.photos, .videos, .pdf, .documents, .sheets]

    var type: SearchResultType {
        switch self {
        case .photos: .photo
        case .videos: .video
        case .pdf, .documents, .sheets: .document
        case .folders: .folder
        case .albums: .album
        }
    }

    /// The backend has no PDF or spreadsheet type: those are `document` hits narrowed by extension here.
    var extensions: Set<String> {
        switch self {
        case .pdf: ["pdf"]
        case .sheets: ["xls", "xlsx", "ods", "csv", "tsv", "numbers"]
        default: []
        }
    }

    func accepts(_ item: SearchItemResponse) -> Bool {
        extensions.isEmpty || extensions.contains(FileKinds.fileExtension(item.title))
    }

    var title: LocalizedStringKey {
        switch self {
        case .photos: "Fotos"
        case .videos: "Videos"
        case .pdf: "PDF"
        case .documents: "Documentos"
        case .sheets: "Hojas de cálculo"
        case .folders: "Carpetas"
        case .albums: "Álbumes"
        }
    }

    var icon: BentoIcon {
        switch self {
        case .photos: .image
        case .videos: .video
        case .pdf, .documents: .document
        case .sheets: .sheet
        case .folders: .folder
        case .albums: .albums
        }
    }
}

/// A calendar day without a time zone (`yyyy-MM-dd` on the wire).
struct SearchDay: Hashable, Comparable, Sendable {
    var year: Int
    var month: Int
    var day: Int

    init(year: Int, month: Int, day: Int) {
        self.year = year
        self.month = month
        self.day = day
    }

    init(_ date: Date, calendar: Calendar = .current) {
        let parts = calendar.dateComponents([.year, .month, .day], from: date)
        self.init(year: parts.year ?? 1970, month: parts.month ?? 1, day: parts.day ?? 1)
    }

    var wire: String {
        let y = String(year).leftPadded(4)
        let m = String(month).leftPadded(2)
        let d = String(day).leftPadded(2)
        return "\(y)-\(m)-\(d)"
    }

    func date(calendar: Calendar = .current) -> Date {
        calendar.date(from: DateComponents(year: year, month: month, day: day)) ?? .now
    }

    static func < (a: SearchDay, b: SearchDay) -> Bool {
        (a.year, a.month, a.day) < (b.year, b.month, b.day)
    }

    /// The last day of this day's month.
    func endOfMonth(calendar: Calendar = .current) -> SearchDay {
        let days = calendar.range(of: .day, in: .month, for: date(calendar: calendar))?.count ?? 28
        return SearchDay(year: year, month: month, day: days)
    }
}

private extension String {
    func leftPadded(_ width: Int) -> String {
        count >= width ? self : String(repeating: "0", count: width - count) + self
    }
}

/// Fecha filter: a preset ("Este mes", "El año pasado", a detected year) or a custom range.
enum DateFilter: Hashable, Sendable {
    case thisMonth(today: SearchDay)
    case lastYear(today: SearchDay)
    case year(Int)
    case range(from: SearchDay, to: SearchDay)

    var from: SearchDay {
        switch self {
        case let .thisMonth(today): SearchDay(year: today.year, month: today.month, day: 1)
        case let .lastYear(today): SearchDay(year: today.year - 1, month: 1, day: 1)
        case let .year(year): SearchDay(year: year, month: 1, day: 1)
        case let .range(from, _): from
        }
    }

    var to: SearchDay {
        switch self {
        case let .thisMonth(today): today.endOfMonth()
        case let .lastYear(today): SearchDay(year: today.year - 1, month: 12, day: 31)
        case let .year(year): SearchDay(year: year, month: 12, day: 31)
        case let .range(_, to): to
        }
    }

    var label: String {
        switch self {
        case .thisMonth: String(localized: "Este mes")
        case .lastYear: String(localized: "El año pasado")
        case let .year(year): String(year)
        case let .range(from, to):
            String(localized: "\(from.date().formatted(date: .abbreviated, time: .omitted)) – \(to.date().formatted(date: .abbreviated, time: .omitted))")
        }
    }
}

/// Origen filter: how the library got the file (`api/search-contract.md` `origin`).
enum OriginFilter: String, CaseIterable, Identifiable, Sendable {
    case thisPhone, otherDevices, telegram

    var id: String { rawValue }

    var wire: SearchOrigin {
        switch self {
        case .thisPhone: .device
        case .otherDevices: .peer
        case .telegram: .telegram
        }
    }

    var title: LocalizedStringKey {
        switch self {
        case .thisPhone: "Este teléfono"
        case .otherDevices: "Otros dispositivos"
        case .telegram: "Telegram"
        }
    }

    var icon: BentoIcon {
        switch self {
        case .thisPhone: .thisPhone
        case .otherDevices: .devices
        case .telegram: .telegram
        }
    }
}

/// Dispositivo filter: the device that added the item. `name` is nil when the device has none.
struct SearchDevice: Hashable, Identifiable, Sendable {
    var id: String
    var name: String?

    var label: String { name ?? String(localized: "Dispositivo sin nombre") }

    /// `facet` (the search response) first, then `known`; one row per id, keeping a name when either has one.
    static func merge(_ facet: [SearchDevice], _ known: [SearchDevice]) -> [SearchDevice] {
        var order: [String] = []
        var byID: [String: SearchDevice] = [:]
        for device in facet + known {
            if let previous = byID[device.id] {
                if previous.name == nil { byID[device.id] = SearchDevice(id: device.id, name: device.name) }
            } else {
                order.append(device.id)
                byID[device.id] = device
            }
        }
        return order.compactMap { byID[$0] }
    }

    /// The active filter stays pickable even when the latest facet no longer lists it.
    static func rows(_ devices: [SearchDevice], selected: SearchDevice?) -> [SearchDevice] {
        guard let selected, !devices.contains(where: { $0.id == selected.id }) else { return devices }
        return [selected] + devices
    }
}

struct SearchFilters: Hashable, Sendable {
    var kind: SearchKind?
    var date: DateFilter?
    /// Carpeta filter, or the scope the search was opened from ("Buscar en esta carpeta").
    var folder: Destination?
    var origin: OriginFilter?
    var device: SearchDevice?

    var active: Bool { kind != nil || date != nil || folder != nil || origin != nil || device != nil }
    var count: Int { [kind != nil, date != nil, folder != nil, origin != nil, device != nil].filter { $0 }.count }
}

/// Result groups in display order: photos as a strip, then rows.
enum ResultGroup: Int, CaseIterable, Comparable, Sendable {
    case photos, folders, files, documents

    static func < (a: ResultGroup, b: ResultGroup) -> Bool { a.rawValue < b.rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .photos: "Fotos y videos"
        case .folders: "Carpetas y álbumes"
        case .files: "Archivos"
        case .documents: "Documentos"
        }
    }

    static func of(_ item: SearchItemResponse) -> ResultGroup {
        switch item.type {
        case "photo", "video": .photos
        case "folder", "album": .folders
        case "document", "pdf_page": .documents
        // OCR blocks of PDF pages say "Pagina N"; blocks of images say "OCR".
        case "ocr_block": SearchText.isPage(item) ? .documents : .files
        default: .files
        }
    }

    /// `items` grouped, groups in display order, hits in the engine's order.
    static func grouped(_ items: [SearchItemResponse]) -> [ResultSection] {
        var buckets: [ResultGroup: [SearchItemResponse]] = [:]
        for item in items { buckets[of(item), default: []].append(item) }
        return allCases.compactMap { group in buckets[group].map { ResultSection(group: group, items: $0) } }
    }
}

struct ResultSection: Identifiable {
    var group: ResultGroup
    var items: [SearchItemResponse]
    var id: ResultGroup { group }
}

/// Why a hit matched (`match_reasons`), strongest first.
enum MatchReason: Hashable, Sendable {
    case imageText, name, folder, documentType, date, captureDate, album, documentText, details, recent, meaning, generic

    private static let codes: [String: MatchReason] = [
        "ocr_text": .imageText, "filename": .name, "folder_name": .folder, "album": .album, "semantic": .meaning,
        "metadata": .details, "document_type": .documentType, "exif_date": .captureDate, "date": .date,
        "indexed_text": .documentText, "recent": .recent,
    ]

    /// Older answers only carry the Spanish `reason` sentence; its known labels are still mapped.
    private static let labels: [(String, MatchReason)] = [
        ("ocr", .imageText), ("nombre de archivo", .name), ("nombre de carpeta", .folder),
        ("tipo de documento", .documentType), ("fecha", .date), ("album", .album), ("texto indexado", .documentText),
        ("metadata", .details), ("actividad reciente", .recent), ("busqueda semantica", .meaning),
    ]

    /// The hit's reasons: its codes when present (unknown codes are skipped), else the parsed sentence.
    static func of(_ item: SearchItemResponse) -> [MatchReason] {
        if item.matchReasons.isEmpty { return parse(item.reason) }
        var found: [MatchReason] = []
        for code in item.matchReasons {
            if let reason = codes[code], !found.contains(reason) { found.append(reason) }
        }
        return visible(found)
    }

    static func parse(_ reason: String) -> [MatchReason] {
        let text = SearchText.fold(reason)
        return visible(labels.filter { text.contains($0.0) }.map(\.1))
    }

    /// A hit found only by meaning reads "Contenido relacionado"; next to a stronger reason it adds nothing.
    private static func visible(_ found: [MatchReason]) -> [MatchReason] {
        let kept = found.filter { !($0 == .meaning && found.count > 1) }
        return kept.isEmpty ? [.generic] : kept
    }

    /// The copy of this reason for `item`, quoting `query` where the reason is matched text.
    func copy(for item: SearchItemResponse, query: String) -> String {
        let quoted = query.trimmingCharacters(in: .whitespacesAndNewlines)
        switch self {
        case .imageText:
            if let page = SearchText.pageOf(item) { return String(localized: "Texto en la página \(page): «\(quoted)»") }
            let image = FileKinds.openKind(mime: item.mimeType, name: item.title) == .image || item.type == "ocr_block"
            return image ? String(localized: "Texto en la imagen: «\(quoted)»")
                : String(localized: "Texto del documento: «\(quoted)»")
        case .documentText:
            if let page = SearchText.pageOf(item) { return String(localized: "Texto en la página \(page): «\(quoted)»") }
            return String(localized: "Texto del documento: «\(quoted)»")
        case .name: return String(localized: "Nombre")
        case .folder: return String(localized: "Nombre de la carpeta")
        case .documentType: return String(localized: "Tipo de documento")
        case .date: return String(localized: "Fecha")
        case .captureDate: return String(localized: "Fecha de la foto")
        case .album: return String(localized: "Álbum")
        case .details: return String(localized: "Detalles del archivo")
        case .recent: return String(localized: "Lo usaste hace poco")
        case .meaning: return String(localized: "Contenido relacionado")
        case .generic: return String(localized: "Coincide con tu búsqueda")
        }
    }
}

/// A snippet of matched text with its highlight ranges (character offsets, clamped to the text).
struct SearchSnippet: Hashable, Sendable {
    var text: String
    var ranges: [Range<Int>]
    var source: String
}

enum SearchText {
    /// Accent and case insensitive form used to compare text ("Página" → "pagina").
    static func fold(_ value: String) -> String {
        value.folding(options: [.diacriticInsensitive, .caseInsensitive], locale: Locale(identifier: "es"))
            .lowercased()
    }

    static func isPage(_ item: SearchItemResponse) -> Bool {
        item.type == "pdf_page" || fold(item.subtitle ?? "").hasPrefix("pagina")
    }

    /// Page number of a PDF hit ("Pagina 3" → 3), if any.
    static func pageOf(_ item: SearchItemResponse) -> Int? {
        guard isPage(item) else { return nil }
        let digits = (item.subtitle ?? "").filter(\.isNumber)
        return Int(digits)
    }

    /// The backend's snippet, or nil when nothing textual matched. A snippet of the file name repeats the title.
    static func snippet(_ item: SearchItemResponse) -> SearchSnippet? {
        guard let snippet = item.snippet, snippet.source != "filename",
              !snippet.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        let length = snippet.text.utf16.count
        let ranges = snippet.highlights.compactMap { pair -> Range<Int>? in
            guard pair.count >= 2 else { return nil }
            let start = min(max(pair[0], 0), length)
            let end = min(max(pair[1], 0), length)
            return end > start ? start..<end : nil
        }.sorted { $0.lowerBound < $1.lowerBound }
        return SearchSnippet(text: snippet.text, ranges: ranges, source: snippet.source)
    }

    /// Character ranges (UTF-16 offsets) of `text` that match any token of `query`, merged.
    static func highlights(_ text: String, query: String) -> [Range<Int>] {
        let tokens = query.split(whereSeparator: \.isWhitespace).map { fold(String($0)) }.filter { $0.count >= 2 }
        guard !tokens.isEmpty else { return [] }
        // Fold per UTF-16 unit so offsets stay aligned with the original text.
        let units = Array(text.utf16)
        let folded = units.map { unit -> UInt16 in
            guard let scalar = Unicode.Scalar(unit) else { return unit }
            return fold(String(Character(scalar))).utf16.first ?? unit
        }
        var ranges: [Range<Int>] = []
        for token in tokens {
            let needle = Array(token.utf16)
            guard !needle.isEmpty, needle.count <= folded.count else { continue }
            var index = 0
            while index + needle.count <= folded.count {
                if Array(folded[index..<index + needle.count]) == needle {
                    ranges.append(index..<index + needle.count)
                }
                index += 1
            }
        }
        var merged: [Range<Int>] = []
        for range in ranges.sorted(by: { $0.lowerBound < $1.lowerBound }) {
            if let last = merged.last, range.lowerBound <= last.upperBound {
                merged[merged.count - 1] = last.lowerBound..<max(last.upperBound, range.upperBound)
            } else {
                merged.append(range)
            }
        }
        return merged
    }

    /// `text` with `ranges` in bold ink, the rest as is.
    static func attributed(_ text: String, ranges: [Range<Int>]) -> AttributedString {
        var out = AttributedString(text)
        let utf16 = text.utf16
        for range in ranges {
            guard let lower = utf16.index(utf16.startIndex, offsetBy: range.lowerBound, limitedBy: utf16.endIndex),
                  let upper = utf16.index(utf16.startIndex, offsetBy: range.upperBound, limitedBy: utf16.endIndex),
                  let start = AttributedString.Index(lower, within: out),
                  let end = AttributedString.Index(upper, within: out), start < end else { continue }
            out[start..<end].inlinePresentationIntent = .stronglyEmphasized
            out[start..<end].backgroundColor = BentoColor.accentSoft
        }
        return out
    }

    /// Years to suggest from the timeline's month index ("2024-05"), newest first, older than last year.
    static func detectedYears(_ months: [String], today: SearchDay, max: Int = 3) -> [Int] {
        var years: [Int] = []
        for month in months {
            guard let year = Int(month.prefix(4)), year < today.year - 1, !years.contains(year) else { continue }
            years.append(year)
        }
        return Array(years.sorted(by: >).prefix(max))
    }

    /// The backend subtitle, minus page numbers (shown as the reason) and the bare "OCR" marker.
    static func subtitle(_ item: SearchItemResponse) -> String? {
        guard let subtitle = item.subtitle, !isPage(item), subtitle != "OCR", !subtitle.isEmpty else { return nil }
        return subtitle
    }

    /// OCR not done yet: told once, calmly.
    static func stillIndexing(_ item: SearchItemResponse) -> Bool {
        guard let state = item.processingState else { return false }
        return ["created", "blob_stored", "metadata_extracted", "thumbnail_pending", "thumbnail_ready", "ocr_pending"]
            .contains(state)
    }

    static func kind(_ item: SearchItemResponse) -> BentoFileKind {
        switch item.type {
        case "folder": .folder
        case "album", "photo": .image
        case "video": .video
        default: FileKinds.fileKind(mime: item.mimeType, name: item.title)
        }
    }

    static func hasThumbnail(_ item: SearchItemResponse) -> Bool {
        item.assetId != nil && (item.thumbnailUrl != nil || item.type == "photo" || item.type == "video")
    }
}

/// Where a result lives in Archivos: the folder that holds it (nil = root) and the item to select there.
struct FileLocation: Hashable, Sendable {
    var folderID: String?
    var itemID: String
    var spaceID: String

    /// Nil for albums, which live in no folder.
    static func of(_ item: SearchItemResponse) -> FileLocation? {
        switch item.type {
        case "album": nil
        case "folder": FileLocation(folderID: item.folderId, itemID: item.id, spaceID: item.spaceId)
        default: item.assetId.map { FileLocation(folderID: item.folderId, itemID: $0, spaceID: item.spaceId) }
        }
    }
}
