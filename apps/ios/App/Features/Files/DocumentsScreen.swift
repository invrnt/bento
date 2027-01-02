import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Colecciones › Documentos: every PDF, document and spreadsheet of Archivos, newest first, grouped by month. A tap
/// opens the reader (PDF, text) or QuickLook, in the app.
struct DocumentsScreen: View {
    let services: FilesServices?

    var body: some View {
        if let services {
            DocumentsList(services: services)
                .filesEnvironment(services)
                .id(services.space.value.id)
        } else {
            BentoErrorState("No pudimos cargar tus documentos.")
        }
    }
}

/// A month of documents ("marzo de 2026").
struct DocumentMonth: Identifiable, Hashable {
    var id: String
    var title: String
    var items: [DocumentEntry]

    /// Groups documents (already newest first) by the month they were added.
    static func group(_ documents: [DocumentEntry], calendar: Calendar = .current) -> [DocumentMonth] {
        var months: [DocumentMonth] = []
        for document in documents {
            let date = FileDates.parse(document.createdAt)
            let key: String
            let title: String
            if let date {
                let parts = calendar.dateComponents([.year, .month], from: date)
                key = "\(parts.year ?? 0)-\(parts.month ?? 0)"
                title = date.formatted(.dateTime.month(.wide).year())
            } else {
                key = "unknown"
                title = String(localized: "Sin fecha")
            }
            if months.last?.id == key {
                months[months.count - 1].items.append(document)
            } else {
                months.append(DocumentMonth(id: key, title: title, items: [document]))
            }
        }
        return months
    }
}

private struct DocumentsList: View {
    let services: FilesServices
    @State private var months: [DocumentMonth] = []
    @State private var loaded = false
    @State private var failed = false
    @State private var truncated = false
    @State private var preview: FilePreview?
    @State private var opening: String?
    @State private var liveSeen: Int?
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                if !loaded && !failed {
                    FilesSkeleton(layout: .list)
                } else if failed && months.isEmpty {
                    BentoErrorState("No pudimos cargar tus documentos.") { Task { await load() } }
                        .padding(.top, BentoSpacing.s6)
                } else if months.isEmpty {
                    BentoEmptyState("Aún no hay documentos",
                                    message: "Los PDF, documentos y hojas de cálculo que guardes en Archivos aparecen aquí.",
                                    icon: .documents)
                        .bentoAppear()
                        .padding(.top, BentoSpacing.s6)
                } else {
                    if truncated {
                        BentoCallout(message: "Se muestran los documentos más recientes. Búscalos por nombre para ver el resto.",
                                     icon: .info)
                    }
                    LazyVStack(alignment: .leading, spacing: BentoSpacing.s5, pinnedViews: [.sectionHeaders]) {
                        ForEach(Array(months.enumerated()), id: \.element.id) { index, month in
                            Section {
                                monthCard(month)
                                    .bentoAppear(order: index + 1)
                            } header: {
                                Text(verbatim: month.title.capitalized(with: .current))
                                    .bentoFont(.sectionTitle)
                                    .foregroundStyle(BentoColor.ink)
                                    .accessibilityAddTraits(.isHeader)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.vertical, BentoSpacing.s2)
                                    .background(BentoColor.tray)
                            }
                        }
                    }
                }
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s3)
            .bentoAnimation(.state, value: loaded)
        }
        .refreshable { await load() }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(Text("Documentos"))
        .navigationBarTitleDisplayMode(.large)
        .task { if !loaded { await load() } }
        .task(id: services.live.version(.drive)) {
            let version = services.live.version(.drive)
            if liveSeen != nil, liveSeen != version { await load() }
            liveSeen = version
        }
        .fullScreenCover(item: $preview) { preview in
            FilePreviewScreen(preview: preview, services: services) { self.preview = nil }
                .filesEnvironment(services)
        }
    }

    private func monthCard(_ month: DocumentMonth) -> some View {
        VStack(spacing: 0) {
            ForEach(Array(month.items.enumerated()), id: \.element.id) { index, document in
                if index > 0 { BentoRowDivider(inset: 66) }
                Button { open(document) } label: {
                    HStack(spacing: 14) {
                        BentoKindIcon(FileKinds.fileKind(mime: document.mimeType, name: document.name))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: document.name).bentoFont(.body).foregroundStyle(BentoColor.ink)
                                .lineLimit(2).multilineTextAlignment(.leading)
                            Text(verbatim: supporting(document)).bentoFont(.metadata)
                                .foregroundStyle(BentoColor.inkMuted).lineLimit(1)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        if opening == document.id { ProgressView().controlSize(.small) }
                    }
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.vertical, BentoSpacing.s2)
                    .frame(minHeight: 64)
                    .contentShape(Rectangle())
                }
                .buttonStyle(FileRowStyle(selected: false))
                .accessibilityElement(children: .combine)
            }
        }
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .clipShape(BentoShape.card)
    }

    private func supporting(_ document: DocumentEntry) -> String {
        let folder = document.path.split(separator: "/").dropLast().last.map(String.init)
        return [FileSizes.format(document.sizeBytes), FileDates.medium(document.createdAt), folder]
            .compactMap { $0 }.joined(separator: " · ")
    }

    private func load() async {
        do {
            let result = try await services.repository.documents(space: services.space.value)
            withBentoAnimation(.state) {
                months = DocumentMonth.group(result.items)
                truncated = result.truncated
                failed = false
                loaded = true
            }
        } catch {
            guard !(error is CancellationError) else { return }
            failed = true
            loaded = true
        }
    }

    private func open(_ document: DocumentEntry) {
        guard opening == nil else { return }
        opening = document.id
        Task {
            defer { opening = nil }
            do {
                let asset = try await services.repository.asset(document.id)
                if FileKinds.openKind(asset).needsOriginal, !services.connectivity.online,
                   !ItemBadge.opensOffline(asset, pinned: services.preferences.pinned) {
                    snackbar.show(String(localized: "«\(asset.filename)» no está guardado en este teléfono. Márcalo como «Disponible sin conexión» para abrirlo en cualquier lugar."))
                    return
                }
                preview = FilePreview.of(asset)
            } catch {
                snackbar.show(String(localized: "No se pudo abrir el archivo. Inténtalo otra vez."), tone: .danger)
            }
        }
    }
}
