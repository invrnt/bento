import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// The smart collections of Colecciones › Biblioteca.
enum CollectionKind: String, CaseIterable, Hashable {
    case favorites, people, videos, screenshots, documents, telegram, trash

    var title: LocalizedStringKey {
        switch self {
        case .favorites: "Favoritos"
        case .people: "Personas"
        case .videos: "Videos"
        case .screenshots: "Capturas"
        case .documents: "Documentos"
        case .telegram: "Importado de Telegram"
        case .trash: "Papelera"
        }
    }

    var summary: LocalizedStringKey {
        switch self {
        case .favorites: "Las fotos que marcas con el corazón"
        case .people: "Las caras que encontró tu escritorio"
        case .videos: "Todos tus videos"
        case .screenshots: "Capturas de pantalla de tus dispositivos"
        case .documents: "PDF, documentos y hojas de cálculo"
        case .telegram: "Fotos y archivos traídos de tus chats"
        case .trash: "Se vacía sola a los 30 días"
        }
    }

    var icon: BentoIcon {
        switch self {
        case .favorites: .favorites
        case .people: .people
        case .videos: .videos
        case .screenshots: .screenshots
        case .documents: .documents
        case .telegram: .telegram
        case .trash: .trash
        }
    }

    var emptyTitle: LocalizedStringKey {
        switch self {
        case .favorites: "Aún no tienes favoritos"
        case .people: "Todavía no hay personas"
        case .videos: "Aún no hay videos"
        case .screenshots: "Aún no hay capturas"
        case .documents: "Aún no hay documentos"
        case .telegram: "Nada importado todavía"
        case .trash: "La Papelera está vacía"
        }
    }

    var emptyMessage: LocalizedStringKey {
        switch self {
        case .favorites: "Toca el corazón en una foto para guardarla aquí."
        case .people: "Las personas las encuentra Bento en el escritorio. Aparecerán aquí cuando tu computador revise tus fotos."
        case .videos: "Los videos que respaldes o subas aparecerán aquí."
        case .screenshots: "Las capturas de tus dispositivos se reúnen aquí solas."
        case .documents: "Los PDF, documentos y hojas de cálculo aparecerán aquí."
        case .telegram: "Trae fotos y archivos de tus chats de Telegram."
        case .trash: "Lo que elimines se queda aquí 30 días antes de borrarse."
        }
    }

    /// The timeline filter of the collections that are grids of photos.
    var timelineFilter: String? {
        switch self {
        case .favorites: "favorites"
        case .videos: "videos"
        case .screenshots: "screenshots"
        default: nil
        }
    }

    /// People only exist in Mi espacio: faces are found by the desktop in personal photos.
    func isShown(personal: Bool) -> Bool {
        self != .people || personal
    }
}

/// Colecciones: Biblioteca (smart collections) and Álbumes of the current space, in the tab's scrolling page.
struct CollectionsScreen: View {
    @Environment(\.collections) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var albums = AlbumsModel()
    @State private var creating = false
    @State private var hasLinks = false
    @State private var join: SpaceJoinStart?
    @State private var openAlbum: String?

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s5) {
            BentoPageHeader("Colecciones")
                .bentoAppear(order: 0)
            if let services {
                library(services).bentoAppear(order: 1)
                albumsSection(services).bentoAppear(order: 2)
            } else {
                CollectionsUnavailable()
            }
        }
        .collectionsImages()
        .task(id: reloadKey) { await reload() }
        .onOpenURL { url in
            if let link = SpaceInviteLink.find(in: url.absoluteString) { join = .link(link) }
        }
        .sheet(item: $join) { SpaceJoinSheet(start: $0).environment(\.collections, services) }
        .sheet(isPresented: $creating) {
            AlbumNameSheet(title: "Nuevo álbum", action: "Crear álbum") { title in
                guard let services else { return nil }
                do {
                    let album = try await albums.create(services, title: title)
                    openAlbum = album.id
                    return nil
                } catch {
                    return APIProblem(error).message
                }
            }
        }
        .navigationDestination(item: $openAlbum) { AlbumDetailScreen(albumID: $0).collectionsImages() }
    }

    /// Reads again when the space changes or albums change.
    private var reloadKey: String {
        guard let services else { return "none" }
        return "\(services.currentSpace.value.id):\(services.live.version(.albums))"
    }

    private func reload() async {
        guard let services else { return }
        services.start()
        await albums.load(services)
        if let links = try? await services.api.listPublicLinks() {
            hasLinks = links.available && !links.items.isEmpty
        }
    }

    private func library(_ services: CollectionsServices) -> some View {
        let space = services.currentSpace.value
        let kinds = CollectionKind.allCases.filter { $0.isShown(personal: space.isPersonal) }
        return BentoSection("Biblioteca") {
            ForEach(Array(kinds.enumerated()), id: \.element) { index, kind in
                if index > 0 { BentoRowDivider(inset: 66) }
                NavigationLink(value: kind == .people ? AppRoute.collections(.people) : AppRoute.collection(kind)) {
                    CollectionRow(icon: kind.icon, tint: kind == .favorites ? BentoColor.shu : BentoColor.inkMuted,
                                  title: kind == .favorites && !space.isPersonal
                                      ? LocalizedStringKey(String(localized: "Favoritos de \(spaceName(space.name))"))
                                      : kind.title,
                                  summary: kind.summary)
                }
                .buttonStyle(CollectionsRowStyle())
            }
            if hasLinks {
                BentoRowDivider(inset: 66)
                NavigationLink(value: AppRoute.collections(.publicLinks)) {
                    CollectionRow(icon: .link, tint: BentoColor.inkMuted, title: "Enlaces públicos",
                                  summary: "Fotos que compartiste con un enlace")
                }
                .buttonStyle(CollectionsRowStyle())
            }
        }
    }

    @ViewBuilder
    private func albumsSection(_ services: CollectionsServices) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            BentoSectionHeader("Álbumes", actionTitle: "Nuevo álbum") { creating = true }
                .padding(.horizontal, -BentoSpacing.s4 + 4)
            switch albums.state {
            case .loading:
                albumGrid {
                    ForEach(0..<4, id: \.self) { _ in
                        BentoShape.card.fill(BentoColor.sunken).aspectRatio(4 / 3, contentMode: .fit)
                    }
                }
                .accessibilityLabel(Text("Cargando"))
            case let .failed(problem):
                BentoErrorState(LocalizedStringKey(problem.message)) { Task { await albums.load(services) } }
            case let .ready(items) where items.isEmpty:
                BentoEmptyState("Aún no tienes álbumes",
                                message: "Agrupa fotos de cualquier fecha en un álbum. Las fotos no se mueven.",
                                icon: .albums, compact: true) {
                    BentoButton("Nuevo álbum", icon: .add) { creating = true }
                }
            case let .ready(items):
                albumGrid {
                    ForEach(items) { album in
                        NavigationLink(value: AppRoute.collections(.album(album.id))) {
                            AlbumCard(album: album)
                        }
                        .buttonStyle(BentoPressStyle())
                        .transition(.bentoPop(reduceMotion: reduceMotion))
                    }
                }
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: items.map(\.id))
            }
        }
    }

    private func albumGrid<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: BentoSpacing.s3)], spacing: BentoSpacing.s4,
                  content: content)
    }
}

struct CollectionRow: View {
    let icon: BentoIcon
    let tint: Color
    let title: LocalizedStringKey
    let summary: LocalizedStringKey

    var body: some View {
        HStack(spacing: 14) {
            BentoRowIcon(icon, tint: tint)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).bentoFont(.body).foregroundStyle(BentoColor.ink)
                Text(summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            BentoSymbol(.chevronRight, size: .dense, weight: .semibold).foregroundStyle(BentoColor.inkSubtle)
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: 72)
        .contentShape(Rectangle())
    }
}

// MARK: - Router

/// A smart collection opened from Colecciones (`AppRoute.collection`).
struct CollectionDetailScreen: View {
    let kind: CollectionKind

    var body: some View {
        Group {
            switch kind {
            case .favorites, .videos, .screenshots: FilteredCollectionScreen(kind: kind)
            case .people: PeopleScreen()
            case .documents: CollectionDocumentsScreen()
            case .telegram: TelegramImportScreen()
            case .trash: CollectionTrashScreen()
            }
        }
        .collectionsImages()
    }
}

/// The drill-ins of Colecciones and shared spaces (`AppRoute.collections`).
struct CollectionsDestinationView: View {
    let destination: CollectionsDestination

    var body: some View {
        Group {
            switch destination {
            case let .album(id): AlbumDetailScreen(albumID: id)
            case .people: PeopleScreen()
            case let .person(id): PersonScreen(personID: id)
            case .telegramChats: TelegramChatsScreen()
            case let .telegramChat(id, title): TelegramChatScreen(chatID: id, title: title)
            case .publicLinks: PublicLinksScreen()
            case let .spacePeople(id): SpacePeopleScreen(spaceID: id)
            case .spaces: SpacesScreen()
            }
        }
        .collectionsImages()
    }
}

/// Favoritos, Videos or Capturas: a grid of the current space with that filter.
struct FilteredCollectionScreen: View {
    let kind: CollectionKind
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var pager: CursorPager<GridAsset>?
    @State private var actions: CollectionMediaActions?
    @State private var selection = GridSelection()

    var body: some View {
        Group {
            if let pager, let actions {
                MediaGridView(pager: pager, selection: selection, actions: actions) {
                    EmptyView()
                } empty: {
                    BentoEmptyState(kind.emptyTitle, message: kind.emptyMessage, icon: kind.icon) {}
                }
                .mediaActionsHost(actions)
            } else if services == nil {
                CollectionsUnavailable().frame(maxHeight: .infinity)
            } else {
                BentoLoadingState().frame(maxHeight: .infinity)
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(kind.title)
        .navigationBarTitleDisplayMode(.large)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button(selection.active ? "Listo" : "Seleccionar") {
                    if selection.active { selection.end() } else { selection.begin() }
                }
                .disabled(pager?.items.isEmpty ?? true)
            }
        }
        .task(id: services?.currentSpace.value.id) { setUp() }
        .task(id: services?.live.version(.timeline, .timelineContent)) {
            if pager?.loadedOnce == true { await pager?.refresh() }
        }
    }

    private func setUp() {
        guard let services, let filter = kind.timelineFilter else { return }
        let next = MediaFeeds.pager(MediaFeeds.timeline(services.api, filter: filter, space: services.wire))
        let made = CollectionMediaActions(services: services, snackbar: snackbar)
        made.pager = next
        selection.end()
        pager = next
        actions = made
    }
}

#Preview("Collection row") {
    CollectionRow(icon: .favorites, tint: BentoColor.shu, title: "Favoritos", summary: "Las fotos que marcas con el corazón")
        .background(BentoColor.raised)
}
