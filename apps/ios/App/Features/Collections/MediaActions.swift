import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Where a grid is shown: some actions only make sense there (cover and removal in an album).
enum MediaActionContext: Equatable {
    case library
    case album(AlbumResponse)
    case person(String)
}

/// What can be done with photos and videos from Colecciones (Android's `CollectionMediaActions`): favorite, trash with undo,
/// albums, the share sheet, Telegram and public links. Sheets are shown by `.mediaActionsHost(_:)`.
@MainActor
@Observable
final class CollectionMediaActions {
    var addingToAlbum: [AssetResponse]?
    var sendingToTelegram: AssetResponse?
    var linking: PublicLinkTarget?
    var sharing: [AssetResponse]?
    @ObservationIgnored weak var pager: CursorPager<GridAsset>?
    @ObservationIgnored private var afterAlbum: (() -> Void)?
    @ObservationIgnored private let services: CollectionsServices
    @ObservationIgnored private let snackbar: BentoSnackbarCenter

    init(services: CollectionsServices, snackbar: BentoSnackbarCenter) {
        self.services = services
        self.snackbar = snackbar
    }

    private var api: BentoEndpoints { services.api }

    func setFavorite(_ assets: [AssetResponse], _ favorite: Bool) {
        let ids = assets.map(\.id)
        for id in ids { pager?.update(id) { GridAsset(asset: $0.asset.with(favorite: favorite), day: $0.day) } }
        Task {
            do {
                if ids.count == 1 {
                    _ = try await api.setPhotoFavorite(assetId: ids[0], body: FavoriteRequest(favorite: favorite))
                } else {
                    _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: favorite ? "favorite" : "unfavorite",
                                                                             assetIds: ids))
                }
                services.invalidations.invalidate(.timeline, .albums)
            } catch {
                for id in ids {
                    pager?.update(id) { GridAsset(asset: $0.asset.with(favorite: !favorite), day: $0.day) }
                }
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    /// Moves to the trash at once, with "Deshacer" restoring them.
    func trash(_ assets: [AssetResponse]) {
        let ids = assets.map(\.id)
        guard !ids.isEmpty else { return }
        pager?.remove(ids: Set(ids))
        Task {
            do {
                _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: "trash", assetIds: ids))
                services.invalidations.invalidate(.timeline, .albums, .trash, .drive)
                let text = ids.count == 1 ? String(localized: "Enviado a la papelera")
                    : String(localized: "\(ids.count) elementos enviados a la papelera")
                snackbar.showUndo(text) { [weak self] in self?.restore(ids) }
            } catch {
                await pager?.refresh()
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    private func restore(_ ids: [String]) {
        Task {
            _ = try? await api.restoreTrash(body: TrashIdsRequest(ids: ids))
            services.invalidations.invalidate(.timeline, .albums, .trash, .drive)
            await pager?.refresh()
        }
    }

    func addToAlbum(_ assets: [AssetResponse], then done: (() -> Void)? = nil) {
        afterAlbum = done
        addingToAlbum = assets
    }

    /// After the album sheet: adds them to `album`, saying where they went.
    func add(_ assets: [AssetResponse], to album: AlbumResponse) {
        addingToAlbum = nil
        afterAlbum?()
        afterAlbum = nil
        Task {
            do {
                if assets.count == 1 {
                    _ = try await api.addAlbumItem(albumId: album.id, body: AlbumItemRequest(assetId: assets[0].id))
                } else {
                    _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: "add_to_album", albumId: album.id,
                                                                             assetIds: assets.map(\.id)))
                }
                services.invalidations.invalidate(.albums, .timeline)
                snackbar.show(String(localized: "Añadido a «\(album.title)»"), tone: .success)
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    func removeFromAlbum(_ album: AlbumResponse, _ assets: [AssetResponse]) {
        let ids = assets.map(\.id)
        pager?.remove(ids: Set(ids))
        Task {
            do {
                for id in ids { _ = try await api.removeAlbumItem(albumId: album.id, assetId: id) }
                services.invalidations.invalidate(.albums)
                let text = ids.count == 1 ? String(localized: "Quitado del álbum")
                    : String(localized: "\(ids.count) elementos quitados del álbum")
                snackbar.showUndo(text) { [weak self] in
                    guard let self else { return }
                    Task {
                        _ = try? await self.api.bulkPhotoAction(body: PhotoBulkRequest(action: "add_to_album",
                                                                                      albumId: album.id, assetIds: ids))
                        self.services.invalidations.invalidate(.albums)
                        await self.pager?.refresh()
                    }
                }
            } catch {
                await pager?.refresh()
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    /// The cover is this phone's choice for the album (the engine keeps it per device).
    func setCover(_ album: AlbumResponse, _ asset: AssetResponse) {
        Task {
            do {
                _ = try await api.updateAlbum(albumId: album.id, body: AlbumPatchRequest(coverAssetId: asset.id))
                services.invalidations.invalidate(.albums)
                snackbar.show(String(localized: "Portada cambiada"), tone: .success)
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    func share(_ assets: [AssetResponse]) { sharing = assets }
    func sendToTelegram(_ asset: AssetResponse) { sendingToTelegram = asset }
    func createLink(_ asset: AssetResponse) { linking = .asset(asset) }

    /// Public links exist for the photo types a browser shows (not videos or originals yet).
    func canLink(_ asset: AssetResponse) -> Bool {
        PublicLinkTarget.asset(asset).isSupported
    }
}

extension AssetResponse {
    func with(favorite: Bool) -> AssetResponse {
        var copy = self
        copy.favorite = favorite
        return copy
    }
}

/// The actions of one item (or the start of a selection) for a context menu.
struct MediaContextMenu: View {
    let assets: [AssetResponse]
    let actions: CollectionMediaActions
    let context: MediaActionContext
    var onSelect: (() -> Void)?

    var body: some View {
        if let asset = assets.first {
            Button(asset.favorite ? "Quitar de favoritos" : "Añadir a favoritos",
                   systemImage: asset.favorite ? "heart.slash" : "heart") { actions.setFavorite(assets, !asset.favorite) }
            Button("Añadir a un álbum", systemImage: "rectangle.stack.badge.plus") { actions.addToAlbum(assets) }
            Button("Compartir…", systemImage: "square.and.arrow.up") { actions.share(assets) }
            Button("Enviar por Telegram", systemImage: "paperplane") { actions.sendToTelegram(asset) }
            if actions.canLink(asset) {
                Button("Crear enlace público", systemImage: "link") { actions.createLink(asset) }
            }
            if case let .album(album) = context {
                Divider()
                Button("Usar como portada en este teléfono", systemImage: CollectionsSymbol.cover.rawValue) {
                    actions.setCover(album, asset)
                }
                Button("Quitar del álbum", systemImage: "minus.circle") { actions.removeFromAlbum(album, assets) }
            }
            if let onSelect {
                Divider()
                Button("Seleccionar", systemImage: "checkmark.circle", action: onSelect)
            }
            Divider()
            Button("Enviar a la papelera", systemImage: "trash", role: .destructive) { actions.trash(assets) }
        }
    }
}

private struct MediaActionsHost: ViewModifier {
    @Bindable var actions: CollectionMediaActions

    func body(content: Content) -> some View {
        content
            .sheet(item: Binding(get: { actions.addingToAlbum.map(AssetBatch.init) },
                                 set: { if $0 == nil { actions.addingToAlbum = nil } })) { batch in
                AddToAlbumSheet(assets: batch.assets) { album in actions.add(batch.assets, to: album) }
            }
            .sheet(item: $actions.sendingToTelegram) { asset in TelegramSendSheet(asset: asset) }
            .sheet(item: $actions.linking) { target in PublicLinkSheet(target: target) }
            .sheet(item: Binding(get: { actions.sharing.map(AssetBatch.init) },
                                 set: { if $0 == nil { actions.sharing = nil } })) { batch in
                ShareExportSheet(assets: batch.assets)
            }
    }
}

private struct AssetBatch: Identifiable {
    let assets: [AssetResponse]
    var id: String { assets.map(\.id).joined(separator: ",") }
}

extension View {
    /// Shows the sheets `actions` asks for (albums, Telegram, public links, the share sheet).
    func mediaActionsHost(_ actions: CollectionMediaActions) -> some View {
        modifier(MediaActionsHost(actions: actions))
    }
}
