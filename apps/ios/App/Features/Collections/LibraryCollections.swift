import BentoAPI
import BentoData
import BentoDesign
import QuickLook
import SwiftUI

// MARK: - Documents

/// A document found in the drive tree.
struct DocumentItem: Identifiable, Hashable {
    let id: String
    let name: String
    let mime: String
    let size: Int
    let updated: String?
    let path: String
}

enum DocumentsDigest {
    /// Every asset of the tree that is neither a photo nor a video, newest first (Android's `documentsOf`).
    static func documents(_ tree: JSONValue) -> (items: [DocumentItem], truncated: Bool) {
        var items: [DocumentItem] = []
        func walk(_ node: JSONValue) {
            if node["kind"]?.stringValue == "asset" {
                let mime = node["mime_type"]?.stringValue ?? ""
                if !mime.hasPrefix("image/"), !mime.hasPrefix("video/"), let id = node["id"]?.stringValue {
                    items.append(DocumentItem(id: id, name: node["name"]?.stringValue ?? "", mime: mime,
                                              size: node["size_bytes"]?.intValue ?? 0,
                                              updated: node["created_at"]?.stringValue,
                                              path: node["path"]?.stringValue ?? ""))
                }
            }
            for child in node["children"]?.arrayValue ?? [] { walk(child) }
        }
        if let root = tree["root"] { walk(root) }
        items.sort { ($0.updated ?? "") > ($1.updated ?? "") }
        return (items, tree["truncated"]?.boolValue ?? false)
    }
}

/// "Documentos": PDFs, documents and sheets from Archivos, opened with Quick Look.
struct CollectionDocumentsScreen: View {
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var state: Loadable<(items: [DocumentItem], truncated: Bool)> = .loading
    @State private var previewURL: URL?
    @State private var opening: String?
    @State private var sharing: [AssetResponse]?

    var body: some View {
        CollectionsPage {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                switch state {
                case .loading:
                    ForEach(0..<6, id: \.self) { _ in
                        RoundedRectangle(cornerRadius: BentoRadius.md).fill(BentoColor.sunken).frame(height: 56)
                    }
                    .accessibilityHidden(true)
                case .failed:
                    BentoErrorState("No pudimos cargar tus documentos.") { Task { await load() } }
                case let .ready(value) where value.items.isEmpty:
                    BentoEmptyState(CollectionKind.documents.emptyTitle, message: CollectionKind.documents.emptyMessage,
                                    icon: .documents) {}
                case let .ready(value):
                    if value.truncated {
                        BentoCallout(tone: .neutral,
                                     message: "Se muestran los documentos más recientes. Búscalos por nombre para ver el resto.",
                                     icon: .info) { EmptyView() }
                    }
                    BentoSection {
                        LazyVStack(spacing: 0) {
                            ForEach(Array(value.items.enumerated()), id: \.element.id) { index, item in
                                if index > 0 { BentoRowDivider(inset: 66) }
                                row(item)
                            }
                        }
                    }
                }
            }
            .padding(.top, BentoSpacing.s4)
        }
        .navigationTitle("Documentos")
        .refreshable { await load() }
        .task(id: services?.currentSpace.value.id) { await load() }
        .quickLookPreview($previewURL)
        .sheet(item: Binding(get: { sharing.map { AssetList(assets: $0) } }, set: { if $0 == nil { sharing = nil } })) {
            ShareExportSheet(assets: $0.assets)
        }
    }

    private func row(_ item: DocumentItem) -> some View {
        Button { open(item) } label: {
            HStack(spacing: 14) {
                BentoKindIcon(CollectionsFormat.fileKind(mime: item.mime, name: item.name), size: 40)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: item.name).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(2)
                    Text(verbatim: CollectionsFormat.pair(CollectionsFormat.bytes(item.size),
                                                          CollectionsFormat.shortDate(item.updated)))
                        .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
                Spacer(minLength: 0)
                if opening == item.id { BentoLoader(size: 20) }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s3)
            .contentShape(Rectangle())
        }
        .buttonStyle(CollectionsRowStyle())
        .contextMenu {
            Button("Vista previa", systemImage: "eye") { open(item) }
            Button("Compartir…", systemImage: "square.and.arrow.up") { share(item) }
        }
    }

    private func load() async {
        guard let services else { return }
        do {
            let tree = try await services.api.driveTree(path: "/", depth: 20, includeAssets: true, maxNodes: 2000,
                                                        space: services.wire)
            state = .ready(DocumentsDigest.documents(tree))
        } catch is CancellationError {
        } catch {
            if state.value == nil { state = .failed(APIProblem(error)) }
        }
    }

    /// Quick Look reads a decrypted copy in a private temporary folder.
    private func open(_ item: DocumentItem) {
        guard let services, opening == nil else { return }
        opening = item.id
        Task {
            do {
                let folder = try ShareExport.folder()
                let url = folder.appendingPathComponent(ShareExport.safeName(item.name, fallback: item.id))
                _ = try await services.binary.download(item.id, to: url)
                previewURL = url
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
            opening = nil
        }
    }

    private func share(_ item: DocumentItem) {
        guard let services else { return }
        Task {
            if let asset = try? await services.api.assetDetail(assetId: item.id) { sharing = [asset] }
        }
    }
}

private struct AssetList: Identifiable {
    let assets: [AssetResponse]
    var id: String { assets.map(\.id).joined() }
}

// MARK: - Trash

/// Who may delete an item of the trash forever (shared-spaces design: the organizer purges everything; others
/// only what they added, or what nobody recorded).
enum TrashRules {
    static func canPurge(_ item: TrashItemResponse, isOwner: Bool, me: Int?) -> Bool {
        isOwner || item.addedBy == nil || item.addedBy?.userId == me
    }

    static func daysLeft(_ item: TrashItemResponse, now: Date = .now) -> Int {
        guard let date = CollectionsFormat.date(item.purgeAt) else { return 0 }
        return max(0, Int(ceil(date.timeIntervalSince(now) / 86_400)))
    }
}

/// "Papelera": what was deleted, with days left, restore (with undo), delete forever and empty.
struct CollectionTrashScreen: View {
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pager: CursorPager<TrashItemResponse>?
    @State private var purging: [TrashItemResponse]?
    @State private var confirmsEmpty = false
    @State private var me: Int?

    var body: some View {
        CollectionsPage {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                if let pager { content(pager) } else { BentoLoadingState().frame(minHeight: 200) }
            }
            .padding(.top, BentoSpacing.s4)
        }
        .navigationTitle("Papelera")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Vaciar papelera", role: .destructive) { confirmsEmpty = true }
                    .disabled(pager?.items.isEmpty ?? true)
            }
        }
        .refreshable { await pager?.refresh() }
        .task(id: services?.currentSpace.value.id) { await setUp() }
        .task(id: services?.live.version(.trash)) { if pager?.loadedOnce == true { await pager?.refresh() } }
        .confirmationDialog("¿Eliminar para siempre?",
                            isPresented: Binding(get: { purging != nil }, set: { if !$0 { purging = nil } }),
                            titleVisibility: .visible, presenting: purging) { items in
            Button("Eliminar para siempre", role: .destructive) { purge(items) }
        } message: { _ in
            Text("Se borrará de tu nube y de todos tus dispositivos. No se puede deshacer.")
        }
        .confirmationDialog("¿Vaciar la papelera?", isPresented: $confirmsEmpty, titleVisibility: .visible) {
            Button("Vaciar papelera", role: .destructive, action: empty)
        } message: {
            let items = pager?.items ?? []
            Text(verbatim: String(localized: "Se eliminarán para siempre \(items.count) elementos (\(CollectionsFormat.bytes(items.reduce(0) { $0 + $1.sizeBytes }))). No se puede deshacer."))
        }
    }

    @ViewBuilder
    private func content(_ pager: CursorPager<TrashItemResponse>) -> some View {
        if pager.items.isEmpty {
            if case let .failed(problem) = pager.phase {
                BentoErrorState(LocalizedStringKey(problem.message), title: "No pudimos abrir la papelera.") {
                    Task { await pager.refresh() }
                }
            } else if pager.loadedOnce {
                BentoEmptyState("La papelera está vacía",
                                message: "Lo que elimines se queda aquí 30 días antes de borrarse para siempre.",
                                icon: .trash) {}
            } else {
                BentoLoadingState().frame(maxWidth: .infinity, minHeight: 200)
            }
        } else {
            BentoSection {
                LazyVStack(spacing: 0) {
                    ForEach(Array(pager.items.enumerated()), id: \.element.id) { index, item in
                        if index > 0 { BentoRowDivider(inset: 76) }
                        row(item)
                            .onAppear { pager.loadMoreIfNeeded(after: item) }
                            .transition(.asymmetric(insertion: .opacity,
                                                    removal: .move(edge: .leading).combined(with: .opacity)))
                    }
                }
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: pager.items.map(\.id))
            }
            if pager.phase == .loadingMore { BentoLoader(size: 24).frame(maxWidth: .infinity) }
        }
    }

    private func row(_ item: TrashItemResponse) -> some View {
        let days = TrashRules.daysLeft(item)
        let isOwner = services?.spaces.currentSpace?.isOwner ?? true
        let canPurge = TrashRules.canPurge(item, isOwner: isOwner, me: me)
        return HStack(spacing: BentoSpacing.s3) {
            Group {
                if item.thumbnailUrl != nil {
                    BentoAsyncImage(.thumbnail(item.id)) { phase in BentoThumbnail(image: phase.image) { EmptyView() } }
                } else {
                    BentoKindIcon(CollectionsFormat.fileKind(mime: "", name: item.name), size: 48)
                }
            }
            .frame(width: 48, height: 48)
            .clipShape(BentoShape.rounded(BentoRadius.sm))
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: item.name).bentoFont(.body).lineLimit(1)
                Text(verbatim: days == 0 ? String(localized: "Se eliminará hoy")
                    : String(localized: "Se eliminará en \(days) días"))
                    .bentoFont(.metadata)
                    .foregroundStyle(days <= 3 ? BentoColor.warningInk : BentoColor.inkMuted)
                if let by = item.deletedBy?.name, services?.currentSpace.value.isPersonal == false {
                    Text(verbatim: String(localized: "Lo eliminó \(by)")).bentoFont(.caption)
                        .foregroundStyle(BentoColor.inkSubtle)
                }
            }
            Spacer(minLength: 0)
            BentoButton("Restaurar", size: .small) { restore([item]) }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .contextMenu {
            Button("Restaurar", systemImage: CollectionsSymbol.restore.rawValue) { restore([item]) }
            if canPurge {
                Button("Eliminar para siempre", systemImage: "trash", role: .destructive) { purging = [item] }
            }
        }
        .swipeActionsCompat(canPurge: canPurge, restore: { restore([item]) }, purge: { purging = [item] })
    }

    private func setUp() async {
        guard let services else { return }
        let api = services.api
        let space = services.wire
        let next = CursorPager<TrashItemResponse>(pageSize: PageSizes.list) { cursor, limit in
            let page = try await api.listTrash(cursor: cursor, limit: limit, space: space)
            return CursorPage(items: page.items, nextCursor: page.nextCursor)
        }
        pager = next
        await next.loadFirstPage()
        if let sharedID = services.currentSpace.value.sharedID,
           let members = try? await api.listSpaceMembers(spaceId: sharedID).items {
            me = members.first(where: \.me)?.userId
        }
    }

    private func restore(_ items: [TrashItemResponse]) {
        guard let services else { return }
        let ids = items.map(\.id)
        pager?.remove(ids: Set(ids))
        Task {
            do {
                _ = try await services.api.restoreTrash(body: TrashIdsRequest(ids: ids))
                services.invalidations.invalidate(.timeline, .drive, .albums)
                snackbar.showUndo(String(localized: "Se restauró en su lugar")) {
                    Task {
                        _ = try? await services.api.bulkPhotoAction(body: PhotoBulkRequest(action: "trash", assetIds: ids))
                        services.invalidations.invalidate(.timeline, .drive, .trash)
                        await pager?.refresh()
                    }
                }
            } catch {
                await pager?.refresh()
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    private func purge(_ items: [TrashItemResponse]) {
        guard let services else { return }
        let ids = items.map(\.id)
        pager?.remove(ids: Set(ids))
        Task {
            do {
                _ = try await services.api.purgeTrash(body: TrashIdsRequest(ids: ids))
                snackbar.show(String(localized: "Se eliminó para siempre"))
            } catch {
                await pager?.refresh()
                let problem = APIProblem(error)
                snackbar.show(problem.code == "space_purge_not_allowed"
                    ? String(localized: "Solo quien organiza el espacio puede eliminar para siempre lo que añadieron otros.")
                    : problem.message, tone: .danger)
            }
        }
    }

    private func empty() {
        guard let services else { return }
        Task {
            do {
                let result = try await services.api.emptyTrash(space: services.wire)
                let kept = result["kept"]?.intValue ?? 0
                snackbar.show(kept > 0
                    ? String(localized: "Se vació lo que podías eliminar. Quedan \(kept) elementos que añadieron otras personas.")
                    : String(localized: "La papelera quedó vacía"))
                await pager?.refresh()
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }
}

private extension View {
    /// Rows of a `LazyVStack` have no swipe actions; the actions are in the context menu and in accessibility.
    func swipeActionsCompat(canPurge: Bool, restore: @escaping () -> Void, purge: @escaping () -> Void) -> some View {
        accessibilityAction(named: Text("Restaurar"), restore)
            .accessibilityActions {
                if canPurge { Button("Eliminar para siempre", action: purge) }
            }
    }
}
