import BentoAPI
import BentoData
import BentoDesign
import Photos
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Fotos, the first tab (product/android.md §4): the timeline of every photo and video by the day it was taken,
/// the one card that matters, the live backup banner and Recuerdos above it, quick filters, selection with batch
/// actions, the viewer zooming out of its tile, uploads from the person's library and photo backup setup.
struct PhotosScreen: View {
    let scrollToTop: Int
    let tabBarHeight: CGFloat
    let onNavigate: (AppRoute) -> Void
    @Environment(PhotosServices.self) private var services: PhotosServices?

    var body: some View {
        if let services {
            PhotosHome(services: services, scrollToTop: scrollToTop, tabBarHeight: tabBarHeight,
                       onNavigate: onNavigate)
        } else {
            // The engine could not be set up: the shell shows its own problem banner.
            ScrollView {
                BentoEmptyState("Tus fotos aparecerán aquí",
                                message: "Respalda las fotos de este teléfono o sube algunas para empezar.",
                                icon: .photos) { EmptyView() }
                    .bentoGutters()
                    .padding(.top, BentoSpacing.s8)
            }
        }
    }
}

/// The sheets Fotos opens.
enum PhotosSheet: Identifiable {
    case addToAlbum(SelectionSnapshot)
    case move(SelectionSnapshot)
    case telegram([AssetResponse])
    case editDate(SelectionSnapshot)
    case backup
    case freeUp

    var id: String {
        switch self {
        case .addToAlbum: "album"
        case .move: "move"
        case .telegram: "telegram"
        case .editDate: "date"
        case .backup: "backup"
        case .freeUp: "freeUp"
        }
    }
}

private struct PhotosHome: View {
    let services: PhotosServices
    let scrollToTop: Int
    let tabBarHeight: CGFloat
    let onNavigate: (AppRoute) -> Void

    @State private var status: PhotosStatus
    @State private var actions: MediaActions
    @State private var selection = PhotoSelection()
    @State private var filter: TimelineFilter = .all
    @State private var sheet: PhotosSheet?
    @State private var viewer: ViewerRequest?
    @State private var viewerCurrent: String?
    @State private var jumpDay: String?
    @State private var reveal: String?
    @State private var pickerShown = false
    @State private var pickerItems: [PhotosPickerItem] = []
    @State private var uploading = false
    @Namespace private var zoom
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    init(services: PhotosServices, scrollToTop: Int, tabBarHeight: CGFloat, onNavigate: @escaping (AppRoute) -> Void) {
        self.services = services
        self.scrollToTop = scrollToTop
        self.tabBarHeight = tabBarHeight
        self.onNavigate = onNavigate
        _status = State(initialValue: PhotosStatus(services: services))
        _actions = State(initialValue: MediaActions(services: services))
    }

    private var store: TimelineStore { services.timeline(filter) }

    private var density: Binding<GridDensity> {
        Binding(get: { services.prefs.density }, set: { services.prefs.density = $0 })
    }

    private var bottomInset: CGFloat { tabBarHeight + (selection.active ? 76 : BentoSpacing.s6) }

    var body: some View {
        let store = store
        content(store)
            .ignoresSafeArea(.container, edges: .bottom)
            .overlay(alignment: .top) {
                if selection.active {
                    PhotosSelectionTopBar(count: selection.count, onClose: clearSelection) { selectAll(store) }
                        .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                }
            }
            .overlay(alignment: .bottom) {
                if selection.active {
                    SelectionActionBar(
                        snapshot: selection.snapshot(),
                        busy: actions.busy,
                        onShare: { snapshot in
                            actions.export(.share) { actions.share(snapshot.explicit) }
                        },
                        onAddToAlbum: { sheet = .addToAlbum($0) },
                        onFavorite: { snapshot, on in
                            actions.favorite(snapshot, on)
                            clearSelection()
                        },
                        onDelete: { snapshot in
                            actions.trash(snapshot)
                            clearSelection()
                        },
                        onEditDate: { sheet = .editDate($0) },
                        onMove: { sheet = .move($0) },
                        onSaveToPhotos: { snapshot in
                            actions.export(.saveToPhotos) { actions.saveToPhotos(snapshot.explicit) }
                            clearSelection()
                        },
                        onTelegram: { sheet = .telegram($0.explicit) }
                    )
                    .padding(.bottom, tabBarHeight + BentoSpacing.s3)
                    .bentoGutters()
                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                }
            }
            .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: selection.active)
            .task(id: filter) { store.start() }
            .task { await status.run() }
            .onChange(of: scenePhase) { _, phase in if phase == .active { status.refresh() } }
            .onAppear {
                actions.snackbar = snackbar
                actions.onTrashed = { [selection] ids in selection.drop(ids) }
            }
            .sheet(item: $sheet) { sheet in sheetContent(sheet) }
            .sheet(item: $actions.shareItems, onDismiss: { actions.cleanExports() }) { items in
                PhotosShareSheet(urls: items.urls).ignoresSafeArea()
            }
            .sheet(item: $actions.pendingDisclosure) { kind in
                PhotosDisclosureSheet(kind: kind, onConfirm: { hide in actions.confirmDisclosure(hideNextTime: hide) },
                                         onCancel: { actions.cancelDisclosure() })
            }
            .photosPicker(isPresented: $pickerShown, selection: $pickerItems, maxSelectionCount: 200,
                          matching: .any(of: [.images, .videos]), preferredItemEncoding: .current)
            .onChange(of: pickerItems) { _, items in
                guard !items.isEmpty else { return }
                pickerItems = []
                upload(items)
            }
            .fullScreenCover(item: $viewer, onDismiss: { reveal = viewerCurrent }) { request in
                ViewerScreen(request: request, actions: actions, current: $viewerCurrent, onNavigate: onNavigate)
                    .environment(services)
                    .environment(\.bentoImageLoader, services.images)
                    .bentoZoomDestination(id: viewerCurrent ?? request.startID, in: zoom)
            }
    }

    // MARK: Content

    @ViewBuilder
    private func content(_ store: TimelineStore) -> some View {
        let hasGrid = !store.months.isEmpty || store.cached != nil
        if hasGrid && !store.isEmpty {
            PhotosTimelineView(
                store: store,
                selection: selection,
                density: density,
                scrollToTop: scrollToTop,
                jump: $jumpDay,
                reveal: $reveal,
                zoom: zoom,
                bottomInset: bottomInset,
                actions: tileActions(store)
            ) {
                header(store)
            }
            .id(filter.wire)
            .transition(.opacity)
        } else {
            ScrollView {
                VStack(spacing: 0) {
                    header(store)
                    placeholder(store)
                        .bentoGutters()
                        .padding(.top, BentoSpacing.s4)
                }
                .padding(.bottom, bottomInset)
            }
            .refreshable {
                status.refresh()
                await store.refresh()
            }
        }
    }

    @ViewBuilder
    private func placeholder(_ store: TimelineStore) -> some View {
        switch store.phase {
        case .failed:
            BentoErrorState("No pudimos cargar tus fotos. Tu biblioteca sigue a salvo.",
                            announcement: String(localized: "No pudimos cargar tus fotos. Tu biblioteca sigue a salvo.")) {
                store.retry()
            }
        case .ready:
            emptyState
                .bentoAppear(order: 1)
        case .idle, .loading:
            BentoLoadingState()
        }
    }

    @ViewBuilder
    private var emptyState: some View {
        switch filter {
        case .all:
            if status.backupOn == true, let progress = status.progress, progress.active {
                BentoEmptyState("Preparando tus fotos y videos…",
                                message: "Tus fotos y videos se cifran en tu teléfono y aparecerán aquí conforme se suban.",
                                icon: .cloudUpload) { EmptyView() }
            } else {
                BentoEmptyState("Tus fotos aparecerán aquí",
                                message: "Respalda las fotos de este teléfono o sube algunas para empezar.",
                                icon: .photos) {
                    BentoButton("Respaldar fotos del teléfono", icon: .cloudUpload, variant: .primary) {
                        sheet = .backup
                    }
                    BentoButton("Subir fotos", icon: .upload, variant: .ghost, isLoading: uploading) {
                        pickerShown = true
                    }
                }
            }
        case .favorites:
            BentoEmptyState("Aún no hay favoritos",
                            message: "Toca el corazón en una foto para tenerla siempre a mano aquí.",
                            icon: .heart) { EmptyView() }
        case .videos:
            BentoEmptyState("Aún no hay videos", message: "Los videos que respaldes o subas aparecen aquí.",
                            icon: .videos) { EmptyView() }
        case .screenshots:
            BentoEmptyState("Aún no hay capturas", message: "Las capturas de pantalla que respaldes aparecen aquí.",
                            icon: .screenshots) { EmptyView() }
        default:
            BentoEmptyState("No hay fotos con este filtro", message: "Prueba con otro filtro o vuelve a Todas.",
                            icon: .filter) {
                BentoButton("Ver todas") { setFilter(.all) }
            }
        }
    }

    // MARK: Header

    private func header(_ store: TimelineStore) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            BentoPageHeader("Fotos") {
                if uploading {
                    BentoProgressRing(progress: nil, size: 20, lineWidth: 2)
                        .accessibilityLabel(Text("Subiendo…"))
                }
                PhotosMenu(
                    density: density,
                    onSelect: { withBentoAnimation(.state) { selection.modeOn = true } },
                    onUpload: { pickerShown = true },
                    onBackup: { sheet = .backup },
                    onFreeUp: { sheet = .freeUp },
                    onSettings: { onNavigate(.settings) }
                )
            }
            .bentoAppear(order: 0)
            FilterChips(filter: filter) { setFilter($0) }
                .padding(.horizontal, -BentoSpacing.s4)
            if let card = status.card, filter == .all {
                StatusCardView(card: card, onAction: { cardAction(card) },
                               onDismiss: card.dismissible ? { withBentoAnimation(.layer) { status.dismissCard() } } : nil)
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            if let progress = status.progress, status.backupOn == true, progress.active || progress.isWaiting {
                BackupBanner(progress: progress, onSettings: { onNavigate(.settings) })
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            if let memory = status.memory, filter == .all, !store.isEmpty {
                MemoryCard(memory: memory, onOpen: { jumpDay = memory.day },
                           onDismiss: { withBentoAnimation(.layer) { status.dismissMemory() } })
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
        }
        .bentoGutters()
        .padding(.bottom, BentoSpacing.s2)
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: status.card)
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: status.progress)
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: status.memory?.day)
    }

    private func setFilter(_ next: TimelineFilter) {
        guard next != filter else { return }
        clearSelection()
        BentoHaptics.perform(.segmentTick)
        withBentoAnimation(.state) { filter = next }
    }

    private func cardAction(_ card: PhotosCard) {
        switch card {
        case .noCloud, .backupOff: sheet = .backup
        case .signInNeeded, .kitPending: onNavigate(.settings)
        case .partialAccess: PhotoAccess.managePartialAccess()
        }
    }

    // MARK: Selection

    private func clearSelection() {
        withBentoAnimation(.state) { selection.clear() }
    }

    private func selectAll(_ store: TimelineStore) {
        let loaded = store.loadedItems.map(\.asset)
        let complete = !store.months.isEmpty && store.months.allSatisfy { store.isComplete($0.id) }
        Task {
            await selection.selectSpan(.all, loaded: loaded, complete: complete,
                                       resolve: { try await store.select($0) })
        }
    }

    private func tileActions(_ store: TimelineStore) -> TileActions {
        TileActions(
            open: { item in open(item, store: store) },
            favorite: { asset in actions.favorite([asset], !asset.favorite) },
            share: { asset in actions.export(.share) { actions.share([asset]) } },
            delete: { asset in actions.trash([asset.id]) }
        )
    }

    private func open(_ item: TimelineItem, store: TimelineStore) {
        let feed: ViewerFeed = store.months.isEmpty
            ? .list(store.cached ?? [item.asset], overlay: services.overlay)
            : .timeline(store)
        viewerCurrent = item.id
        viewer = ViewerRequest(startID: item.id, feed: feed)
    }

    // MARK: Sheets

    @ViewBuilder
    private func sheetContent(_ sheet: PhotosSheet) -> some View {
        Group {
            switch sheet {
            case let .addToAlbum(snapshot):
                PhotosAlbumSheet(
                    onPick: { album in
                        actions.addToAlbum(album, snapshot)
                        finishSheet()
                    },
                    onCreate: { title in
                        actions.createAlbum(title, snapshot)
                        finishSheet()
                    }
                )
            case let .move(snapshot):
                PhotosMoveSheet { folderID, name in
                    actions.move(snapshot, folderID: folderID, folderName: name)
                    finishSheet()
                }
            case let .telegram(assets):
                PhotosTelegramSheet(assets: assets) { chat, light in
                    actions.sendTelegram(assets, chat: chat, light: light)
                    finishSheet()
                }
            case let .editDate(snapshot):
                PhotosDateSheet(count: snapshot.count, single: snapshot.count == 1 ? snapshot.explicit.first : nil) { result in
                    if snapshot.count == 1, let asset = snapshot.explicit.first, case let .set(local, offset) = result {
                        actions.editDate(asset, takenLocal: local, offset: offset)
                    } else {
                        actions.editDates(snapshot, result)
                    }
                    finishSheet()
                }
            case .backup:
                BackupSetupSheet { self.sheet = nil }
            case .freeUp:
                FreeUpSpaceSheet { self.sheet = nil }
            }
        }
        .environment(services)
        .environment(\.bentoImageLoader, services.images)
        .environment(snackbar)
    }

    private func finishSheet() {
        sheet = nil
        clearSelection()
    }

    // MARK: Upload

    /// Uploads picked photos and videos into the current space; they land on the day they were taken.
    private func upload(_ items: [PhotosPickerItem]) {
        let binary = services.binary
        let space = services.space.wire()
        uploading = true
        snackbar.show(String(localized: "Subiendo tus fotos. Aparecerán en la fecha en que las tomaste."))
        Task {
            var duplicates = 0
            var failures = 0
            for item in items {
                do {
                    guard let picked = try await item.loadTransferable(type: PickedMedia.self) else {
                        failures += 1
                        continue
                    }
                    defer { try? FileManager.default.removeItem(at: picked.url.deletingLastPathComponent()) }
                    let type = UTType(filenameExtension: picked.url.pathExtension)
                    let file = UploadFile(url: picked.url, fileName: picked.url.lastPathComponent,
                                          mimeType: type?.preferredMIMEType ?? "application/octet-stream")
                    let response = try await binary.uploadAsset(file, spaceID: space)
                    if response.duplicate { duplicates += 1 }
                } catch {
                    failures += 1
                }
            }
            uploading = false
            services.invalidations.invalidate(.timeline, .drive, .search)
            if failures > 0 {
                snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
            } else if duplicates > 0 {
                snackbar.show(String(localized: "\(duplicates) ya estaban en Bento"))
            }
        }
    }
}

/// A photo or video from the system picker, copied out of the picker's temporary file.
struct PickedMedia: Transferable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { received in try copy(received) }
        FileRepresentation(importedContentType: .image) { received in try copy(received) }
    }

    private static func copy(_ received: ReceivedTransferredFile) throws -> PickedMedia {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("bento-picked-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let target = folder.appendingPathComponent(MediaActions.safeName(received.file.lastPathComponent))
        try FileManager.default.copyItem(at: received.file, to: target)
        return PickedMedia(url: target)
    }
}

// MARK: - Header pieces

/// The overflow menu of Fotos: selection, grid size, upload, backup and freeing space.
private struct PhotosMenu: View {
    @Binding var density: GridDensity
    let onSelect: () -> Void
    let onUpload: () -> Void
    let onBackup: () -> Void
    let onFreeUp: () -> Void
    let onSettings: () -> Void

    var body: some View {
        Menu {
            Button(action: onSelect) { Label("Seleccionar", systemImage: BentoIcon.select.systemName) }
            Button(action: onUpload) { Label("Subir fotos", systemImage: BentoIcon.upload.systemName) }
            Divider()
            Picker(selection: $density) {
                Text("Grandes").tag(GridDensity.large)
                Text("Cómodas").tag(GridDensity.comfortable)
                Text("Compactas").tag(GridDensity.dense)
                Text("Por mes").tag(GridDensity.month)
                Text("Por año").tag(GridDensity.year)
            } label: {
                Label("Tamaño de la cuadrícula", systemImage: BentoIcon.grid.systemName)
            }
            .pickerStyle(.menu)
            Divider()
            Button(action: onBackup) { Label("Respaldar fotos del teléfono", systemImage: BentoIcon.cloudUpload.systemName) }
            Button(action: onFreeUp) { Label("Liberar espacio", systemImage: BentoIcon.thisPhone.systemName) }
            Button(action: onSettings) { Label("Ajustes de respaldo", systemImage: BentoIcon.settings.systemName) }
        } label: {
            BentoSymbol(.more, size: .large)
                .foregroundStyle(BentoColor.ink)
                .bentoTouchTarget()
        }
        .accessibilityLabel(Text("Más opciones"))
    }
}

/// Quick filters over the timeline, in a row that scrolls sideways.
private struct FilterChips: View {
    let filter: TimelineFilter
    let onPick: (TimelineFilter) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: BentoSpacing.s2) {
                ForEach(TimelineFilter.quick, id: \.wire) { option in
                    BentoChip(option.title, icon: option.icon, isSelected: option == filter) { onPick(option) }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
        }
        .scrollClipDisabled()
    }
}

extension TimelineFilter {
    var title: LocalizedStringKey {
        switch self {
        case .all: "Todas"
        case .favorites: "Favoritos"
        case .videos: "Videos"
        case .screenshots: "Capturas"
        case .motion: "Movimiento"
        case .album: "Álbum"
        case .device: "Dispositivo"
        case .person: "Persona"
        }
    }

    var icon: BentoIcon? {
        switch self {
        case .all: .photos
        case .favorites: .heart
        case .videos: .videos
        case .screenshots: .screenshots
        case .motion: .sparkles
        default: nil
        }
    }
}

/// The one card above the grid.
private struct StatusCardView: View {
    let card: PhotosCard
    let onAction: () -> Void
    let onDismiss: (() -> Void)?

    var body: some View {
        switch card {
        case .noCloud:
            BentoAttentionCard("Respalda gratis en tu Telegram lo que guardes aquí",
                               message: "Hoy solo están en este teléfono. Si lo pierdes, se pierden con él.",
                               actionTitle: "Activar respaldo", tone: .warning, icon: .cloudOff,
                               onAction: onAction, onDismiss: onDismiss)
        case .signInNeeded:
            BentoAttentionCard("Bento se desconectó de Telegram",
                               message: "Tu biblioteca sigue aquí. Vuelve a conectar para sincronizar.",
                               actionTitle: "Volver a conectar", tone: .warning, icon: .warning,
                               onAction: onAction, onDismiss: onDismiss)
        case .kitPending:
            BentoAttentionCard("Guarda tu kit de recuperación",
                               message: "Es la única forma de recuperar tu nube sin otro dispositivo.",
                               actionTitle: "Guardar kit", tone: .accent, icon: .key,
                               onAction: onAction, onDismiss: onDismiss)
        case let .partialAccess(visible):
            BentoAttentionCard("Bento solo ve \(visible) fotos",
                               message: "Elige más fotos o permite todas para respaldarlas.",
                               actionTitle: "Permitir todas", tone: .warning, icon: .photos,
                               onAction: onAction, onDismiss: onDismiss)
        case .backupOff:
            BentoAttentionCard("Respalda las fotos de este teléfono",
                               message: "Se cifran antes de salir y quedan en tu nube.",
                               actionTitle: "Respaldar fotos", tone: .accent, icon: .cloudUpload,
                               onAction: onAction, onDismiss: onDismiss)
        }
    }
}

/// The live backup banner: what the backup is doing, how much is left and a progress bar.
private struct BackupBanner: View {
    let progress: BackupLiveProgress
    let onSettings: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            HStack(alignment: .top, spacing: BentoSpacing.s3) {
                BentoSymbol(progress.isWaiting ? .pause : .cloudUpload)
                    .foregroundStyle(progress.isWaiting ? BentoColor.warningInk : BentoColor.accentInk)
                    .symbolEffect(.pulse, isActive: !progress.isWaiting)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                    detail.bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted).monospacedDigit()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
                BentoIconButton(.settings, label: "Ajustes de respaldo", dense: true, action: onSettings)
                    .padding(.top, -8)
            }
            if !progress.isWaiting {
                BentoProgressBar(progress: progress.scanning ? nil : progress.fraction, height: 4)
            }
        }
        .padding(14)
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
    }

    private var title: LocalizedStringKey {
        if progress.paused { return "Respaldo en pausa" }
        switch progress.waitReason {
        case "wifi": return "Esperando Wi-Fi para respaldar"
        case "charging": return "Esperando cargador para respaldar"
        case "battery": return "Respaldo en pausa por batería"
        case "offline": return "Sin conexión para respaldar"
        case "thermal": return "Respaldo en pausa para evitar calor"
        default: break
        }
        if progress.effectivePaused { return "Respaldo en pausa" }
        return progress.scanning && progress.filesTotal == 0 ? "Preparando tus fotos y videos…"
            : "Respaldando tus fotos y videos"
    }

    private var detail: Text {
        if progress.scanning && progress.filesTotal == 0 { return Text("Analizando tu galería para empezar a subir…") }
        if progress.filesTotal > 0 {
            return Text("\(progress.filesDone) de \(progress.filesTotal) elementos")
        }
        return Text("Quedan \(progress.totalPending) elementos por subir")
    }
}

/// Recuerdos: "Hace 3 años · 24 fotos" over the day's cover, opening that day in the grid.
private struct MemoryCard: View {
    let memory: PhotoMemoryResponse
    let onOpen: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(spacing: 14) {
            BentoAsyncImage(.thumbnail(memory.coverAssetId, size: .medium)) { phase in
                ZStack {
                    BentoColor.sunken
                    if case let .success(image) = phase {
                        image.resizable().scaledToFill().transition(.opacity)
                    }
                }
            }
            .frame(width: 64, height: 64)
            .clipShape(BentoShape.rounded(BentoRadius.md))
            .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Hace \(memory.yearsAgo) años").bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                Text(verbatim: "\(MediaFormat.longDate(memory.day)) · \(String(localized: "\(memory.count) fotos"))")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                BentoTextAction("Ver ese día", action: onOpen).padding(.top, 2)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            BentoIconButton(.close, label: "Ocultar este recuerdo", dense: true, action: onDismiss)
        }
        .padding(BentoSpacing.s3)
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .contentShape(BentoShape.card)
        .onTapGesture(perform: onOpen)
        .accessibilityElement(children: .combine)
        .accessibilityAction(named: Text("Ver ese día"), onOpen)
        .accessibilityAction(named: Text("Ocultar este recuerdo"), onDismiss)
    }
}

// MARK: - Selection bars

/// "12 seleccionados" with close and Seleccionar todo, over the top of the grid.
struct PhotosSelectionTopBar: View {
    let count: Int
    let onClose: () -> Void
    let onSelectAll: (() -> Void)?

    var body: some View {
        HStack(spacing: BentoSpacing.s2) {
            BentoIconButton(.close, label: "Cerrar", action: onClose)
            Text("\(count) seleccionados")
                .bentoFont(.bodyStrong)
                .monospacedDigit()
                .foregroundStyle(BentoColor.ink)
                .contentTransition(.numericText(value: Double(count)))
                .animation(BentoMotion.state.current, value: count)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
            if let onSelectAll { BentoTextAction("Seleccionar todo", action: onSelectAll) }
        }
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.vertical, BentoSpacing.s1)
        .background(BentoColor.surface.shadow(.drop(color: .black.opacity(0.06), radius: 6, y: 2)))
    }
}

/// The floating batch bar: share, album, favorite, trash, and the rest in "Más". Exports need every selected photo
/// loaded (they stream originals), so they hide while a server range is selected.
private struct SelectionActionBar: View {
    let snapshot: SelectionSnapshot
    let busy: Bool
    let onShare: (SelectionSnapshot) -> Void
    let onAddToAlbum: (SelectionSnapshot) -> Void
    let onFavorite: (SelectionSnapshot, Bool) -> Void
    let onDelete: (SelectionSnapshot) -> Void
    let onEditDate: (SelectionSnapshot) -> Void
    let onMove: (SelectionSnapshot) -> Void
    let onSaveToPhotos: (SelectionSnapshot) -> Void
    let onTelegram: (SelectionSnapshot) -> Void

    var body: some View {
        let empty = snapshot.count == 0
        let allFavorite = !snapshot.hasUnloaded && !snapshot.explicit.isEmpty && snapshot.explicit.allSatisfy(\.favorite)
        HStack(spacing: 0) {
            if !snapshot.hasUnloaded {
                item(.share, "Compartir", busy: busy) { onShare(snapshot) }
            }
            item(.albums, "Añadir a álbum") { onAddToAlbum(snapshot) }
            item(allFavorite ? .heartFilled : .heart, allFavorite ? "Quitar de favoritos" : "Favorito") {
                onFavorite(snapshot, !allFavorite)
            }
            item(.delete, "Eliminar") { onDelete(snapshot) }
            Menu {
                Button { onEditDate(snapshot) } label: {
                    Label("Editar fecha y hora", systemImage: BentoIcon.calendar.systemName)
                }
                Button { onMove(snapshot) } label: {
                    Label("Mover a carpeta", systemImage: BentoIcon.move.systemName)
                }
                if !snapshot.hasUnloaded {
                    Button { onSaveToPhotos(snapshot) } label: {
                        Label("Guardar en Fotos", systemImage: BentoIcon.saveToPhone.systemName)
                    }
                    Button { onTelegram(snapshot) } label: {
                        Label("Enviar por Telegram…", systemImage: BentoIcon.telegram.systemName)
                    }
                }
            } label: {
                barLabel(.more, "Más")
            }
            .accessibilityLabel(Text("Más acciones"))
        }
        .disabled(empty)
        .opacity(empty ? 0.5 : 1)
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.vertical, 6)
        .background(BentoColor.lacquer, in: Capsule())
        .overlay { Capsule().strokeBorder(BentoColor.lacquerLine, lineWidth: 1) }
        .bentoShadow(.md, in: Capsule(), fill: BentoColor.lacquer)
        .bentoAnimation(.state, value: snapshot.hasUnloaded)
    }

    private func item(_ icon: BentoIcon, _ title: LocalizedStringKey, busy: Bool = false,
                      action: @escaping () -> Void) -> some View {
        Button(action: action) {
            if busy {
                BentoProgressRing(progress: nil, size: 20, lineWidth: 2, tint: BentoColor.onLacquer)
                    .frame(maxWidth: .infinity, minHeight: 48)
            } else {
                barLabel(icon, title)
            }
        }
        .buttonStyle(BentoPressStyle(scale: 0.92))
        .accessibilityLabel(Text(title))
    }

    private func barLabel(_ icon: BentoIcon, _ title: LocalizedStringKey) -> some View {
        VStack(spacing: 2) {
            BentoSymbol(icon, size: .large)
            Text(title).bentoFont(.caption).lineLimit(1).minimumScaleFactor(0.7)
        }
        .foregroundStyle(BentoColor.onLacquer)
        .frame(maxWidth: .infinity, minHeight: 48)
        .contentShape(Rectangle())
    }
}

extension View {
    /// The viewer side of the zoom transition (iOS 18); the standard cover on iOS 17.
    @ViewBuilder
    func bentoZoomDestination(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            navigationTransition(.zoom(sourceID: id, in: namespace))
        } else {
            self
        }
    }
}

#Preview("Selection bar") {
    VStack {
        PhotosSelectionTopBar(count: 12, onClose: {}, onSelectAll: {})
        Spacer()
        SelectionActionBar(
            snapshot: SelectionSnapshot(explicit: []), busy: false,
            onShare: { _ in }, onAddToAlbum: { _ in }, onFavorite: { _, _ in }, onDelete: { _ in },
            onEditDate: { _ in }, onMove: { _ in }, onSaveToPhotos: { _ in }, onTelegram: { _ in }
        )
        .padding()
    }
    .background(BentoColor.tray)
}

#Preview("Memory and banner") {
    VStack(spacing: 12) {
        MemoryCard(memory: PhotoMemoryResponse(count: 24, coverAssetId: "a", cursor: "c", day: "2023-03-12", yearsAgo: 3),
                   onOpen: {}, onDismiss: {})
        BackupBanner(progress: BackupLiveProgress(enabledFolders: 1, filesDone: 120, filesTotal: 480), onSettings: {})
        StatusCardView(card: .backupOff, onAction: {}, onDismiss: {})
    }
    .padding()
    .background(BentoColor.tray)
}
