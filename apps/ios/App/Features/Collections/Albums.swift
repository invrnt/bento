import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// The albums of the current space, following the `albums` topic.
@MainActor
@Observable
final class AlbumsModel {
    private(set) var state: Loadable<[AlbumResponse]> = .loading

    func load(_ services: CollectionsServices) async {
        do {
            let space = services.wire
            let items = try await allPages(limit: 100) { cursor, limit in
                let page = try await services.api.listAlbums(cursor: cursor, limit: limit, space: space)
                return CursorPage(items: page.items, nextCursor: page.nextCursor)
            }
            state = .ready(items.filter { $0.deletedAt == nil })
        } catch is CancellationError {
        } catch {
            if state.value == nil { state = .failed(APIProblem(error)) }
        }
    }

    func create(_ services: CollectionsServices, title: String) async throws -> AlbumResponse {
        let request = AlbumCreateRequest(spaceId: services.currentSpace.value.sharedID, title: title)
        let album = try await services.api.createAlbum(body: request)
        services.invalidations.invalidate(.albums)
        if case var .ready(items) = state {
            items.insert(album, at: 0)
            state = .ready(items)
        }
        return album
    }
}

/// The cover card of an album: its cover (this phone's choice or the first item), title and count.
struct AlbumCard: View {
    let album: AlbumResponse

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            ZStack {
                BentoColor.sunken
                if let cover = album.coverAssetId ?? album.assetIds.first {
                    BentoAsyncImage(.thumbnail(cover, size: .medium)) { phase in
                        if let image = phase.image {
                            image.resizable().scaledToFill().transition(.opacity)
                        }
                    }
                } else {
                    BentoSymbol(.albums, size: .large).foregroundStyle(BentoColor.inkSubtle)
                }
            }
            .aspectRatio(4 / 3, contentMode: .fit)
            .clipShape(BentoShape.card)
            .overlay(BentoShape.card.strokeBorder(BentoColor.line.opacity(0.6)))
            .bentoShadow(.xs, in: BentoShape.card, fill: .clear)
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: album.title).bentoFont(.labelStrong).foregroundStyle(BentoColor.ink).lineLimit(1)
                Text(verbatim: String(localized: "\(album.assetIds.count) elementos"))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: "\(album.title), \(String(localized: "\(album.assetIds.count) elementos"))"))
        .accessibilityAddTraits(.isButton)
    }
}

/// Asks for an album's name (create or rename).
struct AlbumNameSheet: View {
    let title: LocalizedStringKey
    let action: LocalizedStringKey
    var initial = ""
    var field: LocalizedStringKey = "Nombre del álbum"
    var prompt: LocalizedStringKey? = "Vacaciones"
    let onSave: (String) async -> String?
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var error: String?
    @State private var saving = false

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader(title) { dismiss() }
            BentoTextField(field, text: $name, prompt: prompt, error: error, autofocus: true,
                           onSubmit: save)
            BentoButton(action, variant: .primary, fullWidth: true, isLoading: saving, action: save)
                .bentoDisabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.height(240), .medium])
        .onAppear { name = initial }
    }

    private func save() {
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty, !saving else { return }
        saving = true
        Task {
            error = await onSave(clean)
            saving = false
            if error == nil { dismiss() }
        }
    }
}

/// "Añadir a un álbum": the albums of the space, or a new one.
struct AddToAlbumSheet: View {
    let assets: [AssetResponse]
    let onPick: (AlbumResponse) -> Void
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var model = AlbumsModel()
    @State private var naming = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                    Button { naming = true } label: {
                        Label("Nuevo álbum", systemImage: "plus").bentoFont(.labelStrong)
                            .frame(maxWidth: .infinity, minHeight: 48)
                            .background(BentoColor.accentSoft, in: BentoShape.control)
                            .foregroundStyle(BentoColor.accentInk)
                    }
                    .buttonStyle(BentoPressStyle())
                    switch model.state {
                    case .loading: BentoLoadingState().frame(maxWidth: .infinity, minHeight: 160)
                    case let .failed(problem):
                        BentoErrorState(LocalizedStringKey(problem.message)) { reload() }
                    case let .ready(albums):
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: BentoSpacing.s3)],
                                  spacing: BentoSpacing.s4) {
                            ForEach(albums) { album in
                                Button { onPick(album) } label: { AlbumCard(album: album) }
                                    .buttonStyle(BentoPressStyle())
                            }
                        }
                    }
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s4)
            }
            .background(BentoColor.surface)
            .navigationTitle(Text(verbatim: assets.count == 1 ? String(localized: "Añadir a un álbum")
                : String(localized: "Añadir \(assets.count) a un álbum")))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancelar") { dismiss() } } }
        }
        .bentoSheetStyle()
        .task { reload() }
        .sheet(isPresented: $naming) {
            AlbumNameSheet(title: "Nuevo álbum", action: "Crear") { title in
                guard let services else { return nil }
                do {
                    let album = try await model.create(services, title: title)
                    onPick(album)
                    return nil
                } catch {
                    return APIProblem(error).message
                }
            }
        }
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services) }
    }
}

/// An album: its items, rename, delete, cover and "Añadir fotos" (Android's `AlbumDetailScreen`).
struct AlbumDetailScreen: View {
    let albumID: String
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var album: Loadable<AlbumResponse> = .loading
    @State private var pager: CursorPager<GridAsset>?
    @State private var actions: CollectionMediaActions?
    @State private var selection = GridSelection()
    @State private var renaming = false
    @State private var confirmsDelete = false
    @State private var picking = false
    @State private var linking: PublicLinkTarget?

    var body: some View {
        Group {
            switch album {
            case .loading: BentoLoadingState().frame(maxWidth: .infinity, maxHeight: .infinity)
            case let .failed(problem):
                BentoErrorState(LocalizedStringKey(problem.message)) { Task { await load() } }
                    .frame(maxHeight: .infinity)
            case let .ready(value):
                if let pager, let actions {
                    MediaGridView(pager: pager, selection: selection, actions: actions, context: .album(value)) {
                        header(value)
                    } empty: {
                        BentoEmptyState("Este álbum está vacío", message: "Añade fotos de cualquier fecha. No se mueven de su sitio.",
                                        icon: .albums) {
                            BentoButton("Añadir fotos", icon: .add, variant: .primary) { picking = true }
                        }
                    }
                    .mediaActionsHost(actions)
                    .toolbar { toolbar(value) }
                    .navigationTitle(Text(verbatim: value.title))
                }
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationBarTitleDisplayMode(.inline)
        .task { await setUp() }
        .task(id: services?.live.version(.albums)) { await load() }
        .sheet(isPresented: $renaming) {
            AlbumNameSheet(title: "Cambiar nombre", action: "Guardar", initial: album.value?.title ?? "") { title in
                await update(AlbumPatchRequest(title: title))
            }
        }
        .sheet(item: $linking) { target in PublicLinkSheet(target: target) }
        .sheet(isPresented: $picking) {
            LibraryPicker(title: "Añadir fotos", action: "Añadir", excluded: Set(album.value?.assetIds ?? [])) { picked in
                picking = false
                if let value = album.value, !picked.isEmpty { actions?.add(picked, to: value) }
            }
        }
        .confirmationDialog(String(localized: "¿Eliminar «\(album.value?.title ?? "")»?"), isPresented: $confirmsDelete,
                            titleVisibility: .visible) {
            Button("Eliminar álbum", role: .destructive, action: delete)
        } message: {
            Text("Las fotos no se borran: siguen en Fotos.")
        }
    }

    private func header(_ value: AlbumResponse) -> some View {
        HStack {
            Text(verbatim: String(localized: "\(value.assetIds.count) elementos"))
                .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            if let name = value.addedBy?.name {
                Text(verbatim: "· \(String(localized: "Creado por \(name)"))")
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            Spacer()
        }
        .bentoGutters()
        .padding(.vertical, BentoSpacing.s2)
    }

    @ToolbarContentBuilder
    private func toolbar(_ value: AlbumResponse) -> some ToolbarContent {
        ToolbarItemGroup(placement: .topBarTrailing) {
            if selection.active {
                Button("Listo") { selection.end() }
            } else {
                Button { picking = true } label: { Image(systemName: CollectionsSymbol.addPhotos.rawValue) }
                    .accessibilityLabel(Text("Añadir fotos"))
                Menu {
                    Button("Seleccionar", systemImage: "checkmark.circle") { selection.begin() }
                    if let value = album.value, value.spaceId == SpaceRef.personalID, !value.assetIds.isEmpty {
                        Button("Compartir con enlace…", systemImage: "link") {
                            linking = .album(id: value.id, title: value.title, assetIDs: value.assetIds)
                        }
                    }
                    Button("Cambiar nombre", systemImage: "pencil") { renaming = true }
                    Button("Eliminar álbum", systemImage: "trash", role: .destructive) { confirmsDelete = true }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .accessibilityLabel(Text("Más opciones"))
            }
        }
    }

    private func setUp() async {
        guard let services, pager == nil else { return }
        let next = MediaFeeds.pager(MediaFeeds.timeline(services.api, filter: "album:\(albumID)", space: services.wire))
        let made = CollectionMediaActions(services: services, snackbar: snackbar)
        made.pager = next
        pager = next
        actions = made
        await load()
    }

    private func load() async {
        guard let services else { return }
        do {
            album = .ready(try await services.api.albumDetail(albumId: albumID))
            if pager?.loadedOnce == true { await pager?.refresh() }
        } catch is CancellationError {
        } catch {
            if album.value == nil { album = .failed(APIProblem(error)) }
        }
    }

    private func update(_ patch: AlbumPatchRequest) async -> String? {
        guard let services else { return nil }
        do {
            album = .ready(try await services.api.updateAlbum(albumId: albumID, body: patch))
            services.invalidations.invalidate(.albums)
            return nil
        } catch {
            return APIProblem(error).message
        }
    }

    private func delete() {
        guard let services else { return }
        Task {
            do {
                _ = try await services.api.deleteAlbum(albumId: albumID)
                services.invalidations.invalidate(.albums)
                snackbar.show(String(localized: "Álbum eliminado"))
                dismiss()
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }
}

/// "Elige fotos": the whole library to pick from, with a running count (Android's `LibraryPicker`).
struct LibraryPicker: View {
    let title: LocalizedStringKey
    let action: LocalizedStringKey
    var excluded: Set<String> = []
    let onDone: ([AssetResponse]) -> Void
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var pager: CursorPager<GridAsset>?
    @State private var picked: [String: AssetResponse] = [:]

    var body: some View {
        NavigationStack {
            Group {
                if let pager {
                    ScrollView {
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 96), spacing: 2)], spacing: 2) {
                            ForEach(pager.items.filter { !excluded.contains($0.id) }) { item in
                                let selected = picked[item.id] != nil
                                Button {
                                    if selected { picked[item.id] = nil } else { picked[item.id] = item.asset }
                                } label: {
                                    MediaTile(asset: item.asset, selected: selected, selecting: true)
                                }
                                .buttonStyle(BentoPressStyle(scale: 0.95))
                                .accessibilityLabel(Text(verbatim: MediaTile.label(item.asset)))
                                .accessibilityAddTraits(selected ? .isSelected : [])
                                .onAppear { pager.loadMoreIfNeeded(after: item) }
                            }
                        }
                        if pager.isLoading { BentoLoader(size: 24).padding() }
                    }
                    .task { await pager.loadFirstPage() }
                } else {
                    BentoLoadingState().frame(maxHeight: .infinity)
                }
            }
            .background(BentoColor.tray)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancelar") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button { onDone(Array(picked.values)) } label: {
                        Text(action) + Text(verbatim: picked.isEmpty ? "" : " (\(picked.count))")
                    }
                    .disabled(picked.isEmpty)
                }
            }
            .sensoryFeedback(.selection, trigger: picked.count)
        }
        .task {
            guard let services, pager == nil else { return }
            pager = MediaFeeds.pager(MediaFeeds.timeline(services.api, filter: "all", space: services.wire))
        }
    }
}
