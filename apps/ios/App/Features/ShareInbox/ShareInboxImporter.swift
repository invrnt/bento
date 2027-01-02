import BentoAPI
import BentoData
import BentoDesign
import BentoEngine
import Foundation
import SwiftUI

/// What one pass over the inbox did.
struct ShareInboxDrainResult: Equatable, Sendable {
    /// Files handed to the engine's import.
    var started = 0
    /// Files that will not be saved (unreadable, or the engine refused the batch).
    var failed = 0
}

/// The app's half of "Guardar en Bento" (`ShareExtension/Shared/ShareInboxStore.swift`): tells the extension where
/// shares go, and imports the batches it left. Each file is opened now and registered with the content-imports bridge
/// as a one-time descriptor for `POST /api/android/imports` (the Android share path: bytes never travel through HTTP,
/// the engine copies, encrypts and uploads in the background). The open descriptor keeps the file alive, so the batch
/// is deleted as soon as the engine accepted it.
@MainActor
final class ShareInboxImporter {
    private var draining = false

    /// The destination choices the extension may offer: the space shares go to (the last one chosen in Bento, Mi
    /// espacio without shared spaces), its recent folders, and whether the app lock is on.
    func publishContext(preferences: FilesPreferences?) {
        let store = DefaultsSpaceStore()
        let space = store.enabled ? store.shareSpace : SpaceRef.personal
        let folders = (preferences?.recentDestinations(in: space) ?? [])
            .compactMap { destination in destination.id.map { ShareInboxFolder(id: $0, name: destination.name) } }
        let context = ShareInboxContext(
            spaceID: space.id,
            spaceName: space.name,
            folders: Array(folders.prefix(ShareInboxContext.maxFolders)),
            locked: UserDefaults.standard.bool(forKey: AppLockPrefs.enabledKey),
            updatedAt: Date()
        )
        Task.detached(priority: .utility) { ShareInbox.writeContext(context) }
    }

    /// Imports every finished batch once the engine is ready. A batch the engine could not take for a passing reason
    /// (starting, busy) stays for the next time the app comes to the foreground.
    func drain(engine: BentoEngine, client: EngineAPIClient, preferences: FilesPreferences?) async
        -> ShareInboxDrainResult {
        var result = ShareInboxDrainResult()
        guard !draining, let imports = engine.bridges.contentImports as? IOSContentImports else { return result }
        draining = true
        defer { draining = false }
        let batches = await Task.detached(priority: .utility) { ShareInbox.pendingBatches() }.value
        guard !batches.isEmpty, (try? await engine.ready()) != nil else { return result }
        let api = BentoEndpoints(client: client)
        let spaces = CurrentSpace(store: DefaultsSpaceStore())
        for batch in batches {
            guard let manifest = ShareInbox.readManifest(in: batch),
                  manifest.version <= ShareInboxManifest.currentVersion else {
                await Self.remove(batch)
                continue
            }
            let registered = await Self.register(manifest, in: batch, imports: imports)
            let unreadable = manifest.items.count - registered.count
            guard !registered.isEmpty else {
                result.failed += unreadable
                await Self.remove(batch)
                continue
            }
            let body = BentoInterfacesHttpRoutesAndroidImportRequest(
                albumId: nil,
                folderId: manifest.folderID,
                items: registered,
                spaceId: spaces.wire(SpaceRef(id: manifest.spaceID))
            )
            do {
                _ = try await api.startImport(body: body)
                result.started += registered.count
                result.failed += unreadable
                if let folderID = manifest.folderID, let name = manifest.folderName {
                    preferences?.rememberDestination(Destination(id: folderID, name: name, spaceID: manifest.spaceID))
                }
                await Self.remove(batch)
            } catch is CancellationError {
                return result
            } catch {
                // Kept for the next time: the descriptors of this try close by themselves after the bridge's TTL.
                if APIError.from(error)?.isRetryable ?? true { return result }
                result.failed += manifest.items.count
                await Self.remove(batch)
            }
        }
        return result
    }

    /// Opens every file of the batch and registers it; files that cannot be opened are left out.
    private nonisolated static func register(_ manifest: ShareInboxManifest, in batch: URL,
                                             imports: IOSContentImports) async -> [ImportItemRequest] {
        await Task.detached(priority: .userInitiated) {
            manifest.items.compactMap { item -> ImportItemRequest? in
                guard let url = ShareInbox.fileURL(of: item, in: batch) else { return nil }
                let name = SafeNames.file(item.displayName)
                guard let handle = try? imports.register(url: url, displayName: name, mimeType: item.mimeType) else {
                    return nil
                }
                return ImportItemRequest(displayName: name, fdHandle: Int(handle), mimeType: item.mimeType,
                                         sizeBytes: item.sizeBytes)
            }
        }.value
    }

    private nonisolated static func remove(_ batch: URL) async {
        await Task.detached(priority: .utility) { ShareInbox.discard(batch) }.value
    }
}

// MARK: - Shell hook

/// Imports shared files when the library appears and every time the app comes back to the foreground, and keeps the
/// extension's context fresh. Applied by the shell, inside its snackbar host.
private struct ShareInboxImports: ViewModifier {
    let model: AppModel
    let snackbar: BentoSnackbarCenter
    @Environment(\.scenePhase) private var scenePhase

    func body(content: Content) -> some View {
        content
            .task { await importShared() }
            .onChange(of: scenePhase) { _, phase in
                switch phase {
                case .active: Task { await importShared() }
                case .background: model.shareInbox.publishContext(preferences: model.files?.preferences)
                default: break
                }
            }
    }

    private func importShared() async {
        let preferences = model.files?.preferences
        model.shareInbox.publishContext(preferences: preferences)
        guard let engine = model.engine, let client = model.client else { return }
        let result = await model.shareInbox.drain(engine: engine, client: client, preferences: preferences)
        if result.started > 0 {
            snackbar.show(String(localized: "Guardando \(result.started) archivos que compartiste"))
        }
        if result.failed > 0 {
            snackbar.show(String(localized: "\(result.failed) archivos que compartiste no se pudieron guardar. Compártelos otra vez."),
                          tone: .danger)
        }
    }
}

extension View {
    func shareInboxImports(_ model: AppModel, snackbar: BentoSnackbarCenter) -> some View {
        modifier(ShareInboxImports(model: model, snackbar: snackbar))
    }
}
