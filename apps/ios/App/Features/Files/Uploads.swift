import BentoAPI
import BentoData
import BentoDesign
import Foundation
import Observation
import SwiftUI

/// A file picked to upload. `ownsFile`: a copy made for the upload (document picker copies, Photos, scans), deleted
/// once sent. `scope`: the security-scoped folder it lives under (Subir una carpeta), released when its files are done.
struct PickedContent: Sendable, Hashable {
    var url: URL
    var name: String
    var mimeType: String
    var sizeBytes: Int?
    var modified: Date?
    var ownsFile: Bool
    var scope: URL?

    /// Reads name, size and date from the file itself; the name is sanitized.
    static func file(_ url: URL, ownsFile: Bool, scope: URL? = nil, name: String? = nil) -> PickedContent {
        let values = try? url.resourceValues(forKeys: [.fileSizeKey, .contentModificationDateKey])
        let clean = SafeNames.file(name ?? url.lastPathComponent)
        return PickedContent(url: url, name: clean, mimeType: FileKinds.mimeType(forFileName: clean),
                             sizeBytes: values?.fileSize, modified: values?.contentModificationDate,
                             ownsFile: ownsFile, scope: scope)
    }
}

/// Where an upload goes: a folder (nil = the root) of the space it was picked in (`space_id` on the wire).
struct UploadTarget: Sendable, Hashable {
    var folderID: String?
    var spaceWire: String?
}

/// Uploads from Archivos, one at a time (the engine encrypts and sends in the background; the phone limits upload
/// connections). The card above the listing follows it: "Subiendo 3 archivos", a row per file, pause and resume.
@MainActor
@Observable
final class UploadQueue {
    enum RowState: Equatable, Sendable {
        case queued, uploading, done, duplicate, failed

        var finished: Bool { self == .done || self == .duplicate || self == .failed }
    }

    struct Row: Identifiable, Equatable {
        let id = UUID()
        let content: PickedContent
        let target: UploadTarget
        var state: RowState = .queued
        var name: String { content.name }
    }

    private(set) var rows: [Row] = []
    private(set) var paused = false
    var expanded = false
    @ObservationIgnored private let binary: BinaryEndpoints
    @ObservationIgnored private let invalidations: Invalidations
    @ObservationIgnored private var worker: Task<Void, Never>?
    @ObservationIgnored private var scopes: [URL: Int] = [:]
    @ObservationIgnored private var hideTask: Task<Void, Never>?

    init(binary: BinaryEndpoints, invalidations: Invalidations) {
        self.binary = binary
        self.invalidations = invalidations
    }

    var visible: Bool { !rows.isEmpty }
    var active: Bool { rows.contains { !$0.state.finished } }
    var finishedCount: Int { rows.filter(\.state.finished).count }
    var failedCount: Int { rows.filter { $0.state == .failed }.count }
    var addedCount: Int { rows.filter { $0.state == .done || $0.state == .duplicate }.count }
    var totalBytes: Int { rows.reduce(0) { $0 + ($1.content.sizeBytes ?? 0) } }

    /// Finished files over all files, the current one counting half while it goes.
    var progress: Double {
        guard !rows.isEmpty else { return 0 }
        let uploading = rows.contains { $0.state == .uploading } ? 0.5 : 0
        return min(1, (Double(finishedCount) + uploading) / Double(rows.count))
    }

    func submit(_ items: [PickedContent], to target: UploadTarget) {
        guard !items.isEmpty else { return }
        hideTask?.cancel()
        if !active { rows.removeAll() }
        for item in items {
            if let scope = item.scope { scopes[scope, default: 0] += 1 }
            rows.append(Row(content: item, target: target))
        }
        pump()
    }

    func pause() {
        paused = true
    }

    func resume() {
        paused = false
        pump()
    }

    /// Hides a finished card; an active one keeps going without it until the next file is added.
    func dismiss() {
        guard !active else { return }
        rows.removeAll()
        expanded = false
    }

    private func pump() {
        guard worker == nil, !paused else { return }
        worker = Task { await run() }
    }

    private func run() async {
        while !paused, let index = rows.firstIndex(where: { $0.state == .queued }) {
            rows[index].state = .uploading
            let row = rows[index]
            let state = await Self.upload(row, binary: binary)
            if let now = rows.firstIndex(where: { $0.id == row.id }) { rows[now].state = state }
            finish(row.content)
            if state == .done { invalidations.invalidate(.drive, .timeline, .search) }
        }
        worker = nil
        if !active, failedCount == 0, !rows.isEmpty { scheduleHide() }
    }

    private nonisolated static func upload(_ row: Row, binary: BinaryEndpoints) async -> RowState {
        let content = row.content
        let modified = content.modified.map { Int($0.timeIntervalSince1970 * 1000) }
        do {
            let asset = try await binary.uploadAsset(
                UploadFile(url: content.url, fileName: content.name, mimeType: content.mimeType),
                folderID: row.target.folderID,
                spaceID: row.target.spaceWire,
                fileModifiedMilliseconds: modified
            )
            return asset.duplicate ? .duplicate : .done
        } catch {
            return .failed
        }
    }

    private func finish(_ content: PickedContent) {
        if content.ownsFile { try? FileManager.default.removeItem(at: content.url) }
        guard let scope = content.scope else { return }
        let left = (scopes[scope] ?? 1) - 1
        if left <= 0 {
            scopes[scope] = nil
            scope.stopAccessingSecurityScopedResource()
        } else {
            scopes[scope] = left
        }
    }

    private func scheduleHide() {
        hideTask?.cancel()
        hideTask = Task {
            try? await Task.sleep(for: .seconds(5))
            guard !Task.isCancelled, !active, !expanded else { return }
            withBentoAnimation(.layer) { rows.removeAll() }
        }
    }
}

/// The upload card of Archivos: title, progress, pause/resume, and the files when expanded.
struct UploadCard: View {
    @Bindable var queue: UploadQueue
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        BentoCard(.raised, padding: 0) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: BentoSpacing.s3) {
                    BentoProgressRing(progress: queue.active ? queue.progress : 1, size: 28,
                                      tint: queue.failedCount > 0 && !queue.active ? BentoColor.warning : nil)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: title).bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                        Text(verbatim: summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                            .contentTransition(.numericText())
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityElement(children: .combine)
                    if queue.active {
                        BentoIconButton(queue.paused ? .resume : .pause,
                                        label: queue.paused ? "Reanudar" : "Pausar", dense: true) {
                            queue.paused ? queue.resume() : queue.pause()
                        }
                    } else {
                        BentoIconButton(.close, label: "Ocultar", dense: true) {
                            withBentoAnimation(.layer) { queue.dismiss() }
                        }
                    }
                    BentoIconButton(queue.expanded ? .chevronUp : .chevronDown,
                                    label: queue.expanded ? "Ocultar archivos" : "Ver archivos", dense: true) {
                        withBentoAnimation(.settle) { queue.expanded.toggle() }
                    }
                }
                .padding(BentoSpacing.s3)
                if queue.active {
                    BentoProgressBar(progress: queue.progress, tone: queue.paused ? .neutral : .accent, height: 4)
                        .padding(.horizontal, BentoSpacing.s3)
                        .padding(.bottom, BentoSpacing.s3)
                        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: queue.progress)
                }
                if queue.paused {
                    Text("En pausa. Se reanudará cuando quieras.").bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                        .padding(.horizontal, BentoSpacing.s3).padding(.bottom, BentoSpacing.s3)
                }
                if queue.expanded {
                    VStack(spacing: 0) {
                        ForEach(queue.rows) { row in
                            BentoRowDivider(inset: BentoSpacing.s3)
                            UploadRowView(row: row)
                        }
                    }
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
                }
            }
        }
        .bentoAnimation(.state, value: queue.rows.map(\.state))
    }

    private var title: String {
        if queue.active { return String(localized: "Subiendo \(queue.rows.count) archivos") }
        if queue.failedCount > 0 { return String(localized: "No se pudieron añadir \(queue.failedCount) archivos") }
        return String(localized: "Se añadieron \(queue.addedCount) archivos")
    }

    private var summary: String {
        let count = String(localized: "\(queue.finishedCount) de \(queue.rows.count)")
        let bytes = queue.totalBytes
        return bytes > 0 ? "\(count) · \(FileSizes.format(bytes))" : count
    }
}

private struct UploadRowView: View {
    let row: UploadQueue.Row

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoKindIcon(FileKinds.fileKind(mime: row.content.mimeType, name: row.name), size: 30)
            VStack(alignment: .leading, spacing: 1) {
                Text(verbatim: row.name).bentoFont(.label).foregroundStyle(BentoColor.ink).lineLimit(1)
                Text(stateLabel).bentoFont(.caption).foregroundStyle(stateTint)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            switch row.state {
            case .uploading: ProgressView().controlSize(.small)
            case .done, .duplicate: BentoSymbol(.checkCircle, size: .dense).foregroundStyle(BentoColor.success)
            case .failed: BentoSymbol(.warning, size: .dense).foregroundStyle(BentoColor.warning)
            case .queued: EmptyView()
            }
        }
        .padding(.horizontal, BentoSpacing.s3)
        .padding(.vertical, BentoSpacing.s2)
        .accessibilityElement(children: .combine)
    }

    private var stateLabel: LocalizedStringKey {
        switch row.state {
        case .queued: "En espera"
        case .uploading: "Subiendo a tu nube"
        case .done: "Listo"
        case .duplicate: "Ya estaba en tu nube"
        case .failed: "No se pudo leer. Vuelve a compartirlo."
        }
    }

    private var stateTint: Color {
        row.state == .failed ? BentoColor.warningInk : BentoColor.inkMuted
    }
}

// MARK: - Folder upload

/// `Subir una carpeta` (product/android.md §4.5): walks the picked tree (bounded by `maxFiles` and `maxDepth`),
/// recreates its folders under the current folder with `POST /api/drive/folders/ensure`, never escaping or adding a
/// level, and queues its files.
enum FolderTreeImport {
    static let maxFiles = 5_000
    static let maxDepth = 12

    struct Plan: Sendable {
        /// Folder segments (the picked folder first) and the file, per file.
        var files: [(segments: [String], url: URL)]
        var truncated: Bool
    }

    /// Lists the tree off the main thread (the folder's security scope is already open).
    nonisolated static func plan(_ root: URL) async -> Plan {
        await Task.detached(priority: .userInitiated) {
            var files: [(segments: [String], url: URL)] = []
            var truncated = false
            let rootSegment = SafeNames.folder(root.lastPathComponent)
            var queue: [(URL, [String])] = [(root, [rootSegment])]
            let manager = FileManager.default
            while !queue.isEmpty {
                let (directory, segments) = queue.removeFirst()
                let children = (try? manager.contentsOfDirectory(
                    at: directory, includingPropertiesForKeys: [.isDirectoryKey, .isSymbolicLinkKey],
                    options: [.skipsHiddenFiles]
                )) ?? []
                for child in children.sorted(by: { $0.lastPathComponent < $1.lastPathComponent }) {
                    let values = try? child.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
                    if values?.isSymbolicLink == true { continue }
                    if values?.isDirectory == true {
                        if segments.count < maxDepth {
                            queue.append((child, segments + [SafeNames.folder(child.lastPathComponent)]))
                        } else {
                            truncated = true
                        }
                    } else if files.count < maxFiles {
                        files.append((segments, child))
                    } else {
                        truncated = true
                    }
                }
            }
            return Plan(files: files, truncated: truncated)
        }.value
    }
}
