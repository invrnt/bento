import AVKit
import BentoAPI
import BentoData
import BentoDesign
import PDFKit
import SwiftUI

/// A file opened from Archivos, Buscar or Documentos, full screen: a minimal viewer for images and videos (the Fotos
/// viewer stays the place for photo work), the PDF reader, the text reader, or QuickLook. Originals are decrypted
/// into a private copy that is deleted when the screen closes. Share and "Guardar en Archivos" go through the
/// plaintext notice.
struct FilePreviewScreen: View {
    let preview: FilePreview
    let services: FilesServices
    let onClose: () -> Void
    @State private var exporter: FileExporter
    @State private var snackbar = BentoSnackbarCenter()

    init(preview: FilePreview, services: FilesServices, onClose: @escaping () -> Void) {
        self.preview = preview
        self.services = services
        self.onClose = onClose
        _exporter = State(initialValue: FileExporter(services: services))
    }

    private var asset: AssetResponse { preview.asset }
    private var isMedia: Bool { if case .media = preview { true } else { false } }

    var body: some View {
        NavigationStack {
            content
                .navigationTitle(Text(verbatim: asset.filename))
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button { onClose() } label: {
                            Image(bento: .close).font(.system(size: 15, weight: .semibold))
                        }
                        .accessibilityLabel(Text("Cerrar"))
                        .accessibilityIdentifier("preview-close")
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Menu {
                            Button { exporter.request(.share, assets: [asset]) } label: {
                                Label("Compartir", systemImage: BentoIcon.share.systemName)
                            }
                            Button { exporter.request(.saveToFiles, assets: [asset]) } label: {
                                Label("Guardar en Archivos", systemImage: BentoIcon.saveToPhone.systemName)
                            }
                            Button { exporter.request(.openWith, assets: [asset]) } label: {
                                Label("Abrir con…", systemImage: BentoIcon.openExternal.systemName)
                            }
                        } label: {
                            Image(bento: .share).font(.system(size: 16, weight: .semibold))
                        }
                        .accessibilityLabel(Text("Compartir"))
                    }
                }
                .toolbarBackground(isMedia ? BentoColor.media : BentoColor.raised, for: .navigationBar)
                .toolbarBackground(.visible, for: .navigationBar)
                .toolbarColorScheme(isMedia ? .dark : nil, for: .navigationBar)
                .fileExportFlow(exporter)
        }
        .tint(isMedia ? BentoColor.white : BentoColor.ink)
        .bentoSnackbarHost(snackbar)
    }

    @ViewBuilder
    private var content: some View {
        switch preview {
        case .media:
            if FileKinds.openKind(asset) == .video {
                VideoPreview(asset: asset, media: services.media)
            } else {
                ImagePreview(asset: asset)
            }
        case .pdf:
            OriginalLoader(asset: asset, services: services) { url in PDFReader(url: url) }
        case .text:
            if asset.sizeBytes > ContentFiles.textLimit {
                BentoEmptyState("\(asset.filename)", message: "Es demasiado grande para verlo aquí. Ábrelo con otra app.",
                                icon: .text) {
                    BentoButton("Abrir con…", icon: .openExternal, variant: .primary) {
                        exporter.request(.openWith, assets: [asset])
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(BentoColor.surface)
            } else {
                OriginalLoader(asset: asset, services: services) { url in TextReader(url: url) }
            }
        case .quickLook:
            OriginalLoader(asset: asset, services: services) { url in
                QuickLookView(url: url).ignoresSafeArea(edges: .bottom)
            }
        }
    }
}

// MARK: - Original loader

/// Decrypts the original into a private copy, shows "Abriendo…" meanwhile, and deletes the copy when it goes away.
private struct OriginalLoader<Content: View>: View {
    let asset: AssetResponse
    let services: FilesServices
    @ViewBuilder let content: (URL) -> Content
    @State private var url: URL?
    @State private var failed = false
    @State private var attempt = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            BentoColor.surface.ignoresSafeArea()
            if let url {
                content(url).transition(.opacity)
            } else if failed {
                BentoErrorState(services.connectivity.online ? "No se pudo abrir el archivo. Inténtalo otra vez."
                    : "No hay conexión. Lo intentaremos de nuevo cuando vuelva.") {
                    failed = false
                    attempt += 1
                }
                .transition(.opacity)
            } else {
                VStack(spacing: BentoSpacing.s3) {
                    ProgressView()
                    Text("Abriendo…").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
                .transition(.opacity)
            }
        }
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: url)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: failed)
        .task(id: attempt) {
            do {
                let copy = try await services.content.plaintextCopy(assetID: asset.id, filename: asset.filename)
                if Task.isCancelled {
                    services.content.discard(copy)
                } else {
                    url = copy
                }
            } catch {
                if !(error is CancellationError) { failed = true }
            }
        }
        .onDisappear {
            if let url { services.content.discard(url) }
        }
    }
}

// MARK: - Image

/// The preview JPEG (at most 1600 px) over the thumbnail, pinch and double-tap to zoom.
private struct ImagePreview: View {
    let asset: AssetResponse
    @State private var scale: CGFloat = 1
    @State private var baseScale: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var baseOffset: CGSize = .zero
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            BentoColor.media.ignoresSafeArea()
            BentoAsyncImage(.preview(asset.id, version: asset.updatedAt)) { phase in
                switch phase {
                case let .success(image):
                    image.resizable().scaledToFit()
                default:
                    BentoAsyncImage(.thumbnail(asset, size: .large)) { thumb in
                        if case let .success(image) = thumb {
                            image.resizable().scaledToFit().blur(radius: 2)
                        } else {
                            ProgressView().tint(BentoColor.white)
                        }
                    }
                }
            }
            .scaleEffect(scale)
            .offset(offset)
            .gesture(magnify.simultaneously(with: pan))
            .onTapGesture(count: 2) { toggleZoom() }
            .accessibilityElement()
            .accessibilityLabel(Text(verbatim: asset.filename))
            .accessibilityAddTraits(.isImage)
            .accessibilityAction(named: Text("Acercar")) { toggleZoom() }
        }
    }

    private var magnify: some Gesture {
        MagnifyGesture()
            .onChanged { value in scale = min(6, max(1, baseScale * value.magnification)) }
            .onEnded { _ in
                baseScale = scale
                if scale <= 1.01 { reset() }
            }
    }

    private var pan: some Gesture {
        DragGesture()
            .onChanged { value in
                guard scale > 1 else { return }
                offset = CGSize(width: baseOffset.width + value.translation.width,
                                height: baseOffset.height + value.translation.height)
            }
            .onEnded { _ in baseOffset = offset }
    }

    private func toggleZoom() {
        withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) {
            if scale > 1 {
                reset()
            } else {
                scale = 2.5
                baseScale = 2.5
            }
        }
    }

    private func reset() {
        withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) {
            scale = 1
            baseScale = 1
            offset = .zero
            baseOffset = .zero
        }
    }
}

// MARK: - Video

/// The playback copy (or the original) streamed from the engine through `BentoMediaLoader`.
private struct VideoPreview: View {
    let asset: AssetResponse
    let media: BentoMediaLoader
    @State private var player: AVPlayer?

    var body: some View {
        ZStack {
            BentoColor.media.ignoresSafeArea()
            if let player {
                VideoPlayer(player: player).ignoresSafeArea(edges: .bottom)
            } else {
                ProgressView().tint(BentoColor.white)
            }
        }
        .onAppear {
            guard player == nil else { return }
            let url = asset.playbackUrl != nil ? BentoMediaURL.playback(asset.id) : BentoMediaURL.asset(asset.id)
            let player = AVPlayer(playerItem: AVPlayerItem(asset: media.asset(for: url)))
            self.player = player
            player.play()
        }
        .onDisappear { player?.pause() }
    }
}

// MARK: - PDF

/// PDFKit reader: continuous pages, "Página 3 de 10", search in the document with next and previous match.
private struct PDFReader: View {
    let url: URL
    @State private var document: PDFDocument?
    @State private var failed = false
    @State private var page = 1
    @State private var searching = false
    @State private var query = ""
    @State private var matches: [PDFSelection] = []
    @State private var matchIndex = 0
    @State private var target: PDFSelection?
    @State private var goToPage: Int?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack(alignment: .bottom) {
            BentoColor.sunken.ignoresSafeArea()
            if let document {
                PDFKitView(document: document, target: target, goToPage: goToPage) { page = $0 }
                    .ignoresSafeArea(edges: .bottom)
                Text("Página \(page) de \(document.pageCount)")
                    .bentoFont(.caption)
                    .monospacedDigit()
                    .foregroundStyle(BentoColor.onLacquer)
                    .padding(.horizontal, BentoSpacing.s3)
                    .padding(.vertical, BentoSpacing.s1_5)
                    .background(BentoColor.lacquer.opacity(0.86), in: Capsule())
                    .padding(.bottom, BentoSpacing.s4)
                    .contentTransition(.numericText())
                    .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: page)
                    .accessibilityAddTraits(.updatesFrequently)
            } else if failed {
                BentoErrorState("No se pudo abrir este PDF.")
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            if searching { searchBar.transition(.move(edge: .top).combined(with: .opacity)) }
        }
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: searching)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let document, document.pageCount > 1 {
                    Menu {
                        ForEach(1...min(document.pageCount, 500), id: \.self) { number in
                            Button("Ir a la página \(number)") { goToPage = number }
                        }
                    } label: {
                        Image(systemName: "list.number")
                    }
                    .accessibilityLabel(Text("Páginas"))
                }
                Button {
                    searching.toggle()
                    if !searching { clearSearch() }
                } label: {
                    Image(bento: searching ? .close : .search)
                }
                .accessibilityLabel(searching ? Text("Cerrar búsqueda") : Text("Buscar en el documento"))
            }
        }
        .task {
            let url = url
            let loaded = await Task.detached { PDFDocument(url: url).map(SendablePDF.init) }.value
            if let loaded { document = loaded.document } else { failed = true }
        }
        .task(id: query) {
            guard searching, let document else { return }
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            let text = query.trimmingCharacters(in: .whitespaces)
            matches = text.isEmpty ? [] : document.findString(text, withOptions: [.caseInsensitive,
                                                                                   .diacriticInsensitive])
            matchIndex = 0
            target = matches.first
        }
    }

    private var searchBar: some View {
        HStack(spacing: BentoSpacing.s2) {
            BentoTextField("Buscar en el documento", text: $query, icon: .search, hideLabel: true,
                           submitLabel: .search, autofocus: true) { step(1) }
            if !query.isEmpty {
                Text(matches.isEmpty ? String(localized: "Sin coincidencias")
                    : String(localized: "\(matchIndex + 1) de \(matches.count)"))
                    .bentoFont(.caption).monospacedDigit().foregroundStyle(BentoColor.inkMuted)
                    .fixedSize()
            }
            BentoIconButton(.chevronUp, label: "Coincidencia anterior", dense: true) { step(-1) }
                .bentoDisabled(matches.isEmpty)
            BentoIconButton(.chevronDown, label: "Siguiente coincidencia", dense: true) { step(1) }
                .bentoDisabled(matches.isEmpty)
        }
        .padding(.horizontal, BentoSpacing.s3)
        .padding(.vertical, BentoSpacing.s2)
        .background(BentoColor.raised)
    }

    private func step(_ delta: Int) {
        guard !matches.isEmpty else { return }
        matchIndex = (matchIndex + delta + matches.count) % matches.count
        target = matches[matchIndex]
    }

    private func clearSearch() {
        query = ""
        matches = []
        target = nil
    }
}

/// Moves a freshly opened document out of the detached task that read it.
private struct SendablePDF: @unchecked Sendable {
    let document: PDFDocument
}

private struct PDFKitView: UIViewRepresentable {
    let document: PDFDocument
    let target: PDFSelection?
    let goToPage: Int?
    let onPage: (Int) -> Void

    func makeUIView(context: Context) -> PDFView {
        let view = PDFView()
        view.document = document
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.displayDirection = .vertical
        view.pageShadowsEnabled = true
        view.backgroundColor = .clear
        context.coordinator.attach(view)
        return view
    }

    func updateUIView(_ view: PDFView, context: Context) {
        context.coordinator.onPage = onPage
        if let target, target !== context.coordinator.shownTarget {
            context.coordinator.shownTarget = target
            target.color = UIColor.systemYellow.withAlphaComponent(0.5)
            view.setCurrentSelection(target, animate: true)
            view.go(to: target)
        } else if target == nil, context.coordinator.shownTarget != nil {
            context.coordinator.shownTarget = nil
            view.clearSelection()
        }
        if let goToPage, goToPage != context.coordinator.shownPage,
           let page = document.page(at: goToPage - 1) {
            context.coordinator.shownPage = goToPage
            view.go(to: page)
        }
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(onPage: onPage)
    }

    @MainActor final class Coordinator: NSObject {
        var onPage: (Int) -> Void
        var shownTarget: PDFSelection?
        var shownPage: Int?
        private weak var view: PDFView?

        init(onPage: @escaping (Int) -> Void) {
            self.onPage = onPage
        }

        func attach(_ view: PDFView) {
            self.view = view
            NotificationCenter.default.addObserver(self, selector: #selector(pageChanged(_:)),
                                                   name: .PDFViewPageChanged, object: view)
        }

        @objc private func pageChanged(_ notification: Notification) {
            MainActor.assumeIsolated {
                guard let view, let page = view.currentPage, let document = view.document else { return }
                onPage(document.index(for: page) + 1)
            }
        }
    }
}

// MARK: - Text

/// Text files up to 2 MB, selectable, with a monospace switch. Long files are laid out in chunks.
private struct TextReader: View {
    let url: URL
    @State private var chunks: [String]?
    @State private var failed = false
    @AppStorage("bento.files.text.monospace") private var monospace = false

    var body: some View {
        ScrollView {
            if let chunks {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(chunks.enumerated()), id: \.offset) { _, chunk in
                        Text(verbatim: chunk)
                            .font(monospace ? .system(.callout, design: .monospaced) : nil)
                            .bentoFontIf(!monospace)
                            .foregroundStyle(BentoColor.ink)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .padding(BentoSpacing.s4)
            } else if failed {
                BentoErrorState("No se pudo abrir el archivo. Inténtalo otra vez.").padding(.top, BentoSpacing.s8)
            } else {
                ProgressView().padding(.top, BentoSpacing.s8)
            }
        }
        .background(BentoColor.surface)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Toggle(isOn: $monospace) { Text("Monoespaciado") }
                    .toggleStyle(.button)
            }
        }
        .task {
            let url = url
            let loaded = await Task.detached { () -> [String]? in
                guard let data = try? Data(contentsOf: url) else { return nil }
                let text = String(data: data, encoding: .utf8) ?? String(decoding: data, as: UTF8.self)
                var out: [String] = []
                var current: [Substring] = []
                for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
                    current.append(line)
                    if current.count == 200 {
                        out.append(current.joined(separator: "\n"))
                        current.removeAll()
                    }
                }
                if !current.isEmpty { out.append(current.joined(separator: "\n")) }
                return out
            }.value
            if let loaded { chunks = loaded } else { failed = true }
        }
    }
}

private extension View {
    @ViewBuilder
    func bentoFontIf(_ condition: Bool) -> some View {
        if condition { bentoFont(.body) } else { self }
    }
}
