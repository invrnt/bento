import CoreTransferable
import PDFKit
import QuickLook
import SwiftUI
import UIKit
import UniformTypeIdentifiers
import VisionKit

// UIKit pickers and system sheets wrapped for SwiftUI. Delegate callbacks arrive on the main thread; they hop into
// the main actor with `MainActor.assumeIsolated` so the wrappers build under Swift 6 whichever way the SDK annotates
// each delegate protocol.

// MARK: - Document picker (Subir archivos, Subir una carpeta)

/// `UIDocumentPickerViewController` for importing. Files come as copies in the app's temporary inbox (`asCopy`);
/// a folder comes as a security-scoped URL the caller must open and close.
struct DocumentPicker: UIViewControllerRepresentable {
    enum Mode { case files, folder }

    let mode: Mode
    let onPick: ([URL]) -> Void
    let onCancel: () -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker: UIDocumentPickerViewController
        switch mode {
        case .files:
            picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
            picker.allowsMultipleSelection = true
        case .folder:
            picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder], asCopy: false)
            picker.allowsMultipleSelection = false
        }
        picker.shouldShowFileExtensions = true
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}

    func makeCoordinator() -> PickerCoordinator {
        PickerCoordinator(onPick: onPick, onCancel: onCancel)
    }
}

/// "Guardar en Archivos": exports copies the person places anywhere in Files or iCloud Drive.
struct ExportPicker: UIViewControllerRepresentable {
    let urls: [URL]
    let onDone: ([URL]) -> Void
    let onCancel: () -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forExporting: urls, asCopy: true)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}

    func makeCoordinator() -> PickerCoordinator {
        PickerCoordinator(onPick: onDone, onCancel: onCancel)
    }
}

final class PickerCoordinator: NSObject, UIDocumentPickerDelegate {
    let onPick: ([URL]) -> Void
    let onCancel: () -> Void

    init(onPick: @escaping ([URL]) -> Void, onCancel: @escaping () -> Void) {
        self.onPick = onPick
        self.onCancel = onCancel
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        MainActor.assumeIsolated { onPick(urls) }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        MainActor.assumeIsolated { onCancel() }
    }
}

// MARK: - Share sheet

/// `UIActivityViewController` over already prepared copies; `onDone` runs when the sheet closes (to delete them).
struct ActivitySheet: UIViewControllerRepresentable {
    let urls: [URL]
    let onDone: (Bool) -> Void

    func makeUIViewController(context: Context) -> UIActivityViewController {
        let controller = UIActivityViewController(activityItems: urls, applicationActivities: nil)
        let done = onDone
        controller.completionWithItemsHandler = { _, completed, _, _ in
            MainActor.assumeIsolated { done(completed) }
        }
        return controller
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

// MARK: - Document scanner

/// VisionKit's document camera; the pages become one PDF.
struct DocumentScanner: UIViewControllerRepresentable {
    let onScan: ([UIImage]) -> Void
    let onCancel: () -> Void

    @MainActor static var isSupported: Bool { VNDocumentCameraViewController.isSupported }

    func makeUIViewController(context: Context) -> VNDocumentCameraViewController {
        let controller = VNDocumentCameraViewController()
        controller.delegate = context.coordinator
        return controller
    }

    func updateUIViewController(_ controller: VNDocumentCameraViewController, context: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(onScan: onScan, onCancel: onCancel)
    }

    @MainActor final class Coordinator: NSObject, @preconcurrency VNDocumentCameraViewControllerDelegate {
        let onScan: ([UIImage]) -> Void
        let onCancel: () -> Void

        init(onScan: @escaping ([UIImage]) -> Void, onCancel: @escaping () -> Void) {
            self.onScan = onScan
            self.onCancel = onCancel
        }

        func documentCameraViewController(_ controller: VNDocumentCameraViewController,
                                          didFinishWith scan: VNDocumentCameraScan) {
            MainActor.assumeIsolated {
                let pages = (0..<scan.pageCount).map { scan.imageOfPage(at: $0) }
                onScan(pages)
            }
        }

        func documentCameraViewControllerDidCancel(_ controller: VNDocumentCameraViewController) {
            MainActor.assumeIsolated { onCancel() }
        }

        func documentCameraViewController(_ controller: VNDocumentCameraViewController,
                                          didFailWithError error: any Error) {
            MainActor.assumeIsolated { onCancel() }
        }
    }

    /// Writes the pages as one PDF in a fresh temporary directory.
    @MainActor
    static func writePDF(_ pages: [UIImage], named name: String) -> URL? {
        let document = PDFDocument()
        for (index, image) in pages.enumerated() {
            if let page = PDFPage(image: image) { document.insert(page, at: index) }
        }
        guard document.pageCount > 0 else { return nil }
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("bento-scan-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent(name)
        return document.write(to: url) ? url : nil
    }
}

// MARK: - QuickLook

/// QuickLook embedded in a Bento screen: documents, spreadsheets, presentations, archives and audio open in the app
/// from a plaintext copy that never leaves it.
struct QuickLookView: UIViewControllerRepresentable {
    let url: URL

    func makeUIViewController(context: Context) -> QLPreviewController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        return controller
    }

    func updateUIViewController(_ controller: QLPreviewController, context: Context) {
        if context.coordinator.url != url {
            context.coordinator.url = url
            controller.reloadData()
        }
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(url: url)
    }

    final class Coordinator: NSObject, QLPreviewControllerDataSource {
        var url: URL

        init(url: URL) {
            self.url = url
        }

        func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

        func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem {
            url as NSURL
        }
    }
}

// MARK: - Photos

/// A photo or video from `PhotosPicker`, copied out of the picker's temporary file (which the system deletes when
/// the import closure returns). The original format is kept (`preferredItemEncoding: .current`).
struct PickedMediaFile: Transferable, Sendable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { received in try copy(received.file) }
        FileRepresentation(importedContentType: .image) { received in try copy(received.file) }
    }

    private static func copy(_ source: URL) throws -> PickedMediaFile {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("bento-photos-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let destination = directory.appendingPathComponent(SafeNames.file(source.lastPathComponent,
                                                                           fallback: "foto"))
        try FileManager.default.copyItem(at: source, to: destination)
        return PickedMediaFile(url: destination)
    }
}
