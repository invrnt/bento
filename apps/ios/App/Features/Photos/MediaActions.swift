import BentoAPI
import BentoData
import BentoDesign
import Foundation
import Observation
import Photos

/// The media actions shared by Fotos, the viewer and other grids (Android's `MediaActions`): optimistic favorites and
/// trash with undo, albums, moves, date edits, rotation, plaintext exports (share, save to Photos) and Telegram sends.
/// Messages go to the screen's snackbar center; `busy` is on while a decrypted copy is being prepared.
@MainActor
@Observable
final class MediaActions {
    /// The plaintext disclosure waiting for an answer (the screen shows `PhotosDisclosureSheet`).
    var pendingDisclosure: Disclosure?
    /// Files ready for the system share sheet.
    var shareItems: ShareItems?
    private(set) var busy = false

    @ObservationIgnored weak var snackbar: BentoSnackbarCenter?
    @ObservationIgnored private let services: PhotosServices
    @ObservationIgnored private var pendingExport: (@MainActor () -> Void)?
    /// Called with the ids that left the screen (the viewer moves on, the selection drops them).
    @ObservationIgnored var onTrashed: (@MainActor ([String]) -> Void)?

    init(services: PhotosServices) {
        self.services = services
    }

    private var api: BentoEndpoints { services.api }
    private var overlay: AssetOverlay { services.overlay }

    // MARK: Favorites

    func favorite(_ assets: [AssetResponse], _ on: Bool) {
        let changed = assets.filter { overlay.apply($0).favorite != on }
        guard !changed.isEmpty else { return }
        for asset in changed { overlay.patch(asset) { $0.favorite = on } }
        let ids = changed.map(\.id)
        let action = on ? PhotoBulkAction.favorite : PhotoBulkAction.unfavorite
        let back = on ? PhotoBulkAction.unfavorite : PhotoBulkAction.favorite
        Task {
            do {
                _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: action, assetIds: ids))
                settled(.timeline, .albums, .search)
                if assets.count > 1 {
                    undoable(on ? String(localized: "Se añadieron a favoritos")
                        : String(localized: "Se quitaron de favoritos")) { [self] in
                        for asset in changed { overlay.patch(asset) { $0.favorite = !on } }
                        _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: back, assetIds: ids))
                        settled(.timeline, .albums, .search)
                    }
                }
            } catch {
                overlay.clear(ids)
                failed()
            }
        }
    }

    func favorite(_ selection: SelectionSnapshot, _ on: Bool) {
        guard selection.hasUnloaded else { return favorite(selection.explicit, on) }
        let action = on ? PhotoBulkAction.favorite : PhotoBulkAction.unfavorite
        let back = on ? PhotoBulkAction.unfavorite : PhotoBulkAction.favorite
        Task {
            do {
                try await bulk(selection, PhotoBulkRequest(action: action))
                settled(.timeline, .albums, .search)
                undoable(on ? String(localized: "Se añadieron a favoritos")
                    : String(localized: "Se quitaron de favoritos")) { [self] in
                    try await bulk(selection, PhotoBulkRequest(action: back))
                    settled(.timeline, .albums, .search)
                }
            } catch {
                failed()
            }
        }
    }

    // MARK: Trash

    func trash(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        overlay.hide(ids)
        onTrashed?(ids)
        Task {
            do {
                _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(action: PhotoBulkAction.trash, assetIds: ids))
                settled(.timeline, .drive, .trash, .search, .albums)
                let message = ids.count == 1 ? String(localized: "Se movió a la papelera")
                    : String(localized: "Se movieron \(ids.count) elementos a la papelera")
                undoable(message) { [self] in
                    _ = try await api.restoreTrash(body: TrashIdsRequest(ids: ids))
                    overlay.unhide(ids)
                    settled(.timeline, .drive, .trash, .search, .albums)
                }
            } catch {
                overlay.unhide(ids)
                failed()
            }
        }
    }

    func trash(_ selection: SelectionSnapshot) {
        guard selection.hasUnloaded else { return trash(selection.explicitIDs) }
        overlay.hide(selection.explicitIDs)
        onTrashed?(selection.explicitIDs)
        Task {
            do {
                try await bulk(selection, PhotoBulkRequest(action: PhotoBulkAction.trash))
                settled(.timeline, .drive, .trash, .search, .albums)
                message(String(localized: "Se movieron \(selection.count) elementos a la papelera"))
            } catch {
                overlay.unhide(selection.explicitIDs)
                failed()
            }
        }
    }

    // MARK: Albums and folders

    func addToAlbum(_ album: AlbumResponse, _ selection: SelectionSnapshot) {
        Task {
            do {
                if selection.hasUnloaded {
                    try await bulk(selection, PhotoBulkRequest(action: PhotoBulkAction.addToAlbum, albumId: album.id))
                    settled(.timeline, .albums)
                    message(String(localized: "Añadido a «\(album.title)»"))
                    return
                }
                let before = Set(try await api.albumDetail(albumId: album.id).assetIds)
                let added = selection.explicitIDs.filter { !before.contains($0) }
                if !added.isEmpty {
                    _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(
                        action: PhotoBulkAction.addToAlbum, albumId: album.id, assetIds: added
                    ))
                }
                settled(.timeline, .albums)
                undoable(String(localized: "Añadido a «\(album.title)»")) { [self] in
                    for id in added { _ = try await api.removeAlbumItem(albumId: album.id, assetId: id) }
                    settled(.timeline, .albums)
                }
            } catch {
                failed()
            }
        }
    }

    func createAlbum(_ title: String, _ selection: SelectionSnapshot) {
        Task {
            do {
                let album = try await api.createAlbum(body: AlbumCreateRequest(
                    spaceId: services.space.wire(), title: title
                ))
                if selection.hasUnloaded {
                    try await bulk(selection, PhotoBulkRequest(action: PhotoBulkAction.addToAlbum, albumId: album.id))
                } else if !selection.explicit.isEmpty {
                    _ = try await api.bulkPhotoAction(body: PhotoBulkRequest(
                        action: PhotoBulkAction.addToAlbum, albumId: album.id, assetIds: selection.explicitIDs
                    ))
                }
                settled(.timeline, .albums)
                message(String(localized: "Añadido a «\(album.title)»"))
            } catch {
                failed()
            }
        }
    }

    func move(_ selection: SelectionSnapshot, folderID: String?, folderName: String) {
        Task {
            do {
                if selection.hasUnloaded {
                    try await bulk(selection, PhotoBulkRequest(action: PhotoBulkAction.move, folderId: folderID))
                    settled(.timelineContent, .drive, .search)
                    message(String(localized: "Movido a «\(folderName)»"))
                    return
                }
                let previous = selection.explicit.map { ($0.id, $0.folderId) }
                for asset in selection.explicit {
                    _ = try await api.moveDriveAsset(assetId: asset.id, body: AssetMoveRequest(folderId: folderID))
                }
                settled(.timelineContent, .drive, .search)
                undoable(String(localized: "Movido a «\(folderName)»")) { [self] in
                    for (id, folder) in previous {
                        _ = try await api.moveDriveAsset(assetId: id, body: AssetMoveRequest(folderId: folder))
                    }
                    settled(.timelineContent, .drive, .search)
                }
            } catch {
                failed()
            }
        }
    }

    // MARK: Dates, rotation, names

    /// `Editar fecha y hora` for a selection: shift every capture time, or set them all to one moment.
    func editDates(_ selection: SelectionSnapshot, _ result: EditDateResult) {
        let request: PhotoBulkRequest
        var inverse: PhotoBulkRequest?
        switch result {
        case let .shift(minutes):
            request = PhotoBulkRequest(action: PhotoBulkAction.shiftDate, deltaMinutes: minutes)
            inverse = PhotoBulkRequest(action: PhotoBulkAction.shiftDate, deltaMinutes: -minutes)
        case let .set(takenLocal, offset):
            request = PhotoBulkRequest(action: PhotoBulkAction.setDate, offsetMin: offset, takenLocal: takenLocal)
        }
        Task {
            do {
                try await bulk(selection, request)
                settled(.timeline, .search, .drive)
                let text = String(localized: "Se cambió la fecha de \(selection.count) fotos")
                if let inverse {
                    undoable(text) { [self] in
                        try await bulk(selection, inverse)
                        settled(.timeline, .search, .drive)
                    }
                } else {
                    message(text)
                }
            } catch {
                failed()
            }
        }
    }

    /// One photo's date (viewer): the server's answer shows at once; undo restores the previous time and zone.
    func editDate(_ asset: AssetResponse, takenLocal: String, offset: Int?) {
        let before = asset.takenLocal
        let beforeOffset = asset.takenOffsetMin
        Task {
            do {
                let updated = try await api.editPhotoDate(assetId: asset.id, body: PhotoDateRequest(
                    offsetMin: offset, takenLocal: takenLocal
                ))
                overlay.replace(updated)
                settled(.timeline, .search)
                if let before {
                    undoable(String(localized: "Se cambió la fecha")) { [self] in
                        let restored = try await api.editPhotoDate(assetId: asset.id, body: PhotoDateRequest(
                            offsetMin: beforeOffset, takenLocal: before
                        ))
                        overlay.replace(restored)
                        settled(.timeline, .search)
                    }
                } else {
                    message(String(localized: "Se cambió la fecha"))
                }
            } catch {
                failed()
            }
        }
    }

    /// Rotates 90° clockwise (metadata only, synced) with undo.
    func rotate(_ asset: AssetResponse, degrees: Int = 90) {
        overlay.patch(asset) { $0.rotation = (($0.rotation + degrees) % 360 + 360) % 360 }
        services.images.evict(assetID: asset.id)
        Task {
            do {
                let updated = try await api.rotatePhoto(assetId: asset.id, body: PhotoRotateRequest(degrees: degrees))
                overlay.replace(updated)
                settled(.timelineContent)
                undoable(String(localized: "Se giró la foto")) { [self] in
                    let back = degrees == 180 ? 180 : -degrees
                    let restored = try await api.rotatePhoto(assetId: asset.id, body: PhotoRotateRequest(degrees: back))
                    overlay.replace(restored)
                    settled(.timelineContent)
                }
            } catch {
                overlay.clear([asset.id])
                failed()
            }
        }
    }

    func rename(_ asset: AssetResponse, to name: String) {
        let old = asset.filename
        overlay.patch(asset) { $0.filename = name }
        Task {
            do {
                let updated = try await api.renameDriveAsset(assetId: asset.id, body: AssetPatchRequest(name: name))
                overlay.replace(updated)
                settled(.timelineContent, .drive, .search)
                undoable(String(localized: "Se cambió el nombre")) { [self] in
                    let restored = try await api.renameDriveAsset(assetId: asset.id,
                                                                  body: AssetPatchRequest(name: old))
                    overlay.replace(restored)
                    settled(.timelineContent, .drive, .search)
                }
            } catch {
                overlay.clear([asset.id])
                failed()
            }
        }
    }

    /// `Disponible sin conexión`: pins the original (downloaded, never evicted) or unpins it. Returns the new state.
    func setOffline(_ asset: AssetResponse, pinned: Bool) async -> Bool? {
        do {
            let response = pinned ? try await api.pinAssetOffline(assetId: asset.id)
                : try await api.unpinAssetOffline(assetId: asset.id)
            overlay.patch(asset) { $0.offlinePinned = response.pinned }
            if response.pinned { message(String(localized: "Estará disponible sin conexión")) }
            settled(.timelineContent)
            return response.pinned
        } catch {
            failed()
            return nil
        }
    }

    // MARK: Telegram

    /// Sends each file to `chat`; `light` sends a video's 720p playback copy. The sheet closes at once, so a slow
    /// first send says it is on its way.
    func sendTelegram(_ assets: [AssetResponse], chat: TelegramChatResponse, light: Bool) {
        Task {
            busy = true
            defer { busy = false }
            let slow = Task { [weak self] in
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled else { return }
                self?.message(String(localized: "Enviando a «\(chat.title)»… Un video largo tarda unos minutos."))
            }
            do {
                var reused = true
                for asset in assets {
                    let version = light && MediaFormat.isVideo(asset) ? "playback" : "original"
                    let response = try await api.shareAsset(assetId: asset.id, body: ShareRequest(
                        chatId: chat.id, version: version
                    ))
                    reused = reused && response.reused
                }
                slow.cancel()
                message(reused ? String(localized: "Enviado al instante a «\(chat.title)»")
                    : String(localized: "Enviado a «\(chat.title)»"))
            } catch {
                slow.cancel()
                failed()
            }
        }
    }

    // MARK: Plaintext exports

    /// Runs `action` after the plaintext disclosure for `kind` (skipped once the person chose not to see it again).
    func export(_ kind: Disclosure, _ action: @escaping @MainActor () -> Void) {
        if services.prefs.disclosureHidden(kind) {
            action()
        } else {
            pendingExport = action
            pendingDisclosure = kind
        }
    }

    func confirmDisclosure(hideNextTime: Bool) {
        guard let kind = pendingDisclosure else { return }
        if hideNextTime { services.prefs.hideDisclosure(kind) }
        pendingDisclosure = nil
        let action = pendingExport
        pendingExport = nil
        action?()
    }

    func cancelDisclosure() {
        pendingDisclosure = nil
        pendingExport = nil
    }

    /// Decrypts the originals to temporary files and opens the share sheet (which also covers "Abrir con…").
    func share(_ assets: [AssetResponse]) {
        guard !assets.isEmpty else { return }
        Task {
            busy = true
            defer { busy = false }
            do {
                let urls = try await temporaryCopies(assets)
                shareItems = ShareItems(urls: urls)
            } catch {
                failed()
            }
        }
    }

    /// Saves decrypted copies to the person's Photos library (add-only access, asked the first time).
    func saveToPhotos(_ assets: [AssetResponse]) {
        guard !assets.isEmpty else { return }
        Task {
            let status = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
            guard status == .authorized || status == .limited else {
                message(String(localized: "Permite que Bento añada fotos en Ajustes › Bento › Fotos."), tone: .danger)
                return
            }
            busy = true
            defer { busy = false }
            do {
                let urls = try await temporaryCopies(assets)
                let pairs = zip(assets, urls).map { (MediaFormat.isVideo($0.0), $0.1) }
                try await PHPhotoLibrary.shared().performChanges {
                    for (video, url) in pairs {
                        let request = PHAssetCreationRequest.forAsset()
                        request.addResource(with: video ? .video : .photo, fileURL: url, options: nil)
                    }
                }
                cleanExports()
                message(String(localized: "Guardado en Fotos"), tone: .success)
            } catch {
                cleanExports()
                failed()
            }
        }
    }

    /// Originals streamed to `exportDirectory/<id>/<name>` (never held in memory).
    func temporaryCopies(_ assets: [AssetResponse]) async throws -> [URL] {
        var urls: [URL] = []
        for asset in assets {
            let folder = services.exportDirectory.appendingPathComponent(asset.id, isDirectory: true)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let url = folder.appendingPathComponent(Self.safeName(asset.filename))
            if !FileManager.default.fileExists(atPath: url.path) {
                _ = try await services.binary.download(asset.id, to: url)
            }
            urls.append(url)
        }
        return urls
    }

    /// After the share sheet closes: the decrypted copies go away.
    func cleanExports() {
        try? FileManager.default.removeItem(at: services.exportDirectory)
    }

    /// A file name without path separators or control characters.
    nonisolated static func safeName(_ name: String) -> String {
        let cleaned = name.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) && $0 != "/" && $0 != ":" }
        let value = String(String.UnicodeScalarView(cleaned)).trimmingCharacters(in: .whitespaces)
        return value.isEmpty || value == "." || value == ".." ? "foto" : value
    }

    // MARK: Plumbing

    /// One bulk call per server token (the explicit ids ride on the first); plain ids when there is none.
    private func bulk(_ selection: SelectionSnapshot, _ base: PhotoBulkRequest) async throws {
        if selection.ranges.isEmpty {
            var request = base
            request.assetIds = selection.explicitIDs
            _ = try await api.bulkPhotoAction(body: request)
            return
        }
        for (index, range) in selection.ranges.enumerated() {
            var request = base
            request.selectionId = range.selectionID
            request.assetIds = index == 0 ? selection.explicitIDs : []
            _ = try await api.bulkPhotoAction(body: request)
        }
    }

    private func settled(_ topics: Topic...) {
        services.invalidations.invalidate(Set(topics))
    }

    func message(_ text: String, tone: BentoSnackbarTone = .neutral) {
        snackbar?.show(text, tone: tone)
    }

    func failed() {
        message(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
    }

    /// A snackbar with `Deshacer` for 6 s; the undo runs in its own task and reports its own failure.
    private func undoable(_ text: String, undo: @escaping @MainActor () async throws -> Void) {
        snackbar?.showUndo(text) { [weak self] in
            Task { @MainActor in
                do { try await undo() } catch { self?.failed() }
            }
        }
    }
}

/// Files for the system share sheet (`Identifiable` for `.sheet(item:)`).
struct ShareItems: Identifiable {
    let id = UUID()
    let urls: [URL]
}

/// What `Editar fecha y hora` decided: one moment for every photo, or a shift of all capture times.
enum EditDateResult: Sendable {
    case set(takenLocal: String, offset: Int?)
    case shift(minutes: Int)
}
