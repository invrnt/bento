#if DEBUG
import BentoAPI
import BentoDesign
import SwiftUI

// Xcode previews of Archivos with fake data (no engine needed).

extension FileItemActions {
    static var preview: FileItemActions { FileItemActions(
        open: { _ in }, select: { _ in }, share: { _ in }, saveToFiles: { _ in }, pin: { _, _ in }, move: { _ in },
        rename: { _ in }, favorite: { _, _ in }, telegram: { _ in }, details: { _ in }, trash: { _ in }
    ) }
}

enum FilesPreviewData {
    static let items: [DriveItemResponse] = [
        DriveItemResponse(id: "f1", itemCount: 12, name: "Trabajo", type: "folder", updatedAt: "2026-11-03T10:00:00Z"),
        DriveItemResponse(id: "f2", itemCount: 0, name: "Viajes", type: "folder", updatedAt: "2026-10-21T18:30:00Z"),
        DriveItemResponse(id: "a1", name: "Contrato alquiler.pdf", type: "asset", updatedAt: "2026-09-14T09:12:00Z"),
        DriveItemResponse(id: "a2", name: "Presupuesto 2027.xlsx", type: "asset", updatedAt: "2026-12-30T16:45:00Z"),
        DriveItemResponse(id: "a3", name: "notas.txt", type: "asset", updatedAt: "2026-12-31T08:00:00Z"),
    ]
}

#Preview("Rows") {
    ScrollView {
        VStack(spacing: 0) {
            ForEach(FilesPreviewData.items, id: \.id) { item in
                FileRow(item: item, pinned: [], selecting: false, selected: false, actions: .preview)
            }
        }
        .background(BentoColor.raised, in: BentoShape.card)
        .padding()
    }
    .background(BentoColor.tray)
}

#Preview("Rows, selecting") {
    VStack(spacing: 0) {
        ForEach(FilesPreviewData.items, id: \.id) { item in
            FileRow(item: item, pinned: [], selecting: true, selected: item.id == "a1", actions: .preview)
        }
    }
    .background(BentoColor.raised, in: BentoShape.card)
    .padding()
    .background(BentoColor.tray)
}

private struct TilesPreview: View {
    @Namespace private var zoom

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 12)], spacing: 12) {
            ForEach(FilesPreviewData.items, id: \.id) { item in
                FileTile(item: item, pinned: [], selecting: false, selected: false, actions: .preview, zoom: zoom)
            }
        }
        .padding()
        .background(BentoColor.tray)
    }
}

#Preview("Tiles") {
    TilesPreview()
}

#Preview("Skeleton") {
    FilesSkeleton(layout: .list).padding().background(BentoColor.tray)
}

#Preview("Preparing banner") {
    PreparingBanner(preparing: Preparing(name: "Contrato alquiler.pdf", index: 0, count: 3)) {}
        .padding()
}

#Preview("FilesDisclosure") {
    DisclosureSheet(disclosure: .saveToPhone, onContinue: { _ in }, onCancel: {})
}

#Preview("Empty folder") {
    BentoEmptyState("Esta carpeta está vacía", message: "Sube archivos o crea una carpeta con «Nuevo».",
                    icon: .folder)
        .padding()
        .background(BentoColor.tray)
}

#Preview("Documents by month") {
    let documents = [
        DocumentEntry(id: "1", name: "Factura luz.pdf", path: "/Casa/Factura luz.pdf", mimeType: "application/pdf",
                      sizeBytes: 182_000, createdAt: "2026-12-12T10:00:00Z"),
        DocumentEntry(id: "2", name: "Notas reunión.docx", path: "/Trabajo/Notas reunión.docx",
                      mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                      sizeBytes: 24_000, createdAt: "2026-11-02T10:00:00Z"),
    ]
    return List(DocumentMonth.group(documents)) { month in
        Section(month.title) {
            ForEach(month.items) { Text(verbatim: $0.name) }
        }
    }
}
#endif
