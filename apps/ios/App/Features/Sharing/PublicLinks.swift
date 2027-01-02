import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// What a public link points at. Only photos exist in the contract today; albums and videos become new cases with
/// their own `create`/`list` calls, and the sheet stays the same.
enum PublicLinkTarget: Identifiable, Hashable {
    case asset(AssetResponse)

    var id: String {
        switch self {
        case let .asset(asset): "asset:\(asset.id)"
        }
    }

    /// Browsers show these types; others are refused by the engine.
    static let showableTypes: Set<String> = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"]

    var isSupported: Bool {
        switch self {
        case let .asset(asset): asset.kind != "video" && asset.mimeType.hasPrefix("image/")
        }
    }

    /// Whether the original can go as is (else only the standard size).
    var originalShowable: Bool {
        switch self {
        case let .asset(asset): Self.showableTypes.contains(asset.mimeType.lowercased())
        }
    }

    func existing(_ api: BentoEndpoints) async throws -> PublicLinksResponse {
        switch self {
        case let .asset(asset): try await api.listPublicLinks(assetId: asset.id)
        }
    }

    func create(_ api: BentoEndpoints, _ request: CreatePublicLinkRequest) async throws -> PublicLinkResponse {
        switch self {
        case let .asset(asset): try await api.createPublicLink(assetId: asset.id, body: request)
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
        case "public_link_unavailable", APIProblem.network:
            String(localized: "No se pudo conectar con el servicio de enlaces. Revisa tu conexión.")
        default: String(localized: "No se pudo crear el enlace. Inténtalo otra vez.")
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
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                Text("Caduca en").bentoFont(.label).foregroundStyle(BentoColor.inkMuted)
                BentoSegmentedControl([BentoSegment(1, title: "1 día"), BentoSegment(7, title: "7 días")],
                                      selection: $ttl)
            }
            BentoCallout(tone: .neutral, message: "Cualquiera con el enlace podrá ver esta foto, aunque no use Bento. Se cifra en este teléfono y la clave va en el enlace: ni siquiera Bento puede verla.",
                         icon: .lock) { EmptyView() }
            if let error {
                Text(verbatim: error).bentoFont(.metadata).foregroundStyle(BentoColor.dangerInk)
                    .accessibilityAddTraits(.updatesFrequently)
            }
            BentoButton(creating ? "Cifrando y subiendo la foto…" : "Crear enlace", icon: .link, variant: .primary,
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
            Text("Pégalo en cualquier chat o correo. Quien lo abra verá la foto en su navegador.")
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
        let request = CreatePublicLinkRequest(lang: PublicLinkText.lang,
                                              quality: target.originalShowable ? quality : "standard", ttlDays: ttl)
        Task {
            do {
                link = try await target.create(services.api, request)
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
                Text("Fotos que compartiste con un enlace desde este teléfono. Cada una se ve hasta que caduca o la borras.")
                    .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                switch model.state {
                case .loading: BentoLoadingState().frame(maxWidth: .infinity, minHeight: 200)
                case .failed:
                    BentoErrorState("No se pudo cargar la lista de enlaces.") { reload() }
                case let .ready(list) where list.items.isEmpty:
                    BentoEmptyState("Sin enlaces",
                                    message: "Aún no has compartido fotos con un enlace. Créalo desde el menú de una foto.",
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
                                                      link.quality == "original" ? String(localized: "Original")
                                                          : String(localized: "Estándar")))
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
