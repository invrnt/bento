import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// An item of a media grid, with the day it is grouped under (timelines) or none (flat lists).
struct GridAsset: Identifiable, Sendable, Hashable {
    let asset: AssetResponse
    let day: String?

    var id: String { asset.id }
}

enum MediaFeeds {
    /// `GET /photos/timeline?filter=`: favorites, videos, screenshots, `album:<id>`, `person:<id>`.
    static func timeline(_ api: BentoEndpoints, filter: String, space: String?) -> CursorPager<GridAsset>.Fetch {
        { cursor, limit in
            let page = try await api.photosTimeline(cursor: cursor, limit: limit, filter: filter, space: space)
            let items = page.groups.flatMap { group in group.assets.map { GridAsset(asset: $0, day: group.date) } }
            return CursorPage(items: items, nextCursor: page.nextCursor)
        }
    }

    @MainActor static func pager(_ fetch: @escaping CursorPager<GridAsset>.Fetch) -> CursorPager<GridAsset> {
        CursorPager(pageSize: PageSizes.grid, prefetchDistance: 40, fetch: fetch)
    }
}

/// Consecutive items of the same day, in order (the pinned headers of the grid).
struct GridDay: Identifiable {
    let id: String
    let title: String?
    let items: [GridAsset]

    static func group(_ items: [GridAsset]) -> [GridDay] {
        var days: [GridDay] = []
        var current: [GridAsset] = []
        var key: String?
        func flush() {
            guard let first = current.first else { return }
            let title = key.flatMap(CollectionsFormat.day).map { $0.formatted(date: .complete, time: .omitted) }
            days.append(GridDay(id: "\(key ?? "all")-\(first.id)", title: title, items: current))
        }
        for item in items {
            let day = item.day.map { String($0.prefix(10)) }
            if day != key, !current.isEmpty {
                flush()
                current = []
            }
            key = day
            current.append(item)
        }
        flush()
        return days
    }
}

/// Selection of a grid: long press or "Seleccionar" starts it, a tap toggles, and it ends when empty.
@MainActor
@Observable
final class GridSelection {
    var active = false
    var ids: Set<String> = []

    func toggle(_ id: String) {
        if ids.contains(id) { ids.remove(id) } else { ids.insert(id) }
        if ids.isEmpty { active = false }
    }

    func begin(with id: String? = nil) {
        active = true
        if let id { ids.insert(id) }
    }

    func end() {
        active = false
        ids = []
    }
}

/// A grid of photos and videos grouped by day, paged, with selection, context menus and the viewer
/// (Android's `MediaGrid`). The page scrolls itself; `header` goes above the first day.
struct MediaGridView<Header: View, Empty: View>: View {
    let pager: CursorPager<GridAsset>
    let selection: GridSelection
    let actions: CollectionMediaActions
    var context: MediaActionContext = .library
    @ViewBuilder let header: () -> Header
    @ViewBuilder let empty: () -> Empty
    @Environment(\.assetViewerOpener) private var externalViewer
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var viewer: AssetViewerRequest?
    @Namespace private var zoom

    private let columns = [GridItem(.adaptive(minimum: 96, maximum: 180), spacing: 2)]

    var body: some View {
        ScrollView {
            header()
            content
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .refreshable { await pager.refresh() }
        .task { await pager.loadFirstPage() }
        .safeAreaInset(edge: .bottom) {
            if selection.active {
                MediaSelectionBar(selection: selection, assets: selectedAssets, actions: actions, context: context)
                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
            }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: selection.active)
        .bentoHaptic(.longPress, trigger: selection.active)
        .fullScreenCover(item: $viewer) { request in
            AssetViewer(request: request, actions: actions, context: context)
                .viewerZoom(id: request.startID, in: zoom)
        }
    }

    private var selectedAssets: [AssetResponse] {
        pager.items.filter { selection.ids.contains($0.id) }.map(\.asset)
    }

    @ViewBuilder
    private var content: some View {
        if pager.items.isEmpty {
            switch pager.phase {
            case let .failed(problem):
                BentoErrorState(LocalizedStringKey(problem.message)) { Task { await pager.refresh() } }
                    .padding(.top, BentoSpacing.s10)
            case .idle, .loadingFirstPage, .refreshing:
                if !pager.loadedOnce { skeleton } else { empty().bentoGutters().padding(.top, BentoSpacing.s6) }
            default:
                empty().bentoGutters().padding(.top, BentoSpacing.s6)
            }
        } else {
            LazyVGrid(columns: columns, spacing: 2, pinnedViews: [.sectionHeaders]) {
                ForEach(GridDay.group(pager.items)) { day in
                    Section {
                        ForEach(day.items) { item in
                            tile(item)
                                .onAppear { pager.loadMoreIfNeeded(after: item) }
                        }
                    } header: {
                        if let title = day.title {
                            Text(verbatim: title)
                                .bentoFont(.labelStrong)
                                .foregroundStyle(BentoColor.ink)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, BentoSpacing.s4)
                                .padding(.vertical, BentoSpacing.s2)
                                .background(BentoColor.tray.opacity(0.94))
                                .accessibilityAddTraits(.isHeader)
                        }
                    }
                }
            }
            if pager.phase == .loadingMore {
                BentoLoader(size: 24).frame(maxWidth: .infinity).padding(BentoSpacing.s4)
            } else if case .failed = pager.phase {
                BentoButton("Reintentar", icon: .retry) { Task { await pager.loadMore() } }
                    .frame(maxWidth: .infinity).padding(BentoSpacing.s4)
            }
        }
    }

    private var skeleton: some View {
        LazyVGrid(columns: columns, spacing: 2) {
            ForEach(0..<18, id: \.self) { index in
                Rectangle().fill(BentoColor.sunken)
                    .aspectRatio(1, contentMode: .fit)
                    .opacity(reduceMotion ? 0.7 : 0.5 + 0.5 * Double((index * 7) % 5) / 5)
            }
        }
        .accessibilityElement()
        .accessibilityLabel(Text("Cargando"))
    }

    private func tile(_ item: GridAsset) -> some View {
        let asset = item.asset
        let selected = selection.ids.contains(asset.id)
        return Button {
            if selection.active { selection.toggle(asset.id) } else { open(asset) }
        } label: {
            MediaTile(asset: asset, selected: selected, selecting: selection.active)
        }
        .buttonStyle(BentoPressStyle(scale: 0.96))
        .viewerZoomSource(id: asset.id, in: zoom)
        .contextMenu {
            if !selection.active {
                MediaContextMenu(assets: [asset], actions: actions, context: context) {
                    selection.begin(with: asset.id)
                }
            }
        } preview: {
            MediaPreview(asset: asset)
        }
        .accessibilityLabel(Text(verbatim: MediaTile.label(asset)))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text("Seleccionar")) { selection.begin(with: asset.id) }
    }

    private func open(_ asset: AssetResponse) {
        let request = AssetViewerRequest(assets: pager.items.map(\.asset), startID: asset.id)
        if externalViewer?(request) == true { return }
        viewer = request
    }
}

/// One square of the grid: the micro-thumbnail over its thumbhash, with favorite and video marks.
struct MediaTile: View {
    let asset: AssetResponse
    var selected = false
    var selecting = false

    var body: some View {
        BentoAsyncImage(.thumbnail(asset)) { phase in
            BentoThumbnail(image: phase.image, thumbhash: asset.thumbhash, isSelected: selected,
                           selectionMode: selecting) {
                ZStack(alignment: .bottomLeading) {
                    Color.clear
                    if CollectionsFormat.isVideo(asset) {
                        BentoVideoBadge(duration: CollectionsFormat.duration(asset.durationMs))
                            .padding(BentoSpacing.s1)
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                    }
                    if asset.favorite {
                        BentoFavoriteMark(isFavorite: true, size: .dense, onMedia: true).padding(BentoSpacing.s1)
                    }
                }
            }
        }
    }

    static func label(_ asset: AssetResponse) -> String {
        let kind = CollectionsFormat.isVideo(asset) ? String(localized: "Video") : String(localized: "Foto")
        let date = CollectionsFormat.longDate(asset.takenAt ?? asset.createdAt)
        let favorite = asset.favorite ? String(localized: "favorito") : nil
        return [kind, date, favorite].compactMap { $0 }.joined(separator: ", ")
    }
}

/// The context menu's preview: the photo at its own shape.
struct MediaPreview: View {
    let asset: AssetResponse

    var body: some View {
        let ratio = CGFloat(asset.width ?? 1) / CGFloat(max(asset.height ?? 1, 1))
        BentoAsyncImage(.preview(asset.id, version: asset.thumbnailEtag)) { phase in
            if let image = phase.image {
                image.resizable().aspectRatio(contentMode: .fit)
            } else {
                BentoAsyncImage(.thumbnail(asset)) { small in
                    (small.image ?? Image(systemName: "photo")).resizable().aspectRatio(contentMode: .fit)
                }
            }
        }
        .frame(idealWidth: 320, idealHeight: 320 / max(ratio, 0.3))
    }
}

/// The floating bar of a selection: count, and what can be done with all of it.
struct MediaSelectionBar: View {
    let selection: GridSelection
    let assets: [AssetResponse]
    let actions: CollectionMediaActions
    let context: MediaActionContext

    var body: some View {
        HStack(spacing: BentoSpacing.s1) {
            BentoIconButton(.close, label: "Cancelar selección") { selection.end() }
            Text(verbatim: String(localized: "\(selection.ids.count) seleccionados"))
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.onLacquer)
                .contentTransition(.numericText())
                .frame(maxWidth: .infinity, alignment: .leading)
            let allFavorite = !assets.isEmpty && assets.allSatisfy(\.favorite)
            BentoIconButton(allFavorite ? .heartFilled : .heart,
                            label: allFavorite ? "Quitar de favoritos" : "Añadir a favoritos") {
                actions.setFavorite(assets, !allFavorite)
                selection.end()
            }
            BentoIconButton(.albums, label: "Añadir a un álbum") { actions.addToAlbum(assets) { selection.end() } }
            BentoIconButton(.share, label: "Compartir") { actions.share(assets) }
            if case let .album(album) = context {
                BentoIconButton(.remove, label: "Quitar del álbum") {
                    actions.removeFromAlbum(album, assets)
                    selection.end()
                }
            }
            BentoIconButton(.delete, label: "Enviar a la papelera") {
                actions.trash(assets)
                selection.end()
            }
        }
        .tint(BentoColor.onLacquer)
        .foregroundStyle(BentoColor.onLacquer)
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.vertical, BentoSpacing.s1)
        .background(BentoColor.lacquer, in: Capsule())
        .bentoShadow(.lg, in: Capsule(), fill: BentoColor.lacquer)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.bottom, BentoSpacing.s2)
        .disabled(assets.isEmpty)
    }
}

extension View {
    /// The tile zooms into the viewer on iOS 18; earlier systems use the standard cover.
    @ViewBuilder
    func viewerZoomSource(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) { matchedTransitionSource(id: id, in: namespace) } else { self }
    }

    @ViewBuilder
    func viewerZoom(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) { navigationTransition(.zoom(sourceID: id, in: namespace)) } else { self }
    }
}
