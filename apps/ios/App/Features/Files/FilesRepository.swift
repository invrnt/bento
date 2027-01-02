import BentoAPI
import BentoData
import Foundation

/// One folder, fully listed (folders and files), with its path from the root.
struct FolderListing: Sendable {
    var folderID: String?
    var items: [DriveItemResponse]
    var breadcrumbs: [DriveBreadcrumbResponse]
    /// More than `FilesRepository.maxListing` items: only the first ones are shown.
    var truncated = false
    /// The order the engine listed `items` in.
    var sort = FolderSort()
}

/// A document of Colecciones › Documentos (from `GET /api/drive/tree`).
struct DocumentEntry: Identifiable, Hashable, Sendable {
    var id: String
    var name: String
    var path: String
    var mimeType: String
    var sizeBytes: Int
    var createdAt: String?
}

/// Archivos operations over the typed client (Android's FilesRepository + DriveRepository + TrashRepository). Every
/// call names the space it was asked for, and an answer is remembered under that space only.
@MainActor
final class FilesRepository {
    static let root = "/"
    static let maxListing = 5_000
    private static let page = 200
    private static let memoryFolders = 24

    let api: BentoEndpoints
    let invalidations: Invalidations
    let space: CurrentSpace
    private var memory: [String: FolderListing] = [:]
    private var memoryOrder: [String] = []

    init(api: BentoEndpoints, invalidations: Invalidations, space: CurrentSpace) {
        self.api = api
        self.invalidations = invalidations
        self.space = space
    }

    private func key(_ folderID: String?, _ space: SpaceRef) -> String { "\(space.id)/\(folderID ?? "__root__")" }

    /// The last listing of `folderID` seen in this process (instant back navigation).
    func cached(_ folderID: String?, space: SpaceRef) -> FolderListing? {
        memory[key(folderID, space)]
    }

    /// Lists a folder completely (keyset pages, up to `maxListing`) in the engine's order for `sort`.
    func listing(_ folderID: String?, sort: FolderSort = FolderSort(), space: SpaceRef) async throws -> FolderListing {
        let wire = self.space.wire(space)
        var items: [DriveItemResponse] = []
        var cursor: String?
        var breadcrumbs: [DriveBreadcrumbResponse] = []
        repeat {
            let page = try await api.driveItems(folderId: folderID, cursor: cursor, limit: Self.page,
                                                sort: sort.wireSort, order: sort.wireOrder, space: wire)
            if cursor == nil { breadcrumbs = page.breadcrumbs ?? [] }
            items += page.items
            cursor = page.nextCursor.flatMap { $0 == cursor ? nil : $0 }
        } while cursor != nil && items.count < Self.maxListing
        let listing = FolderListing(folderID: folderID, items: items, breadcrumbs: breadcrumbs,
                                    truncated: cursor != nil, sort: sort)
        let key = key(folderID, space)
        memory[key] = listing
        memoryOrder.removeAll { $0 == key }
        memoryOrder.append(key)
        if memoryOrder.count > Self.memoryFolders { memory[memoryOrder.removeFirst()] = nil }
        return listing
    }

    /// Sub-folders of `parentID` (folder pickers).
    func folders(_ parentID: String?, space: SpaceRef) async throws -> [DriveItemResponse] {
        try await listing(parentID, space: space).items.filter(\.isFolder)
    }

    /// Folders whose name matches `query` anywhere in Archivos (move sheet search).
    func findFolders(_ query: String, space: SpaceRef) async throws -> [SearchItemResponse] {
        let text = query.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return [] }
        return try await api.search(q: text, type: .folder, limit: 30, space: self.space.wire(space)).items
    }

    func asset(_ assetID: String) async throws -> AssetResponse {
        try await api.assetDetail(assetId: assetID)
    }

    // MARK: Mutations

    func createFolder(name: String, parentID: String?, space: SpaceRef) async throws -> FolderResponse {
        let folder = try await api.createFolder(body: FolderCreateRequest(name: name, parentId: parentID,
                                                                         spaceId: self.space.wire(space)))
        invalidations.invalidate(.drive)
        return folder
    }

    func rename(_ item: DriveItemResponse, to name: String) async throws {
        if item.isFolder {
            _ = try await api.updateFolder(folderId: item.id, body: FolderPatchRequest(name: name))
        } else {
            _ = try await api.renameDriveAsset(assetId: item.id, body: AssetPatchRequest(name: name))
        }
        invalidations.invalidate(.drive, .search, .timelineContent)
    }

    func moveAsset(_ assetID: String, to folderID: String?) async throws {
        _ = try await api.moveDriveAsset(assetId: assetID, body: AssetMoveRequest(folderId: folderID))
        invalidations.invalidate(.drive, .search)
    }

    /// `PATCH /api/drive/folders/{id}` with `parent_id`, sent as raw JSON because the generated model leaves a nil
    /// `parent_id` out and the root must be an explicit `null`.
    func moveFolder(_ folderID: String, to parentID: String?) async throws {
        if let parentID {
            _ = try await api.updateFolder(folderId: folderID, body: FolderPatchRequest(parentId: parentID))
        } else {
            let request = APIRequest(method: "PATCH", path: "/api/drive/folders/\(BentoEndpoints.segment(folderID))",
                                     body: Data(#"{"parent_id":null}"#.utf8))
            _ = try await api.transport.send(request)
        }
        invalidations.invalidate(.drive, .search)
    }

    func trash(_ item: DriveItemResponse) async throws {
        if item.isFolder {
            _ = try await api.deleteFolder(folderId: item.id)
        } else {
            _ = try await api.deleteAsset(assetId: item.id)
        }
        invalidations.invalidate(.drive, .trash, .timeline, .search)
    }

    func restore(_ ids: [String]) async throws {
        _ = try await api.restoreTrash(body: TrashIdsRequest(ids: ids))
        invalidations.invalidate(.trash, .timeline, .drive, .search)
    }

    /// Returns how many stayed: in a shared space only whoever added them or its organizer can delete them.
    func purge(_ ids: [String]) async throws -> Int {
        let answer = try await api.purgeTrash(body: TrashIdsRequest(ids: ids))
        invalidations.invalidate(.trash)
        return answer["kept"]?.intValue ?? 0
    }

    /// Empties `space`'s trash only. Returns how many stayed.
    func emptyTrash(space: SpaceRef) async throws -> Int {
        let answer = try await api.emptyTrash(space: self.space.wire(space))
        invalidations.invalidate(.trash)
        return answer["kept"]?.intValue ?? 0
    }

    /// Sends a trashed item back to the trash (`Deshacer` of a restore).
    func retrash(id: String, type: String) async throws {
        if type == "folder" {
            _ = try await api.deleteFolder(folderId: id)
        } else {
            _ = try await api.deleteAsset(assetId: id)
        }
        invalidations.invalidate(.trash, .timeline, .drive, .search)
    }

    /// What `Vaciar papelera` deletes: count and bytes, reading at most `maxPages` pages.
    func trashSummary(space: SpaceRef, maxPages: Int = 40) async throws -> (count: Int, bytes: Int) {
        let wire = self.space.wire(space)
        var cursor: String?
        var count = 0
        var bytes = 0
        for _ in 0..<maxPages {
            let page = try await api.listTrash(cursor: cursor, limit: 200, space: wire)
            count += page.items.count
            bytes += page.items.reduce(0) { $0 + $1.sizeBytes }
            guard let next = page.nextCursor, next != cursor else { break }
            cursor = next
        }
        return (count, bytes)
    }

    @discardableResult
    func setPinned(_ assetID: String, _ pinned: Bool) async throws -> Bool {
        let result: OfflinePinResponse
        if pinned {
            result = try await api.pinAssetOffline(assetId: assetID)
        } else {
            result = try await api.unpinAssetOffline(assetId: assetID)
        }
        // Listings carry `offline_pinned`: reload them so the badge follows the pin.
        invalidations.invalidate(.drive, .timelineContent)
        return result.pinned
    }

    func setFavorite(_ assetID: String, _ favorite: Bool) async throws {
        _ = try await api.setPhotoFavorite(assetId: assetID, body: FavoriteRequest(favorite: favorite))
        invalidations.invalidate(.drive, .timelineContent, .albums)
    }

    func telegramChats(query: String?) async throws -> [TelegramChatResponse] {
        let text = query?.trimmingCharacters(in: .whitespaces)
        return try await api.listChats(query: text?.isEmpty == false ? text : nil).items
    }

    /// True when Telegram's copy of an earlier send went again, with no upload.
    func sendToTelegram(_ assetID: String, chatID: Int) async throws -> Bool {
        try await api.shareAsset(assetId: assetID, body: ShareRequest(chatId: chatID)).reused
    }

    /// Drive path of a folder ("/Trabajo/2024"); the root is "/".
    func path(of folderID: String?) async throws -> String {
        guard let folderID else { return Self.root }
        let answer = try await api.drivePaths(body: DrivePathsRequest(ids: [folderID]))
        guard let path = answer["paths"]?[folderID]?.stringValue else { throw APIError.decoding("folder path missing") }
        return path
    }

    /// Creates every missing folder of `path` in `space` (idempotent) and returns the id of the last one.
    func ensureFolder(_ path: String, space: SpaceRef) async throws -> String? {
        let answer = try await api.ensureDriveFolder(body: EnsureFolderRequest(path: path,
                                                                             spaceId: self.space.wire(space)))
        invalidations.invalidate(.drive)
        return answer["folder"]?["id"]?.stringValue
    }

    static func child(_ path: String, _ segment: String) -> String {
        path == root ? "/\(segment)" : "\(path)/\(segment)"
    }

    // MARK: Documents

    /// Every document (not an image or video) of the space, newest first. `truncated` when the tree was cut.
    func documents(space: SpaceRef, maxNodes: Int = 2_000) async throws -> (items: [DocumentEntry], truncated: Bool) {
        // The engine rejects a deeper tree with a validation error (MAX_TREE_DEPTH in drive_paths.rs).
        let tree = try await api.driveTree(path: "/", depth: 20, includeAssets: true, maxNodes: maxNodes,
                                           space: self.space.wire(space))
        return Self.parseDocuments(tree)
    }

    nonisolated static func parseDocuments(_ tree: JSONValue) -> (items: [DocumentEntry], truncated: Bool) {
        var out: [DocumentEntry] = []
        func walk(_ node: JSONValue) {
            if node["kind"]?.stringValue == "asset", let id = node["id"]?.stringValue {
                let mime = node["mime_type"]?.stringValue ?? ""
                if !mime.hasPrefix("image/"), !mime.hasPrefix("video/") {
                    out.append(DocumentEntry(id: id, name: node["name"]?.stringValue ?? "",
                                             path: node["path"]?.stringValue ?? "", mimeType: mime,
                                             sizeBytes: node["size_bytes"]?.intValue ?? 0,
                                             createdAt: node["created_at"]?.stringValue))
                }
            }
            node["children"]?.arrayValue?.forEach(walk)
        }
        if let root = tree["root"] { walk(root) }
        let truncated = tree["truncated"]?.boolValue ?? false
        return (out.sorted { ($0.createdAt ?? "") > ($1.createdAt ?? "") }, truncated)
    }
}

extension APIError {
    /// A name already taken in the folder (409).
    static func isConflict(_ error: any Error) -> Bool {
        APIError.from(error)?.problem?.kind == .conflict
    }
}
