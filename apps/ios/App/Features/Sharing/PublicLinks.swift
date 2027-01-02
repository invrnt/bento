import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// What a public link points at: one photo or video, or an album (photos in standard size, videos in 720p).
enum PublicLinkTarget: Identifiable, Hashable {
    case asset(AssetResponse)
    case album(id: String, title: String, assetIDs: [String])

    /// The most items one link holds (the engine refuses more with `public_link_too_many_items`).
    static let maxItems = 50

    var id: String {
        switch self {
        case let .asset(asset): "asset:\(asset.id)"
        case let .album(id, _, _): "album:\(id)"
        }
    }

    enum Kind { case photo, video, album }

    var kind: Kind {
        switch self {
        case let .asset(asset): asset.kind == "video" || asset.mimeType.hasPrefix("video/") ? .video : .photo
        case .album: .album
        }
    }

    /// Browsers show these types; others are refused by the engine.
    static let showableTypes: Set<String> = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"]

    /// Links read this phone's own library, so items of shared spaces do not offer them.
    var isSupported: Bool {
        switch self {
        case let .asset(asset):
            asset.spaceId == SpaceRef.personalID
                && (asset.mimeType.hasPrefix("image/") || asset.mimeType.hasPrefix("video/") || asset.kind == "video")
        case let .album(_, _, assetIDs): !assetIDs.isEmpty
        }
    }

    /// Only a single photo picks its size; videos go in 720p and albums in standard size.
    var choosesQuality: Bool { kind == .photo }

    /// Whether the original can go as is (else only the standard size).
    var originalShowable: Bool {
        switch self {
        case let .asset(asset): kind == .photo && Self.showableTypes.contains(asset.mimeType.lowercased())
        case .album: false
        }
    }

    func existing(_ api: BentoEndpoints) async throws -> PublicLinksResponse {
        switch self {
        case let .asset(asset): try await api.listPublicLinks(assetId: asset.id)
        case let .album(id, _, _): try await api.listPublicLinks(albumId: id)
        }
    }

    func create(_ api: BentoEndpoints, quality: String, ttl: Int) async throws -> PublicLinkResponse {
        switch self {
        case let .asset(asset):
            try await api.createPublicLink(assetId: asset.id, body: CreatePublicLinkRequest(
                lang: PublicLinkText.lang, quality: originalShowable ? quality : "standard", ttlDays: ttl))
        case let .album(id, title, assetIDs):
            try await api.createAlbumPublicLink(body: CreateAlbumLinkRequest(
                albumId: id, assetIds: Array(assetIDs.prefix(Self.maxItems)), lang: PublicLinkText.lang,
                title: title, ttlDays: ttl))
        }
    }
}

enum PublicLinkText {
    static func error(_ problem: APIProblem) -> String {
        switch problem.code {
        case "public_link_daily_limit": String(localized: "Creaste muchos enlaces hoy. Vuelve a intentarlo mañana.")
        case "public_link_storage_full":
            String(localized: "El servicio de enlaces está lleno por ahora. Inténtalo más tarde.")
        case "public_link_too_large":
            String(localized: "Esta foto es demasiado grande para un enlace. Prueba en tamaño estándar.")
        case "public_link_photos_only", "public_link_original_unsupported":
            String(localized: "Este formato no se ve en los navegadores. Prueba en tamaño estándar.")
        case "public_link_too_many_items":
            String(localized: "Un enlace admite hasta 50 fotos y videos. Elige menos.")
        case "public_link_video_too_long":
            String(localized: "Este video es demasiado largo para un enlace. Caben unos 20 minutos.")
        case "public_link_video_unsupported":
            String(localized: "Este teléfono no puede preparar este video para un enlace.")
        case "public_link_unavailable", APIProblem.network:
            String(localized: "No se pudo conectar con el servicio de enlaces. Revisa tu conexión.")
        default: String(localized: "No se pudo crear el enlace. Inténtalo otra vez.")
        }
    }

    static func notice(_ kind: PublicLinkTarget.Kind) -> LocalizedStringKey {
        switch kind {
        case .photo: "Cualquiera con el enlace podrá ver esta foto, aunque no use Bento. Se cifra en este teléfono y la clave va en el enlace: ni siquiera Bento puede verla."
        case .video: "Cualquiera con el enlace podrá ver este video, aunque no use Bento. Se cifra en este teléfono y la clave va en el enlace: ni siquiera Bento puede verlo."
        case .album: "Cualquiera con el enlace podrá ver estas fotos y videos, aunque no use Bento. Se cifran en este teléfono y la clave va en el enlace: ni siquiera Bento puede verlos."
        }
    }

    static func creating(_ kind: PublicLinkTarget.Kind) -> LocalizedStringKey {
        switch kind {
        case .photo: "Cifrando y subiendo la foto…"
        case .video: "Preparando el video, cifrándolo y subiéndolo… Puede tardar unos minutos."
        case .album: "Preparando el álbum, cifrándolo y subiéndolo… Con videos puede tardar unos minutos."
        }
    }

    static func readyHint(_ kind: PublicLinkTarget.Kind) -> LocalizedStringKey {
        switch kind {
        case .photo: "Pégalo en cualquier chat o correo. Quien lo abra verá la foto en su navegador."
        case .video: "Pégalo en cualquier chat o correo. Quien lo abra verá el video en su navegador."
        case .album: "Pégalo en cualquier chat o correo. Quien lo abra verá el álbum en su navegador."
        }
    }

    /// The size line of a video or an album, where the size is not a choice.
    static func sizeHint(_ kind: PublicLinkTarget.Kind) -> LocalizedStringKey {
        switch kind {
        case .video: "Se envía en 720p para que se vea al instante en cualquier navegador. Un video largo tarda unos minutos en prepararse."
        default: "Las fotos van en tamaño estándar y los videos en 720p. Hasta 50 elementos y 200 MB por enlace."
        }
    }

    /// "Video", "Álbum · 12 elementos" or the photo's size, for the list of links.
    static func detail(_ link: PublicLinkResponse) -> String {
        switch link.kind {
        case "video": String(localized: "Video")
        case "album": CollectionsFormat.pair(String(localized: "Álbum"),
                                             String(localized: "\(link.assetIds.count) elementos"))
        default: link.quality == "original" ? String(localized: "Original") : String(localized: "Estándar")
        }
    }

/// "Caduca en 3 días", "Caduca en 5 h", "Caduca en unos minutos".
    static func expiry(_ value: String, now: Date = .now) -> String {
        guard let date = CollectionsFormat.date(value) else { return "" }
        let hours = Int(date.timeIntervalSince(now) / 3600)
        if hours < 1 { return String(localized: "Caduca en unos minutos") }
        if hours < 48 { return String(localized: "Caduca en \(hours) h") }
        return String(localized: "Caduca en \(hours / 24) días")
    }

    static var lang: String { Locale.current.language.languageCode?.identifier == "es" ? "es" : "en" }
}

/// "Enlace público": size and expiry, then the link to share or copy, or delete (Android's `PublicLinkSheet`).
/// The link carries the key: it is kept in memory only and never logged.
struct PublicLinkSheet: View {
    let target: PublicLinkTarget
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var quality = "standard"
    @State private var ttl = 7
    @State private var link: PublicLinkResponse?
    @State private var creating = false
    @State private var error: String?
    @State private var copied = false
    @State private var confirmsDelete = false

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Enlace público") { dismiss() }
            if let link { ready(link).transition(.bentoSettle(reduceMotion: reduceMotion)) } else { form }
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(BentoColor.surface)
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: link)
        .bentoSheetStyle(detents: [.medium, .large])
        .bentoHaptic(.confirm, trigger: link?.id)
        .task { await loadExisting() }
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            if let count = albumCount {
                Text("\(count) elementos").bentoFont(.labelStrong)
            }
            if target.choosesQuality {
                VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                Text("Tamaño").bentoFont(.label).foregroundStyle(BentoColor.inkMuted)
                BentoSegmentedControl([BentoSegment("standard", title: "Estándar"),
                                       BentoSegment("original", title: "Original")], selection: $quality)
                    .bentoDisabled(!target.originalShowable)
                Text(!target.originalShowable
                    ? "Este formato no se ve en los navegadores; se comparte en tamaño estándar."
                    : quality == "original" ? "El archivo tal como lo guardaste."
                    : "Hasta 1600 px, como en los chats. Carga al instante.")
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
            } else {
                Text(PublicLinkText.sizeHint(target.kind)).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                Text("Caduca en").bentoFont(.label).foregroundStyle(BentoColor.inkMuted)
                BentoSegmentedControl([BentoSegment(1, title: "1 día"), BentoSegment(7, title: "7 días")],
                                      selection: $ttl)
            }
            BentoCallout(tone: .neutral, message: PublicLinkText.notice(target.kind), icon: .lock) { EmptyView() }
            if let error {
                Text(verbatim: error).bentoFont(.metadata).foregroundStyle(BentoColor.dangerInk)
                    .accessibilityAddTraits(.updatesFrequently)
            }
            BentoButton(creating ? PublicLinkText.creating(target.kind) : "Crear enlace", icon: .link, variant: .primary,
                        size: .large, fullWidth: true, isLoading: creating, action: create)
        }
    }

    private func ready(_ link: PublicLinkResponse) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            HStack(spacing: BentoSpacing.s2) {
                Image(systemName: "link").foregroundStyle(BentoColor.accent)
                Text(verbatim: link.url).bentoFont(.mono).lineLimit(1).truncationMode(.middle)
                    .textSelection(.enabled)
                Spacer(minLength: 0)
                Button(copied ? "Copiado" : "Copiar") {
                    UIPasteboard.general.string = link.url
                    withAnimation(BentoMotion.pop.animation(reduceMotion: reduceMotion)) { copied = true }
                }
                .bentoFont(.labelStrong)
            }
            .padding(BentoSpacing.s3)
            .background(BentoColor.subtle, in: BentoShape.control)
            Text(verbatim: PublicLinkText.expiry(link.expiresAt)).bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
            Text(PublicLinkText.readyHint(target.kind))
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            if let url = URL(string: link.url) {
                ShareLink(item: url) {
                    Label("Compartir enlace", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity)
                }
                .buttonStyle(BentoButtonStyle(variant: .primary, fullWidth: true))
            }
            BentoButton(confirmsDelete ? "¿Borrar? Nadie podrá abrirlo" : "Borrar enlace", icon: .delete,
                        variant: .dangerGhost, fullWidth: true) {
                if confirmsDelete { delete(link) } else { confirmsDelete = true }
            }
        }
    }

    private var albumCount: Int? {
        if case let .album(_, _, assetIDs) = target { min(assetIDs.count, PublicLinkTarget.maxItems) } else { nil }
    }

    private func loadExisting() async {
        guard let services, link == nil else { return }
        if let list = try? await target.existing(services.api), list.available {
            link = list.items.first { (CollectionsFormat.date($0.expiresAt) ?? .distantPast) > .now }
        }
    }

    private func create() {
        guard let services, !creating else { return }
        creating = true
        error = nil
        let quality = quality
        let ttl = ttl
        Task {
            do {
                link = try await target.create(services.api, quality: quality, ttl: ttl)
            } catch {
                self.error = PublicLinkText.error(APIProblem(error))
            }
            creating = false
        }
    }

    private func delete(_ value: PublicLinkResponse) {
        guard let services else { return }
        Task {
            do {
                try await services.api.deletePublicLink(linkId: value.id)
                snackbar.show(String(localized: "Enlace borrado. Ya nadie puede abrirlo."))
                dismiss()
            } catch {
                snackbar.show(String(localized: "No se pudo borrar el enlace. Revisa tu conexión e inténtalo otra vez."),
                              tone: .danger)
            }
        }
    }
}

@MainActor
@Observable
final class PublicLinksModel {
    private(set) var state: Loadable<PublicLinksResponse> = .loading

    func load(_ api: BentoEndpoints) async {
        do {
            state = .ready(try await api.listPublicLinks())
        } catch is CancellationError {
        } catch {
            if state.value == nil { state = .failed(APIProblem(error)) }
        }
    }

    func removeLocally(_ id: String) {
        guard var value = state.value else { return }
        value.items.removeAll { $0.id == id }
        state = .ready(value)
    }
}

/// "Enlaces públicos": every photo shared with a link from this phone, until it expires or is deleted.
struct PublicLinksScreen: View {
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var model = PublicLinksModel()

    var body: some View {
        CollectionsPage {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                Text("Fotos, videos y álbumes que compartiste con un enlace desde este teléfono. Cada uno se ve hasta que caduca o lo borras.")
                    .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                switch model.state {
                case .loading: BentoLoadingState().frame(maxWidth: .infinity, minHeight: 200)
                case .failed:
                    BentoErrorState("No se pudo cargar la lista de enlaces.") { reload() }
                case let .ready(list) where list.items.isEmpty:
                    BentoEmptyState("Sin enlaces",
                                    message: "Aún no has compartido nada con un enlace. Créalo desde el menú de una foto, un video o un álbum.",
                                    icon: .link, compact: true) {}
                case let .ready(list):
                    BentoSection {
                        ForEach(Array(list.items.enumerated()), id: \.element.id) { index, link in
                            if index > 0 { BentoRowDivider(inset: 76) }
                            row(link)
                        }
                    }
                }
            }
            .padding(.top, BentoSpacing.s4)
        }
        .navigationTitle("Enlaces públicos")
        .refreshable { if let services { await model.load(services.api) } }
        .task { reload() }
    }

    private func row(_ link: PublicLinkResponse) -> some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoAsyncImage(.thumbnail(link.assetId)) { phase in
                BentoThumbnail(image: phase.image) { EmptyView() }
            }
            .frame(width: 48, height: 48)
            .clipShape(BentoShape.rounded(BentoRadius.sm))
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: link.filename).bentoFont(.body).lineLimit(1)
                Text(verbatim: CollectionsFormat.pair(PublicLinkText.expiry(link.expiresAt),
                                                      PublicLinkText.detail(link)))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            Spacer(minLength: 0)
            Menu {
                if let url = URL(string: link.url) {
                    ShareLink(item: url) { Label("Compartir enlace", systemImage: "square.and.arrow.up") }
                }
                Button("Copiar", systemImage: "doc.on.doc") { UIPasteboard.general.string = link.url }
                Button("Borrar enlace", systemImage: "trash", role: .destructive) { delete(link) }
            } label: {
                BentoSymbol(.more, label: "Opciones del enlace").frame(width: 44, height: 44)
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services.api) }
    }

    private func delete(_ link: PublicLinkResponse) {
        guard let services else { return }
        Task {
            do {
                try await services.api.deletePublicLink(linkId: link.id)
                model.removeLocally(link.id)
                snackbar.show(String(localized: "Enlace borrado. Ya nadie puede abrirlo."))
            } catch {
                snackbar.show(String(localized: "No se pudo borrar el enlace. Revisa tu conexión e inténtalo otra vez."),
                              tone: .danger)
            }
        }
    }
}
