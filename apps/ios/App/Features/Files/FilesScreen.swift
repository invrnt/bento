import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Archivos, the root of the Files tab (inside the shell's `TabRoot` scroll view, under the search pill). Folders open
/// in place, like Android: the breadcrumb and a swipe from the left edge go up, and the `+ Nuevo` button of the shell
/// adds to the folder on screen. `onSearch` opens Buscar (scoped by "Buscar en esta carpeta").
struct FilesRootScreen: View {
    let services: FilesServices?
    var onSearch: () -> Void = {}

    var body: some View {
        if let services {
            FilesBrowserView(model: services.browser, services: services, onSearch: onSearch)
                .id(services.browser.space.id)
                .filesEnvironment(services)
        } else {
            BentoErrorState("No se pudo abrir esta carpeta.", title: "El motor no pudo arrancar")
                .padding(.top, BentoSpacing.s8)
        }
    }
}

struct FilesBrowserView: View {
    @Bindable var model: FilesBrowserModel
    let services: FilesServices
    let onSearch: () -> Void
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicType
    @Namespace private var zoom
    @State private var liveSeen: Int?
    @State private var edgeDrag: CGFloat = 0

    private static let topID = "files-top"

    var body: some View {
        ScrollViewReader { proxy in
            VStack(alignment: .leading, spacing: 0) {
                Color.clear.frame(height: 0).id(Self.topID)
                header
                    .padding(.bottom, BentoSpacing.s2)
                if !model.isRoot {
                    breadcrumbs
                        .padding(.bottom, BentoSpacing.s1)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                }
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    Section {
                        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                            notices
                            listing
                        }
                        .padding(.top, BentoSpacing.s2)
                    } header: {
                        toolbar
                    }
                }
            }
            .offset(x: reduceMotion ? 0 : edgeDrag * 0.35)
            .opacity(1 - Double(min(edgeDrag, 160)) / 480)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.bottom, 88)
            .onChange(of: model.folderID) {
                withAnimation(BentoMotion.layer.animation(reduceMotion: reduceMotion)) {
                    proxy.scrollTo(Self.topID, anchor: .top)
                }
            }
            .onChange(of: model.reveal) { _, id in
                guard let id else { return }
                Task {
                    try? await Task.sleep(for: .milliseconds(120))
                    withAnimation(BentoMotion.layer.animation(reduceMotion: reduceMotion)) {
                        proxy.scrollTo(id, anchor: .center)
                    }
                    model.revealShown()
                }
            }
        }
        .simultaneousGesture(edgeSwipe)
        .bentoAnimation(.settle, value: model.isRoot)
        .onAppear {
            model.snackbar = snackbar
            model.exporter.snackbar = snackbar
            model.start()
        }
        .task(id: services.live.version(.drive)) {
            let version = services.live.version(.drive)
            if liveSeen != nil, liveSeen != version { model.load(quiet: true) }
            liveSeen = version
        }
        .sheet(item: $model.sheet) { sheet in sheetView(sheet) }
        .fullScreenCover(item: $model.preview) { preview in
            FilePreviewScreen(preview: preview, services: services) { model.preview = nil }
                .filesZoomDestination(id: preview.id, in: zoom)
                .filesEnvironment(services)
        }
        .fileExportFlow(model.exporter)
    }

    // MARK: Header

    private var header: some View {
        BentoPageHeader("\(model.folderName ?? String(localized: "Archivos"))") {
            HStack(spacing: BentoSpacing.s1) {
                BentoIconButton(model.layout == .list ? .grid : .list,
                                label: model.layout == .list ? "Ver como cuadrícula" : "Ver como lista") {
                    model.toggleLayout()
                }
                .accessibilityIdentifier("files-layout")
                Menu {
                    Button { model.beginSelection() } label: {
                        Label("Seleccionar", systemImage: BentoIcon.select.systemName)
                    }
                    .disabled(model.items.isEmpty)
                    Button {
                        services.searchScope = model.isRoot ? nil
                            : Destination(id: model.folderID, name: model.folderName ?? "", spaceID: model.space.id)
                        onSearch()
                    } label: {
                        Label(model.isRoot ? "Buscar en Bento" : "Buscar en esta carpeta",
                              systemImage: BentoIcon.search.systemName)
                    }
                    Button { model.sheet = .newFolder } label: {
                        Label("Nueva carpeta", systemImage: BentoIcon.newFolder.systemName)
                    }
                } label: {
                    BentoSymbol(.more, size: .large, weight: .semibold)
                        .foregroundStyle(BentoColor.ink)
                        .bentoTouchTarget()
                }
                .accessibilityLabel(Text("Opciones"))
            }
        }
        .contentTransition(.opacity)
        .bentoAppear(order: 0)
    }

    private var breadcrumbs: some View {
        HStack(spacing: BentoSpacing.s1) {
            BentoIconButton(.back, label: "Subir un nivel", dense: true) { model.up() }
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 2) {
                        crumb(String(localized: "Archivos"), id: "crumb-root") {
                            model.jump(to: DriveBreadcrumbResponse(folderId: nil, name: ""))
                        }
                        ForEach(Array(model.breadcrumbs.enumerated()), id: \.offset) { index, item in
                            BentoSymbol(.chevronRight, size: .custom(12), weight: .semibold)
                                .foregroundStyle(BentoColor.inkSubtle)
                            crumb(item.name, id: "crumb-\(index)", current: index == model.breadcrumbs.count - 1) {
                                model.jump(to: item)
                            }
                        }
                    }
                    .padding(.trailing, BentoSpacing.s4)
                }
                .onChange(of: model.breadcrumbs.count, initial: true) { _, count in
                    proxy.scrollTo("crumb-\(count - 1)", anchor: .trailing)
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Ruta: \(([String(localized: "Archivos")] + model.breadcrumbs.map(\.name)).joined(separator: " › "))"))
    }

    private func crumb(_ title: String, id: String, current: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(verbatim: title)
                .bentoFont(current ? .labelStrong : .label)
                .foregroundStyle(current ? BentoColor.ink : BentoColor.inkMuted)
                .lineLimit(1)
                .padding(.horizontal, BentoSpacing.s2)
                .frame(minHeight: 36)
                .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle())
        .disabled(current)
        .id(id)
    }

    // MARK: Toolbar (pinned)

    @ViewBuilder
    private var toolbar: some View {
        Group {
            if model.selecting {
                selectionBar
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            } else {
                HStack(spacing: BentoSpacing.s2) {
                    sortMenu
                    Spacer(minLength: 0)
                    if !model.isRoot {
                        BentoIconButton(.search, label: "Buscar en esta carpeta", dense: true) {
                            services.searchScope = Destination(id: model.folderID, name: model.folderName ?? "",
                                                               spaceID: model.space.id)
                            onSearch()
                        }
                    }
                }
                .transition(.opacity)
            }
        }
        .padding(.vertical, BentoSpacing.s1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(BentoColor.tray)
        .bentoAnimation(.state, value: model.selecting)
    }

    private var sortMenu: some View {
        Menu {
            Picker(selection: Binding(get: { model.sort.field }, set: { field in
                var sort = model.sort
                sort.field = field
                model.setSort(sort)
            })) {
                ForEach(SortField.allCases, id: \.self) { field in
                    Text(field.title).tag(field)
                }
            } label: {
                Text("Ordenar esta carpeta")
            }
            Picker(selection: Binding(get: { model.sort.descending }, set: { descending in
                var sort = model.sort
                sort.descending = descending
                model.setSort(sort)
            })) {
                Label("Ascendente", systemImage: "arrow.up").tag(false)
                Label("Descendente", systemImage: "arrow.down").tag(true)
            } label: {
                Text("Orden")
            }
            Section("Bento recuerda el orden de cada carpeta.") {}
        } label: {
            FilesChipLabel(title: Text("Ordenado por \(model.sort.field.inlineTitle)"),
                           icon: .sort, trailingIcon: model.sort.descending ? .chevronDown : .chevronUp)
        }
        .accessibilityIdentifier("files-sort")
    }

    private var selectionBar: some View {
        let selected = model.selectedItems
        let files = selected.filter { $0.asset != nil }
        let allPinned = !files.isEmpty && files.allSatisfy { ItemBadge.isPinned($0.asset!, pinned: model.pinned) }
        return VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            HStack(spacing: BentoSpacing.s2) {
                BentoIconButton(.close, label: "Cerrar", variant: .secondary, dense: true) { model.endSelection() }
                Text("\(selected.count) seleccionados")
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                    .contentTransition(.numericText())
                    .frame(maxWidth: .infinity, alignment: .leading)
                BentoTextAction("Seleccionar todo") { model.selectAll() }
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: BentoSpacing.s2) {
                    BentoChip("Compartir", icon: .share) { model.share(files) }.disabled(files.isEmpty)
                    BentoChip("Guardar en Archivos", icon: .saveToPhone) { model.saveToFiles(files) }
                        .disabled(files.isEmpty)
                    BentoChip("Mover", icon: .move) { model.sheet = .move(selected) }.disabled(selected.isEmpty)
                    BentoChip(allPinned ? "Quitar de sin conexión" : "Disponible sin conexión", icon: .download) {
                        model.setPinned(files, !allPinned)
                    }
                    .disabled(files.isEmpty)
                    BentoChip("Eliminar", icon: .trash) { model.trash(selected) }.disabled(selected.isEmpty)
                }
                .padding(.trailing, BentoSpacing.s4)
            }
        }
        .padding(.vertical, BentoSpacing.s1)
    }

    // MARK: Notices

    @ViewBuilder
    private var notices: some View {
        if !services.connectivity.online {
            BentoCallout(tone: .warning,
                         message: "Sin conexión. Ves lo que este teléfono ya tiene; los cambios se enviarán cuando vuelva.",
                         icon: .cloudOff)
                .transition(.bentoSettle(reduceMotion: reduceMotion))
        }
        if model.truncated {
            BentoCallout(message: "Se muestran los primeros \(FilesRepository.maxListing) elementos. Usa la búsqueda para encontrar el resto.",
                         icon: .info)
        }
        if services.uploads.visible {
            UploadCard(queue: services.uploads)
                .transition(.bentoSlideUp(reduceMotion: reduceMotion))
        }
    }

    // MARK: Listing

    @ViewBuilder
    private var listing: some View {
        ZStack(alignment: .top) {
            Group {
                if model.loading && model.items.isEmpty {
                    FilesSkeleton(layout: model.layout)
                        .transition(.opacity)
                } else if model.loadFailed {
                    BentoErrorState(model.offline ? "No hay conexión. Lo intentaremos de nuevo cuando vuelva."
                        : "No se pudo abrir esta carpeta.") { model.load() }
                        .padding(.top, BentoSpacing.s6)
                        .transition(.opacity)
                } else if model.empty {
                    BentoEmptyState(model.isRoot ? "Tu nube está lista" : "Esta carpeta está vacía",
                                    message: model.isRoot
                                        ? "Sube tus primeros archivos con «Nuevo». Se cifran antes de salir del teléfono."
                                        : "Sube archivos o crea una carpeta con «Nuevo».",
                                    icon: model.isRoot ? BentoIcon.cloudDone : BentoIcon.folder)
                        .padding(.top, BentoSpacing.s4)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                } else if model.layout == .grid {
                    grid.transition(.opacity)
                } else {
                    list.transition(.opacity)
                }
            }
            .id(model.folderID ?? "root")
            .transition(folderTransition)
        }
        .bentoAnimation(.state, value: model.layout)
        .bentoAnimation(.state, value: model.loading)
    }

    private var folderTransition: AnyTransition {
        if reduceMotion { return .opacity }
        let shift: CGFloat = model.direction == .forward ? 28 : -28
        return .asymmetric(insertion: .offset(x: shift).combined(with: .opacity), removal: .opacity)
    }

    private var list: some View {
        LazyVStack(spacing: 0) {
            ForEach(Array(model.items.enumerated()), id: \.element.id) { index, item in
                if index > 0 { BentoRowDivider(inset: model.selecting ? 102 : 70) }
                FileRow(item: item, pinned: model.pinned, selecting: model.selecting,
                        selected: model.selection.contains(item.id), actions: actions)
                    .id(item.id)
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
        }
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .clipShape(BentoShape.card)
        .accessibilityIdentifier("files-list")
    }

    private var grid: some View {
        let minimum: CGFloat = dynamicType.isAccessibilitySize ? 200 : 140
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: minimum), spacing: BentoSpacing.s3)],
                         spacing: BentoSpacing.s4) {
            ForEach(model.items) { item in
                FileTile(item: item, pinned: model.pinned, selecting: model.selecting,
                         selected: model.selection.contains(item.id), actions: actions, zoom: zoom)
                    .id(item.id)
                    .transition(.bentoPop(reduceMotion: reduceMotion))
            }
        }
        .accessibilityIdentifier("files-grid")
    }

    private var actions: FileItemActions {
        FileItemActions(
            open: { model.open($0) },
            select: { item in
                if model.selecting { model.toggleSelection(item) } else { model.beginSelection(with: item) }
            },
            share: { model.share([$0]) },
            saveToFiles: { model.saveToFiles([$0]) },
            pin: { model.setPinned([$0], $1) },
            move: { model.sheet = .move([$0]) },
            rename: { item in
                model.nameError = nil
                model.sheet = .rename(item)
            },
            favorite: { model.setFavorite($0, $1) },
            telegram: { item in if let asset = item.asset { model.sheet = .telegram(asset) } },
            details: { model.sheet = .details($0) },
            trash: { model.trash([$0]) }
        )
    }

    // MARK: Gestures and sheets

    /// A swipe from the left edge goes up one level (the stack's own back gesture has nothing to pop at the root).
    private var edgeSwipe: some Gesture {
        DragGesture(minimumDistance: 16, coordinateSpace: .global)
            .onChanged { value in
                guard !model.isRoot, value.startLocation.x < 28, value.translation.width > 0,
                      abs(value.translation.height) < 60 else { return }
                edgeDrag = value.translation.width
            }
            .onEnded { value in
                let went = !model.isRoot && value.startLocation.x < 28 && value.translation.width > 90
                withAnimation(BentoMotion.follow.animation(reduceMotion: reduceMotion)) { edgeDrag = 0 }
                if went { model.up() }
            }
    }

    @ViewBuilder
    private func sheetView(_ sheet: FilesSheet) -> some View {
        switch sheet {
        case .newFolder:
            NewFolderSheet(model: model)
        case let .rename(item):
            RenameSheet(item: item, model: model)
        case let .move(items):
            FolderPickerSheet(title: "Mover a…", confirmTitle: "Mover aquí", services: services, space: model.space,
                              blocked: Set(items.filter(\.isFolder).map(\.id)), start: model.breadcrumbs,
                              onConfirm: { model.move(items, to: $0) }, onCancel: { model.sheet = nil })
        case let .details(item):
            DetailsSheet(item: item, location: [String(localized: "Archivos")] + model.breadcrumbs.map(\.name),
                         pinned: model.pinned) { model.sheet = nil }
        case let .telegram(asset):
            TelegramSheet(asset: asset, repository: services.repository,
                          onSend: { model.sendToTelegram(asset, chat: $0) }, onClose: { model.sheet = nil })
        case let .offline(item):
            OfflineSheet(item: item, onPin: { model.setPinned([item], true) }, onClose: { model.sheet = nil })
        }
    }
}

/// Placeholder rows or tiles while a folder loads for the first time (a calm pulse; still with Reduce Motion).
struct FilesSkeleton: View {
    let layout: FilesLayout
    @State private var pulse = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if layout == .grid {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: BentoSpacing.s3)],
                          spacing: BentoSpacing.s4) {
                    ForEach(0..<6, id: \.self) { _ in
                        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                            BentoShape.rounded(BentoRadius.lg).fill(BentoColor.sunken).aspectRatio(1, contentMode: .fit)
                            Capsule().fill(BentoColor.sunken).frame(width: 90, height: 10)
                        }
                    }
                }
            } else {
                VStack(spacing: 0) {
                    ForEach(0..<7, id: \.self) { index in
                        HStack(spacing: 14) {
                            BentoShape.rounded(BentoRadius.md).fill(BentoColor.sunken).frame(width: 40, height: 40)
                            VStack(alignment: .leading, spacing: 6) {
                                Capsule().fill(BentoColor.sunken).frame(width: CGFloat(120 + index * 17 % 90),
                                                                        height: 11)
                                Capsule().fill(BentoColor.sunken).frame(width: 84, height: 9)
                            }
                            Spacer()
                        }
                        .padding(.horizontal, BentoSpacing.s4)
                        .frame(height: 64)
                    }
                }
                .background(BentoColor.raised, in: BentoShape.card)
            }
        }
        .opacity(pulse ? 0.55 : 1)
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { pulse = true }
        }
        .accessibilityElement()
        .accessibilityLabel(Text("Cargando…"))
    }
}
