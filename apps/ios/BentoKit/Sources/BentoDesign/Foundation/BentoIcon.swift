import SwiftUI

/// Semantic icons. Android and the web use Lucide (brand.md §8); on iOS the same concepts map to SF Symbols so they
/// follow Dynamic Type, Bold Text and symbol effects. Call sites name the concept, never the symbol.
public enum BentoIcon: Sendable, Hashable, CaseIterable {
    // Navigation and places
    case photos, files, collections, search, settings, activity, devices, thisPhone, trash, albums, favorites
    case documents, videos, screenshots, telegram, inbox, people, spaces
    // Actions
    case upload, uploadFolder, download, saveToPhone, share, rename, move, delete, preview, retry, undo, add, remove
    case close, back, more, copy, link, openExternal, edit, filter, sort, grid, list, select, pause, play, resume
    case newFolder, scan, qrCode, signOut
    // State
    case check, checkCircle, info, warning, error, lock, unlock, key, shield, cloudUpload, cloudOff, cloudDone, sync
    case heart, heartFilled, sparkles, clock, calendar, location, bell, wifi, eye, eyeOff
    // Kinds
    case folder, pdf, document, sheet, slides, image, video, audio, archive, text, file
    // Disclosure
    case chevronRight, chevronLeft, chevronDown, chevronUp
    // Theme
    case themeSystem, themeLight, themeDark

    /// The SF Symbol name (SF Symbols 5, iOS 17).
    public var systemName: String {
        switch self {
        case .photos: "photo.on.rectangle.angled"
        case .files: "folder"
        case .collections: "rectangle.stack"
        case .search: "magnifyingglass"
        case .settings: "gearshape"
        case .activity: "waveform.path.ecg"
        case .devices: "laptopcomputer.and.iphone"
        case .thisPhone: "iphone"
        case .trash, .delete: "trash"
        case .albums: "square.stack"
        case .favorites, .heart: "heart"
        case .heartFilled: "heart.fill"
        case .documents, .document: "doc.text"
        case .videos, .video: "video"
        case .screenshots: "camera.viewfinder"
        case .telegram: "paperplane"
        case .inbox: "tray"
        case .people: "person.2"
        case .spaces: "person.3"
        case .upload: "arrow.up.doc"
        case .uploadFolder: "folder.badge.plus"
        case .download: "arrow.down.circle"
        case .saveToPhone: "square.and.arrow.down"
        case .share: "square.and.arrow.up"
        case .rename: "pencil.line"
        case .move: "folder.badge.gearshape"
        case .preview, .eye: "eye"
        case .eyeOff: "eye.slash"
        case .retry: "arrow.clockwise"
        case .undo: "arrow.uturn.backward"
        case .add: "plus"
        case .remove: "minus"
        case .close: "xmark"
        case .back, .chevronLeft: "chevron.left"
        case .more: "ellipsis"
        case .copy: "doc.on.doc"
        case .link: "link"
        case .openExternal: "arrow.up.right.square"
        case .edit: "square.and.pencil"
        case .filter: "line.3.horizontal.decrease"
        case .sort: "arrow.up.arrow.down"
        case .grid: "square.grid.2x2"
        case .list: "list.bullet"
        case .select: "checkmark.circle"
        case .pause: "pause.fill"
        case .play: "play.fill"
        case .resume: "play.circle"
        case .newFolder: "folder.badge.plus"
        case .scan: "viewfinder"
        case .qrCode: "qrcode"
        case .signOut: "rectangle.portrait.and.arrow.right"
        case .check: "checkmark"
        case .checkCircle, .cloudDone: "checkmark.circle"
        case .info: "info.circle"
        case .warning: "exclamationmark.triangle"
        case .error: "exclamationmark.circle"
        case .lock: "lock"
        case .unlock: "lock.open"
        case .key: "key"
        case .shield: "lock.shield"
        case .cloudUpload: "icloud.and.arrow.up"
        case .cloudOff: "icloud.slash"
        case .sync: "arrow.triangle.2.circlepath"
        case .sparkles: "sparkles"
        case .clock: "clock"
        case .calendar: "calendar"
        case .location: "mappin.and.ellipse"
        case .bell: "bell"
        case .wifi: "wifi"
        case .folder: "folder.fill"
        case .pdf: "doc.richtext"
        case .sheet: "tablecells"
        case .slides: "play.rectangle"
        case .image: "photo"
        case .audio: "music.note"
        case .archive: "doc.zipper"
        case .text: "text.alignleft"
        case .file: "doc"
        case .chevronRight: "chevron.right"
        case .chevronDown: "chevron.down"
        case .chevronUp: "chevron.up"
        case .themeSystem: "circle.lefthalf.filled"
        case .themeLight: "sun.max"
        case .themeDark: "moon"
        }
    }
}

/// Icon sizes for touch (brand.md §8 mobile step-up), in points at the default content size.
public enum BentoIconSize: Sendable {
    case dense, standard, large, custom(CGFloat)

    public var points: CGFloat {
        switch self {
        case .dense: 16
        case .standard: 20
        case .large: 24
        case let .custom(value): value
        }
    }
}

public extension Image {
    /// The SF Symbol for a Bento icon.
    init(bento icon: BentoIcon) {
        self.init(systemName: icon.systemName)
    }
}

/// A Bento icon at a touch size, scaled with Dynamic Type. Decorative unless given a `label`.
public struct BentoSymbol: View {
    let icon: BentoIcon
    let size: BentoIconSize
    let weight: Font.Weight
    let label: LocalizedStringKey?
    @ScaledMetric(relativeTo: .body) private var scale: CGFloat = 1

    public init(_ icon: BentoIcon, size: BentoIconSize = .standard, weight: Font.Weight = .medium,
                label: LocalizedStringKey? = nil) {
        self.icon = icon
        self.size = size
        self.weight = weight
        self.label = label
    }

    public var body: some View {
        let points = size.points * min(scale, 1.8)
        Image(bento: icon)
            .font(.system(size: points * 0.86, weight: weight))
            .frame(width: points, height: points)
            .accessibilityHidden(label == nil)
            .accessibilityLabel(label.map { Text($0) } ?? Text(verbatim: ""))
    }
}

#Preview("Icons") {
    ScrollView {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 56))], spacing: 16) {
            ForEach(BentoIcon.allCases, id: \.self) { icon in
                BentoSymbol(icon, size: .large).foregroundStyle(BentoColor.ink)
            }
        }
        .padding()
    }
    .background(BentoColor.surface)
}
