import BentoAPI
import BentoData
import BentoDesign
import BentoEngine
import Foundation
import Observation
import SwiftUI

/// What Colecciones, shared spaces and sharing need from the engine, made once per app (`AppModel.collections`):
/// the typed API (space errors reported to `SpaceErrors`), the binary routes, the image loader, invalidations from
/// the event stream, the current space and the list of spaces.
@MainActor
@Observable
final class CollectionsServices {
    let api: BentoEndpoints
    let binary: BinaryEndpoints
    let media: BentoMediaLoader
    let imageLoader: BentoImageLoader
    let invalidations: Invalidations
    let live: LiveTopics
    let currentSpace: CurrentSpace
    let spaceErrors: SpaceErrors
    let spaces: SpacesStore
    @ObservationIgnored private let client: EngineAPIClient
    @ObservationIgnored private var following: Task<Void, Never>?

    init(engine: BentoEngine, client: EngineAPIClient) {
        self.client = client
        let errors = SpaceErrors()
        let api = BentoEndpoints(transport: SpaceErrorTransport(EngineTransport(client: client), errors: errors))
        let binary = BinaryEndpoints(client: client)
        let invalidations = Invalidations()
        let current = CurrentSpace(store: DefaultsSpaceStore())
        self.api = api
        self.binary = binary
        media = BentoMediaLoader(client: client)
        imageLoader = BentoImageLoader(binary: binary, cacheDirectory: engine.configuration.cacheDirectory)
        self.invalidations = invalidations
        live = LiveTopics(invalidations)
        currentSpace = current
        spaceErrors = errors
        spaces = SpacesStore(api: api, current: current, invalidations: invalidations, errors: errors)
    }

    /// Follows the engine's events and reads the spaces once; safe to call from every screen's `.task`.
    func start() {
        guard following == nil else { return }
        following = invalidations.follow(EventsClient(client: client))
        spaces.start()
    }

    /// `space` / `space_id` of a request about the space on screen now.
    var wire: String? { currentSpace.wire() }
}

// MARK: - Environment

private struct CollectionsServicesKey: EnvironmentKey {
    static let defaultValue: CollectionsServices? = nil
}

/// Opens an item in a viewer; the Fotos viewer can replace the built-in one (`CollectionsViewer`).
struct AssetViewerRequest: Identifiable, Hashable {
    let id = UUID()
    let assets: [AssetResponse]
    let startID: String
}

private struct AssetViewerOpenerKey: EnvironmentKey {
    static let defaultValue: (@MainActor (AssetViewerRequest) -> Bool)? = nil
}

extension EnvironmentValues {
    /// Set once by the shell: `.environment(\.collections, model.collections)`.
    var collections: CollectionsServices? {
        get { self[CollectionsServicesKey.self] }
        set { self[CollectionsServicesKey.self] = newValue }
    }

    /// When set and it returns true, opening a photo from Colecciones goes to that viewer instead of the built-in one.
    var assetViewerOpener: (@MainActor (AssetViewerRequest) -> Bool)? {
        get { self[AssetViewerOpenerKey.self] }
        set { self[AssetViewerOpenerKey.self] = newValue }
    }
}

/// Gives the subtree the image loader of Colecciones unless the app already set one.
private struct CollectionsImageLoaderModifier: ViewModifier {
    @Environment(\.collections) private var services
    @Environment(\.bentoImageLoader) private var existing

    func body(content: Content) -> some View {
        content.environment(\.bentoImageLoader, existing ?? services?.imageLoader)
    }
}

extension View {
    func collectionsImages() -> some View {
        modifier(CollectionsImageLoaderModifier())
    }
}

// MARK: - Destinations

/// Drill-in pages of Colecciones and shared spaces, pushed on the tab's stack through `AppRoute.collections`.
enum CollectionsDestination: Hashable {
    case album(String)
    case people
    case person(String)
    case telegramChats
    case telegramChat(id: Int, title: String)
    case publicLinks
    case spacePeople(String)
    case spaces
}

// MARK: - Shared helpers

/// Loading of one value for a screen.
enum Loadable<Value> {
    case loading
    case ready(Value)
    case failed(APIProblem)

    var value: Value? {
        if case let .ready(value) = self { value } else { nil }
    }
}

enum CollectionsFormat {
    static func bytes(_ count: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(count), countStyle: .file)
    }

    static func count(_ value: Int) -> String {
        value.formatted(.number)
    }

    /// RFC 3339 with or without fractional seconds.
    static func date(_ value: String?) -> Date? {
        guard let value, !value.isEmpty else { return nil }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = formatter.date(from: value) { return date }
        formatter.formatOptions = [.withInternetDateTime]
        if let date = formatter.date(from: value) { return date }
        // `YYYY-MM-DDTHH:MM:SS` without a zone (engine wall times).
        formatter.formatOptions = [.withFullDate, .withFullTime, .withColonSeparatorInTime]
        formatter.timeZone = .current
        return formatter.date(from: value)
    }

    /// "14 de diciembre de 2026".
    static func longDate(_ value: String?) -> String? {
        date(value).map { $0.formatted(date: .long, time: .omitted) }
    }

    /// "14 dic 2026".
    static func shortDate(_ value: String?) -> String? {
        date(value).map { $0.formatted(date: .abbreviated, time: .omitted) }
    }

    /// `YYYY-MM-DD` of a timeline group as a local calendar day.
    static func day(_ value: String) -> Date? {
        let parts = value.prefix(10).split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        return Calendar.current.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2]))
    }

    /// "a · b", leaving out what is missing.
    static func pair(_ first: String?, _ second: String?) -> String {
        [first, second].compactMap { $0?.isEmpty == false ? $0 : nil }.joined(separator: " · ")
    }

    static func isVideo(_ asset: AssetResponse) -> Bool {
        asset.kind == "video" || asset.mimeType.hasPrefix("video/")
    }

    /// "1:05" for a video tile.
    static func duration(_ milliseconds: Int?) -> String? {
        guard let milliseconds, milliseconds > 0 else { return nil }
        let seconds = milliseconds / 1000
        return seconds >= 3600
            ? String(format: "%d:%02d:%02d", seconds / 3600, seconds / 60 % 60, seconds % 60)
            : String(format: "%d:%02d", seconds / 60, seconds % 60)
    }

    /// Kind of a file from its MIME type and name, for the kind palette (Android's `fileKindOf`).
    static func fileKind(mime: String, name: String = "") -> BentoFileKind {
        let lower = name.lowercased()
        if mime == "application/pdf" || lower.hasSuffix(".pdf") { return .pdf }
        if mime.hasPrefix("image/") { return .image }
        if mime.hasPrefix("video/") { return .video }
        if mime.hasPrefix("audio/") { return .audio }
        if mime.contains("spreadsheet") || mime.contains("excel") || lower.hasSuffix(".csv") { return .sheet }
        if mime.contains("presentation") || mime.contains("powerpoint") { return .slides }
        if mime.contains("zip") || mime.contains("compressed") || mime.contains("tar") { return .archive }
        if mime.hasPrefix("text/") { return .text }
        return .doc
    }
}

extension BentoImagePhase {
    var image: Image? {
        if case let .success(image) = self { image } else { nil }
    }
}

extension APIProblem {
    /// The generic line of a failed call, in the person's words.
    var message: String {
        switch code {
        case APIProblem.network: String(localized: "No hay conexión. Lo intentaremos de nuevo cuando vuelva.")
        case APIProblem.engine: String(localized: "Bento no responde. Espera un momento e inténtalo de nuevo.")
        default: String(localized: "No se pudo completar la acción. Inténtalo otra vez.")
        }
    }
}

/// Shown while the engine is not running yet (or could not start): nothing here can be read.
struct CollectionsUnavailable: View {
    var body: some View {
        BentoEmptyState("Bento se está preparando",
                        message: "En cuanto el motor esté listo verás aquí tus colecciones.",
                        icon: .sync, compact: true)
    }
}

/// Symbols Colecciones needs beyond `BentoIcon` (likes, comments, faces, QR…), named by concept.
enum CollectionsSymbol: String {
    case like = "hand.thumbsup"
    case liked = "hand.thumbsup.fill"
    case comment = "bubble.left"
    case send = "paperplane.fill"
    case faces = "person.crop.square"
    case person = "person.fill"
    case paw = "pawprint.fill"
    case personOff = "person.crop.circle.badge.xmark"
    case merge = "arrow.triangle.merge"
    case cover = "rectangle.portrait.on.rectangle.portrait"
    case addPhotos = "photo.badge.plus"
    case restore = "arrow.uturn.backward.circle"
    case verified = "checkmark.seal.fill"
    case shieldCheck = "checkmark.shield"
    case crown = "crown"

    var image: Image { Image(systemName: rawValue) }
}

/// A row-shaped navigation link's pressed highlight.
struct CollectionsRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(configuration.isPressed ? BentoColor.pressed : .clear)
            .animation(.easeOut(duration: BentoDuration.fast), value: configuration.isPressed)
    }
}

/// Keeps a page's background and gutters consistent with the tab roots.
struct CollectionsPage<Content: View>: View {
    let content: Content

    init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    var body: some View {
        ScrollView {
            content
                .bentoGutters()
                .padding(.bottom, BentoSpacing.s12)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(BentoColor.tray.ignoresSafeArea())
    }
}
