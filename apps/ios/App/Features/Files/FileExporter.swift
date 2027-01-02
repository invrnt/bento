import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// A decrypting download in progress ("Descifrando «x»…").
struct Preparing: Equatable {
    var name: String
    var index: Int
    var count: Int
}

/// Copies that leave Bento: the plaintext notice (once per action type unless "No volver a mostrar"), the decrypting
/// download with a cancel button, then the share sheet or "Guardar en Archivos". One per surface (Archivos, a preview,
/// Buscar) because each presents its own sheets.
@MainActor
@Observable
final class FileExporter {
    enum Action: Equatable {
        case share, saveToFiles, openWith

        var disclosure: FilesDisclosure {
            switch self {
            case .share: .share
            case .saveToFiles: .saveToPhone
            case .openWith: .openWith
            }
        }
    }

    struct Request: Identifiable, Equatable {
        let id = UUID()
        let action: Action
        let assets: [AssetResponse]
    }

    struct Prepared: Identifiable {
        let id = UUID()
        let action: Action
        let urls: [URL]
    }

    var disclosure: Request?
    var prepared: Prepared?
    private(set) var preparing: Preparing?
    @ObservationIgnored private let services: FilesServices
    @ObservationIgnored private var job: Task<Void, Never>?
    @ObservationIgnored weak var snackbar: BentoSnackbarCenter?

    init(services: FilesServices) {
        self.services = services
    }

    func request(_ action: Action, assets: [AssetResponse]) {
        guard !assets.isEmpty else { return }
        let request = Request(action: action, assets: assets)
        if services.preferences.skipsDisclosure(action.disclosure) {
            run(request)
        } else {
            disclosure = request
        }
    }

    func confirm(_ request: Request, dontShowAgain: Bool) {
        if dontShowAgain { services.preferences.skipDisclosure(request.action.disclosure) }
        disclosure = nil
        run(request)
    }

    func cancelPreparing() {
        job?.cancel()
        job = nil
        preparing = nil
    }

    /// The sheet closed: the copies go away.
    func finished(_ prepared: Prepared, saved: Bool) {
        services.content.discard(prepared.urls)
        self.prepared = nil
        guard saved, prepared.action == .saveToFiles else { return }
        let text = prepared.urls.count == 1
            ? String(localized: "Se guardó «\(prepared.urls[0].lastPathComponent)» en el teléfono")
            : String(localized: "Se guardaron \(prepared.urls.count) archivos en el teléfono")
        snackbar?.show(text, tone: .success)
    }

    private func run(_ request: Request) {
        job?.cancel()
        job = Task {
            var urls: [URL] = []
            do {
                for (index, asset) in request.assets.enumerated() {
                    preparing = Preparing(name: asset.filename, index: index, count: request.assets.count)
                    urls.append(try await services.content.plaintextCopy(assetID: asset.id, filename: asset.filename))
                }
                preparing = nil
                guard !Task.isCancelled else {
                    services.content.discard(urls)
                    return
                }
                // The notice sheet may still be closing: wait for it before the next sheet.
                try await Task.sleep(for: .milliseconds(350))
                prepared = Prepared(action: request.action, urls: urls)
            } catch {
                preparing = nil
                services.content.discard(urls)
                guard !(error is CancellationError) else { return }
                let offline = !services.connectivity.online
                snackbar?.show(offline ? String(localized: "No hay conexión. Lo intentaremos de nuevo cuando vuelva.")
                    : String(localized: "No se pudo abrir el archivo. Inténtalo otra vez."), tone: .danger)
            }
        }
    }
}

extension View {
    /// Presents `exporter`'s notice, progress and sheets over this view.
    func fileExportFlow(_ exporter: FileExporter) -> some View {
        modifier(FileExportFlow(exporter: exporter))
    }
}

private struct FileExportFlow: ViewModifier {
    @Bindable var exporter: FileExporter
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .bottom) {
                if let preparing = exporter.preparing {
                    PreparingBanner(preparing: preparing) { exporter.cancelPreparing() }
                        .padding(BentoSpacing.s4)
                        .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                }
            }
            .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: exporter.preparing)
            .sheet(item: $exporter.disclosure) { request in
                DisclosureSheet(disclosure: request.action.disclosure) { dontShowAgain in
                    exporter.confirm(request, dontShowAgain: dontShowAgain)
                } onCancel: {
                    exporter.disclosure = nil
                }
            }
            .sheet(item: $exporter.prepared, onDismiss: {}) { prepared in
                switch prepared.action {
                case .share, .openWith:
                    ActivitySheet(urls: prepared.urls) { _ in exporter.finished(prepared, saved: false) }
                        .presentationDetents([.medium, .large])
                        .ignoresSafeArea()
                case .saveToFiles:
                    ExportPicker(urls: prepared.urls) { _ in
                        exporter.finished(prepared, saved: true)
                    } onCancel: {
                        exporter.finished(prepared, saved: false)
                    }
                    .ignoresSafeArea()
                }
            }
            .onAppear { exporter.snackbar = snackbar }
    }
}

/// "Descifrando «x»…" with a cancel button, above the content.
struct PreparingBanner: View {
    let preparing: Preparing
    let onCancel: () -> Void

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            ProgressView().controlSize(.small).tint(BentoColor.onLacquer)
            VStack(alignment: .leading, spacing: 1) {
                Text("Descifrando «\(preparing.name)»…").bentoFont(.label).lineLimit(1)
                if preparing.count > 1 {
                    Text("\(preparing.index + 1) de \(preparing.count)").bentoFont(.caption)
                        .foregroundStyle(BentoColor.onLacquerMuted)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Button("Cancelar", action: onCancel)
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.onLacquer)
                .bentoTouchTarget()
        }
        .foregroundStyle(BentoColor.onLacquer)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
        .background(BentoColor.lacquer, in: BentoShape.rounded(BentoRadius.lg))
        .bentoShadow(.md, in: BentoShape.rounded(BentoRadius.lg), fill: BentoColor.lacquer)
        .accessibilityElement(children: .combine)
    }
}

/// The plaintext notice before a copy leaves Bento (product/android.md §10).
struct DisclosureSheet: View {
    let disclosure: FilesDisclosure
    let onContinue: (Bool) -> Void
    let onCancel: () -> Void
    @State private var dontShowAgain = false

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Antes de continuar", onClose: onCancel)
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                BentoCallout(tone: .warning, message: disclosure.message, icon: .unlock)
                Toggle(isOn: $dontShowAgain) {
                    Text("No volver a mostrar").bentoFont(.body).foregroundStyle(BentoColor.ink)
                }
                .tint(BentoColor.accent)
                HStack(spacing: BentoSpacing.s2) {
                    BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: onCancel)
                    BentoButton("Continuar", variant: .primary, fullWidth: true) { onContinue(dontShowAgain) }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.height(320), .medium])
    }
}
