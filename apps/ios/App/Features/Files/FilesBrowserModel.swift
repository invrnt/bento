import BentoAPI
import BentoData
import BentoDesign
import Observation
import SwiftUI
import UIKit

/// Sheets of Archivos (one at a time).
enum FilesSheet: Identifiable {
    case newFolder
    case rename(DriveItemResponse)
    case move([DriveItemResponse])
    case details(DriveItemResponse)
    case telegram(AssetResponse)
    case offline(DriveItemResponse)

    var id: String {
        switch self {
        case .newFolder: "new-folder"
        case let .rename(item): "rename-\(item.id)"
        case let .move(items): "move-\(items.map(\.id).joined(separator: ","))"
        case let .details(item): "details-\(item.id)"
        case let .telegram(asset): "telegram-\(asset.id)"
        case let .offline(item): "offline-\(item.id)"
        }
    }
}

/// How a file opens in the app: the viewer for images and videos, the readers for PDF and text, QuickLook for the
/// rest (documents, spreadsheets, presentations, archives, audio).
enum FilePreview: Identifiable, Hashable {
    case media(AssetResponse)
    case pdf(AssetResponse)
    case text(AssetResponse)
    case quickLook(AssetResponse)

    var asset: AssetResponse {
        switch self {
        case let .media(asset), let .pdf(asset), let .text(asset), let .quickLook(asset): asset
        }
    }

    var id: String { asset.id }

    static func of(_ asset: AssetResponse) -> FilePreview {
        switch FileKinds.openKind(asset) {
        case .image, .video: .media(asset)
        case .pdf: .pdf(asset)
        case .text: .text(asset)
        case .audio, .other, .folder: .quickLook(asset)
        }
    }
}

/// Archivos (Android's FilesViewModel): the folder on screen, listed completely in the remembered order, with
/// optimistic rename, move, trash, pins and favorites (each with `Deshacer` where Android has one), selection,
/// uploads into the folder, and the previews. Navigation stays inside the tab, like Android: the breadcrumb goes up.
@MainActor
@Observable
final class FilesBrowserModel {
    enum Direction { case forward, back }

    private(set) var folderID: String?
    private(set) var items: [DriveItemResponse] = []
    private(set) var breadcrumbs: [DriveBreadcrumbResponse] = []
    private(set) var loading = true
    private(set) var loadFailed = false
    private(set) var offline = false
    private(set) var truncated = false
    private(set) var sort = FolderSort()
    private(set) var direction: Direction = .forward
    var selection: Set<String> = []
    var selecting = false
    var sheet: FilesSheet?
    var preview: FilePreview?
    var busy = false
    var nameError: String?
    /// Grows with each folder created here (the `+ Nuevo` form closes on it).
    private(set) var createdFolders = 0
    /// An item "Abrir ubicación" (Buscar) asked for: selected and scrolled to once listed.
    private(set) var reveal: String?

    let services: FilesServices
    let exporter: FileExporter
    /// The space this browser belongs to: answers that arrive after a switch never land in another space.
    let space: SpaceRef
    @ObservationIgnored weak var snackbar: BentoSnackbarCenter?
    @ObservationIgnored private var loadTask: Task<Void, Never>?
    @ObservationIgnored private var pendingReveal: String?

    init(services: FilesServices) {
        self.services = services
        exporter = FileExporter(services: services)
        space = services.space.value
        sort = services.preferences.sort(for: nil)
    }

    var repository: FilesRepository { services.repository }
    var preferences: FilesPreferences { services.preferences }
    var layout: FilesLayout { preferences.layout }
    var pinned: Set<String> { preferences.pinned }
    var isRoot: Bool { folderID == nil }
    var folderName: String? { isRoot ? nil : breadcrumbs.last?.name }
    var empty: Bool { !loading && !loadFailed && items.isEmpty }
    var selectedItems: [DriveItemResponse] { items.filter { selection.contains($0.id) } }

    // MARK: Navigation

    /// The first appearance: the root, or where the person was.
    func start() {
        guard loadTask == nil, items.isEmpty else { return }
        navigate(to: folderID, direction: .forward)
    }

    func open(folderID: String?) {
        navigate(to: folderID, direction: .forward)
    }

    /// "Abrir ubicación" from Buscar: opens `folderID` and selects `itemID` there.
    func reveal(itemID: String?, in folderID: String?) {
        pendingReveal = itemID
        navigate(to: folderID, direction: .forward)
    }

    func revealShown() {
        reveal = nil
    }

    /// Up one level; false at the root.
    @discardableResult
    func up() -> Bool {
        guard !isRoot else { return false }
        let parent = breadcrumbs.count >= 2 ? breadcrumbs[breadcrumbs.count - 2].folderId : nil
        navigate(to: parent, direction: .back)
        return true
    }

    func jump(to crumb: DriveBreadcrumbResponse) {
        guard crumb.folderId != folderID else { return }
        navigate(to: crumb.folderId, direction: .back)
    }

    private func navigate(to folderID: String?, direction: Direction) {
        loadTask?.cancel()
        let cached = repository.cached(folderID, space: space)
        let sort = preferences.sort(for: folderID)
        withBentoAnimation(.settle) {
            self.direction = direction
            self.folderID = folderID
            self.sort = sort
            items = cached.map { ordered($0, sort) } ?? []
            breadcrumbs = cached?.breadcrumbs ?? breadcrumbs(towards: folderID)
            loading = cached == nil
            loadFailed = false
            truncated = cached?.truncated ?? false
            selection = []
            selecting = false
            applyReveal()
        }
        load()
    }

    /// Until the engine answers, the crumbs of the folder being opened (when it is one of the current ones).
    private func breadcrumbs(towards folderID: String?) -> [DriveBreadcrumbResponse] {
        guard let folderID else { return [] }
        if let index = breadcrumbs.firstIndex(where: { $0.folderId == folderID }) {
            return Array(breadcrumbs[...index])
        }
        if let item = items.first(where: { $0.id == folderID }) {
            return breadcrumbs + [DriveBreadcrumbResponse(folderId: item.id, name: item.name)]
        }
        return []
    }

    private func applyReveal() {
        guard let id = pendingReveal, items.contains(where: { $0.id == id }) else { return }
        pendingReveal = nil
        selection = [id]
        selecting = true
        reveal = id
    }

    // MARK: Loading

    func load(quiet: Bool = false) {
        loadTask?.cancel()
        let folderID = folderID
        let sort = sort
        if !quiet, items.isEmpty { loading = true; loadFailed = false }
        loadTask = Task {
            do {
                let listing = try await repository.listing(folderID, sort: sort, space: space)
                guard !Task.isCancelled, folderID == self.folderID else { return }
                withBentoAnimation(.state) {
                    loading = false
                    loadFailed = false
                    offline = false
                    items = ordered(listing, self.sort)
                    breadcrumbs = listing.breadcrumbs
                    truncated = listing.truncated
                    selection.formIntersection(Set(listing.items.map(\.id)))
                    applyReveal()
                }
            } catch {
                guard !Task.isCancelled, !(error is CancellationError) else { return }
                withBentoAnimation(.state) {
                    loading = false
                    loadFailed = items.isEmpty
                    offline = !services.connectivity.online
                }
            }
        }
    }

    /// Pull to refresh.
    func refresh() async {
        load(quiet: true)
        await loadTask?.value
    }

    private func ordered(_ listing: FolderListing, _ sort: FolderSort) -> [DriveItemResponse] {
        listing.sort == sort ? listing.items : sort.apply(listing.items)
    }

    // MARK: Layout and sort

    func toggleLayout() {
        withBentoAnimation(.settle) {
            preferences.setLayout(layout == .list ? .grid : .list)
        }
    }

    /// Re-sorts what is on screen at once, then lists the folder again in the engine's order.
    func setSort(_ sort: FolderSort) {
        guard sort != self.sort else { return }
        preferences.setSort(sort, for: folderID)
        withBentoAnimation(.settle) {
            self.sort = sort
            items = sort.apply(items)
        }
        load(quiet: true)
    }

    // MARK: Selection

    func beginSelection(with item: DriveItemResponse? = nil) {
        withBentoAnimation(.state) {
            selecting = true
            if let item { selection.insert(item.id) }
        }
        BentoHaptics.perform(.longPress)
    }

    func toggleSelection(_ item: DriveItemResponse) {
        withBentoAnimation(.state) {
            if selection.contains(item.id) { selection.remove(item.id) } else { selection.insert(item.id) }
        }
    }

    func selectAll() {
        withBentoAnimation(.state) { selection = Set(items.map(\.id)) }
    }

    func endSelection() {
        withBentoAnimation(.state) {
            selection = []
            selecting = false
        }
    }

    // MARK: Opening

    func open(_ item: DriveItemResponse) {
        if selecting {
            toggleSelection(item)
            return
        }
        guard let asset = item.asset, !item.isFolder else {
            open(folderID: item.id)
            return
        }
        let kind = FileKinds.openKind(asset)
        if kind.needsOriginal, !services.connectivity.online,
           !ItemBadge.opensOffline(asset, pinned: pinned) {
            sheet = .offline(item)
            return
        }
        preview = FilePreview.of(asset)
    }

    func share(_ items: [DriveItemResponse]) {
        exporter.request(.share, assets: items.compactMap(\.asset))
        endSelection()
    }

    func saveToFiles(_ items: [DriveItemResponse]) {
        exporter.request(.saveToFiles, assets: items.compactMap(\.asset))
        endSelection()
    }

    // MARK: Mutations

    func createFolder(named raw: String) {
        let name = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else {
            nameError = String(localized: "Escribe un nombre.")
            return
        }
        busy = true
        nameError = nil
        let parent = folderID
        Task {
            do {
                let folder = try await repository.createFolder(name: SafeNames.folder(name), parentID: parent,
                                                               space: space)
                busy = false
                sheet = nil
                createdFolders += 1
                message(String(localized: "Se creó «\(folder.name)»"))
                load(quiet: true)
            } catch {
                busy = false
                nameError = APIError.isConflict(error) ? String(localized: "Ya hay una carpeta con ese nombre aquí.")
                    : String(localized: "No se pudo crear la carpeta. Inténtalo otra vez.")
            }
        }
    }

    func rename(_ item: DriveItemResponse, to raw: String) {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let clean = item.isFolder ? SafeNames.folder(trimmed) : SafeNames.file(trimmed)
        guard !trimmed.isEmpty, clean != item.name else {
            sheet = nil
            return
        }
        busy = true
        nameError = nil
        replaceLocal(renamedItem(item, clean))
        Task {
            do {
                try await repository.rename(item, to: clean)
                busy = false
                sheet = nil
                let original = item
                messageWithUndo(String(localized: "Se renombró a «\(clean)»")) { [weak self] in
                    try? await self?.repository.rename(renamedItem(original, clean), to: original.name)
                    self?.load(quiet: true)
                }
            } catch {
                busy = false
                replaceLocal(item)
                nameError = APIError.isConflict(error) ? String(localized: "Ya hay una carpeta con ese nombre aquí.")
                    : String(localized: "No se pudo renombrar. Inténtalo otra vez.")
            }
        }
    }

    func trash(_ targets: [DriveItemResponse]) {
        guard !targets.isEmpty else { return }
        endSelection()
        sheet = nil
        hideLocal(Set(targets.map(\.id)))
        Task {
            var done: [DriveItemResponse] = []
            do {
                for item in targets {
                    try await repository.trash(item)
                    done.append(item)
                }
                let text = targets.count == 1 ? String(localized: "Se movió «\(targets[0].name)» a la papelera")
                    : String(localized: "Se movieron \(targets.count) elementos a la papelera")
                let trashed = done.map(\.id)
                messageWithUndo(text) { [weak self] in
                    try? await self?.repository.restore(trashed)
                    self?.load(quiet: true)
                }
            } catch {
                if !done.isEmpty { try? await repository.restore(done.map(\.id)) }
                load(quiet: true)
                message(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), danger: true)
            }
        }
    }

    /// `Mover aquí` from the move sheet. Folders move with `PATCH parent_id`; cycles are refused before calling.
    func move(_ targets: [DriveItemResponse], to destination: Destination) {
        if targets.contains(where: { $0.isFolder && $0.id == destination.id }) {
            message(String(localized: "Una carpeta no puede moverse dentro de sí misma."), danger: true)
            return
        }
        let from = folderID
        sheet = nil
        endSelection()
        guard destination.id != from else { return }
        preferences.rememberDestination(Destination(id: destination.id, name: destination.name, spaceID: space.id))
        hideLocal(Set(targets.map(\.id)))
        Task {
            var done: [DriveItemResponse] = []
            do {
                for item in targets {
                    if item.isFolder {
                        try await repository.moveFolder(item.id, to: destination.id)
                    } else {
                        try await repository.moveAsset(item.id, to: destination.id)
                    }
                    done.append(item)
                }
                let text = targets.count == 1 ? String(localized: "Se movió a «\(destination.name)»")
                    : String(localized: "Se movieron \(targets.count) elementos a «\(destination.name)»")
                let moved = done
                messageWithUndo(text) { [weak self] in
                    await self?.moveBack(moved, to: from)
                }
            } catch {
                await moveBack(done, to: from)
                let text = APIError.isConflict(error) ? String(localized: "Una carpeta no puede moverse dentro de sí misma.")
                    : String(localized: "No se pudo mover. Inténtalo otra vez.")
                message(text, danger: true)
            }
        }
    }

    private func moveBack(_ items: [DriveItemResponse], to folderID: String?) async {
        for item in items.reversed() {
            if item.isFolder {
                try? await repository.moveFolder(item.id, to: folderID)
            } else {
                try? await repository.moveAsset(item.id, to: folderID)
            }
        }
        load(quiet: true)
    }

    func setPinned(_ targets: [DriveItemResponse], _ value: Bool) {
        endSelection()
        sheet = nil
        for item in targets {
            guard let asset = item.asset else { continue }
            preferences.setPinned(asset.id, value)
            var changed = item
            changed.asset?.offlinePinned = value
            replaceLocal(changed)
            Task {
                do {
                    try await repository.setPinned(asset.id, value)
                    if targets.count == 1 {
                        message(value ? String(localized: "«\(asset.filename)» estará disponible sin conexión")
                            : String(localized: "«\(asset.filename)» ya no se guarda sin conexión"))
                    }
                } catch {
                    preferences.setPinned(asset.id, !value)
                    replaceLocal(item)
                    message(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), danger: true)
                }
            }
        }
    }

    func setFavorite(_ item: DriveItemResponse, _ favorite: Bool) {
        guard let asset = item.asset else { return }
        var changed = item
        changed.asset?.favorite = favorite
        replaceLocal(changed)
        Task {
            do {
                try await repository.setFavorite(asset.id, favorite)
                if favorite { message(String(localized: "Se añadió «\(asset.filename)» a favoritos")) }
            } catch {
                replaceLocal(item)
                message(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), danger: true)
            }
        }
    }

    func sendToTelegram(_ asset: AssetResponse, chat: TelegramChatResponse) {
        sheet = nil
        Task {
            let slow = Task {
                try await Task.sleep(for: .seconds(2))
                message(String(localized: "Enviando a «\(chat.title)»… Un video largo tarda unos minutos."))
            }
            do {
                let reused = try await repository.sendToTelegram(asset.id, chatID: chat.id)
                slow.cancel()
                message(reused ? String(localized: "Enviado al instante a «\(chat.title)»")
                    : String(localized: "Se envió a «\(chat.title)»"))
            } catch {
                slow.cancel()
                message(String(localized: "No se pudo enviar. Inténtalo otra vez."), danger: true)
            }
        }
    }

    // MARK: Uploads

    private var uploadTarget: UploadTarget {
        UploadTarget(folderID: folderID, spaceWire: services.space.wire(space))
    }

    /// The app moved to another space while files were being picked: nothing goes to one the screen does not name.
    private func refusedAfterSwitch() -> Bool {
        let switched = services.space.value.id != space.id
        if switched { message(String(localized: "Cambiaste de espacio y no se subió nada. Elige los archivos otra vez."), danger: true) }
        return switched
    }

    func upload(_ items: [PickedContent]) {
        guard !items.isEmpty, !refusedAfterSwitch() else { return }
        services.uploads.submit(items, to: uploadTarget)
    }

    func uploadDocuments(_ urls: [URL]) {
        upload(urls.map { PickedContent.file($0, ownsFile: true) })
    }

    func uploadMedia(_ files: [PickedMediaFile]) {
        upload(files.map { PickedContent.file($0.url, ownsFile: true) })
    }

    func uploadScan(_ pages: [UIImage]) {
        let name = SafeNames.scan(prefix: String(localized: "Escaneo"), at: .now)
        guard let url = DocumentScanner.writePDF(pages, named: name) else {
            message(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), danger: true)
            return
        }
        upload([PickedContent.file(url, ownsFile: true, name: name)])
    }

    /// `Subir una carpeta`: recreates the picked tree under the current folder.
    func uploadFolder(_ url: URL) {
        guard !refusedAfterSwitch() else { return }
        guard url.startAccessingSecurityScopedResource() else {
            message(String(localized: "No se pudo leer esa carpeta."), danger: true)
            return
        }
        let parent = folderID
        let target = uploadTarget
        let name = SafeNames.folder(url.lastPathComponent)
        message(String(localized: "Subiendo la carpeta «\(name)»…"))
        Task {
            let plan = await FolderTreeImport.plan(url)
            guard !plan.files.isEmpty else {
                url.stopAccessingSecurityScopedResource()
                message(String(localized: "No se pudo leer esa carpeta."), danger: true)
                return
            }
            do {
                let base = try await repository.path(of: parent)
                var folderOf: [[String]: String] = [:]
                var batches: [String: [PickedContent]] = [:]
                for file in plan.files {
                    let folder: String
                    if let known = folderOf[file.segments] {
                        folder = known
                    } else {
                        let path = file.segments.reduce(base) { FilesRepository.child($0, $1) }
                        guard let made = try await repository.ensureFolder(path, space: space) else {
                            throw APIError.decoding("folder id missing")
                        }
                        folderOf[file.segments] = made
                        folder = made
                    }
                    batches[folder, default: []].append(PickedContent.file(file.url, ownsFile: false, scope: url))
                }
                for (folder, entries) in batches {
                    services.uploads.submit(entries, to: UploadTarget(folderID: folder, spaceWire: target.spaceWire))
                }
                if plan.truncated {
                    message(String(localized: "La carpeta es muy grande: se subirán sus primeros \(FolderTreeImport.maxFiles) archivos."))
                }
                load(quiet: true)
            } catch {
                url.stopAccessingSecurityScopedResource()
                message(String(localized: "No se pudo leer esa carpeta."), danger: true)
            }
        }
    }

    // MARK: Helpers

    private func hideLocal(_ ids: Set<String>) {
        withBentoAnimation(.settle) { items.removeAll { ids.contains($0.id) } }
    }

    private func replaceLocal(_ item: DriveItemResponse) {
        guard let index = items.firstIndex(where: { $0.id == item.id }) else { return }
        items[index] = item
    }

    func message(_ text: String, danger: Bool = false) {
        snackbar?.show(text, tone: danger ? .danger : .neutral)
    }

    private func messageWithUndo(_ text: String, undo: @escaping @MainActor @Sendable () async -> Void) {
        snackbar?.showUndo(text) { Task { await undo() } }
    }
}

/// A Drive item with another name (the asset's file name too).
func renamedItem(_ item: DriveItemResponse, _ name: String) -> DriveItemResponse {
    var changed = item
    changed.name = name
    changed.asset?.filename = name
    changed.folder?.name = name
    return changed
}
