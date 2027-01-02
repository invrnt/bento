import BentoAPI
import BentoDesign
import SwiftUI
import UIKit

/// Decrypted copies of items in a private temporary folder, for the system share sheet; removed when it closes.
enum ShareExport {
    static func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("share-\(UUID().uuidString)",
                                                                                 isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    /// A name safe for a file: no path separators or control characters, never empty.
    static func safeName(_ name: String, fallback: String) -> String {
        let cleaned = name.components(separatedBy: CharacterSet(charactersIn: "/\\:").union(.controlCharacters))
            .joined(separator: "_").trimmingCharacters(in: .whitespacesAndNewlines)
        return cleaned.isEmpty || cleaned.hasPrefix(".") ? fallback : cleaned
    }

    static func export(_ assets: [AssetResponse], binary: BinaryEndpoints, into folder: URL) async throws -> [URL] {
        var urls: [URL] = []
        var used: Set<String> = []
        for asset in assets {
            try Task.checkCancellation()
            var name = safeName(asset.filename, fallback: asset.id)
            if used.contains(name) { name = "\(asset.id.prefix(6))-\(name)" }
            used.insert(name)
            let url = folder.appendingPathComponent(name)
            _ = try await binary.download(asset.id, to: url)
            urls.append(url)
        }
        return urls
    }
}

/// "Compartir…": says once that the copy leaves Bento unencrypted, downloads the items, then opens the share sheet.
struct ShareExportSheet: View {
    let assets: [AssetResponse]
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @AppStorage("collections.plaintextShareAcknowledged") private var acknowledged = false
    @State private var urls: [URL]?
    @State private var folder: URL?
    @State private var failed: APIProblem?
    @State private var started = false

    var body: some View {
        Group {
            if let urls {
                ActivityView(items: urls) { dismiss() }
                    .ignoresSafeArea()
            } else if !acknowledged && !started {
                disclosure
            } else if let failed {
                BentoErrorState(LocalizedStringKey(failed.message)) { Task { await prepare() } }
                    .padding(BentoSpacing.s5)
            } else {
                VStack(spacing: BentoSpacing.s3) {
                    BentoLoader(size: 32)
                    Text("Preparando…").bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .task { await prepare() }
            }
        }
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: urls == nil ? [.medium] : [.medium, .large])
        .onDisappear(perform: cleanUp)
    }

    private var disclosure: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Compartir") { dismiss() }
            BentoCallout(tone: .warning, message: "Se compartirá una copia sin cifrar.", icon: .unlock) { EmptyView() }
            Text("La app que elijas recibirá el archivo tal cual, fuera de Bento.")
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoButton("Continuar", variant: .primary, fullWidth: true) {
                acknowledged = true
                started = true
            }
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    private func prepare() async {
        guard let services, urls == nil else { return }
        started = true
        failed = nil
        do {
            let target = try folder ?? ShareExport.folder()
            folder = target
            urls = try await ShareExport.export(assets, binary: services.binary, into: target)
        } catch is CancellationError {
        } catch {
            failed = APIProblem(error)
        }
    }

    private func cleanUp() {
        if let folder { try? FileManager.default.removeItem(at: folder) }
    }
}

/// `UIActivityViewController` in SwiftUI.
struct ActivityView: UIViewControllerRepresentable {
    let items: [Any]
    let onFinish: () -> Void

    func makeUIViewController(context: Context) -> UIActivityViewController {
        let controller = UIActivityViewController(activityItems: items, applicationActivities: nil)
        controller.completionWithItemsHandler = { _, _, _, _ in onFinish() }
        return controller
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
