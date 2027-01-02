import BentoAPI
import BentoData
import BentoDesign
import PhotosUI
import SwiftUI

// MARK: - + Nuevo

/// `+ Nuevo` (opened by the shell's floating button): upload files, photos or a folder, scan a document, or create a
/// folder, all into the folder on screen. The pickers open over this sheet; it closes once something is chosen.
struct FilesNewSheet: View {
    let services: FilesServices
    let onClose: () -> Void
    @State private var showsDocuments = false
    @State private var showsFolder = false
    @State private var showsPhotos = false
    @State private var showsScanner = false
    @State private var creatingFolder = false
    @State private var photoItems: [PhotosPickerItem] = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var model: FilesBrowserModel { services.browser }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if creatingFolder {
                NameForm(title: "Nueva carpeta", label: "Nombre de la carpeta",
                         initial: String(localized: "Carpeta nueva"), action: "Crear", model: model,
                         onBack: { withBentoAnimation(.settle) { creatingFolder = false } }) { name in
                    model.createFolder(named: name)
                }
                .transition(.asymmetric(insertion: .move(edge: .trailing).combined(with: .opacity),
                                        removal: .move(edge: .trailing).combined(with: .opacity)))
            } else {
                menu.transition(.opacity)
            }
        }
        .bentoSheetStyle(detents: [.medium, .large])
        .onChange(of: model.createdFolders) {
            // The folder was created: the form's work is done.
            if creatingFolder { onClose() }
        }
        .sheet(isPresented: $showsDocuments) {
            DocumentPicker(mode: .files) { urls in
                showsDocuments = false
                onClose()
                model.uploadDocuments(urls)
            } onCancel: { showsDocuments = false }
                .ignoresSafeArea()
        }
        .sheet(isPresented: $showsFolder) {
            DocumentPicker(mode: .folder) { urls in
                showsFolder = false
                onClose()
                if let url = urls.first { model.uploadFolder(url) }
            } onCancel: { showsFolder = false }
                .ignoresSafeArea()
        }
        .fullScreenCover(isPresented: $showsScanner) {
            DocumentScanner { pages in
                showsScanner = false
                onClose()
                model.uploadScan(pages)
            } onCancel: { showsScanner = false }
                .ignoresSafeArea()
        }
        .photosPicker(isPresented: $showsPhotos, selection: $photoItems, maxSelectionCount: nil,
                      selectionBehavior: .ordered, matching: .any(of: [.images, .videos]),
                      preferredItemEncoding: .current)
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            photoItems = []
            onClose()
            model.uploadPhotos(items)
        }
    }

    private var menu: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Añadir a «\(model.folderName ?? String(localized: "Archivos"))»", onClose: onClose)
            ScrollView {
                VStack(spacing: 0) {
                    row("Subir archivos", summary: "Desde Archivos o iCloud Drive", icon: .upload) {
                        showsDocuments = true
                    }
                    BentoRowDivider(inset: 66)
                    row("Subir fotos o videos", summary: "Desde tu fototeca", icon: .photos) { showsPhotos = true }
                    BentoRowDivider(inset: 66)
                    row("Subir una carpeta", summary: "Se recrean sus carpetas aquí.", icon: .uploadFolder) {
                        showsFolder = true
                    }
                    if DocumentScanner.isSupported {
                        BentoRowDivider(inset: 66)
                        row("Escanear documento", summary: "Se guarda como PDF en esta carpeta.", icon: .scan) {
                            showsScanner = true
                        }
                    }
                    BentoRowDivider(inset: 66)
                    row("Nueva carpeta", summary: nil, icon: .newFolder) {
                        model.nameError = nil
                        withBentoAnimation(.settle) { creatingFolder = true }
                    }
                }
            }
        }
    }

    private func row(_ title: LocalizedStringKey, summary: LocalizedStringKey?, icon: BentoIcon,
                     action: @escaping () -> Void) -> some View {
        BentoListRow(title, supporting: summary, action: action) {
            BentoRowIcon(icon, tint: BentoColor.ink)
        }
    }
}

extension FilesBrowserModel {
    /// Photos from `PhotosPicker`: copied out of the picker, then queued.
    func uploadPhotos(_ items: [PhotosPickerItem]) {
        Task {
            var files: [PickedMediaFile] = []
            for item in items {
                if let file = try? await item.loadTransferable(type: PickedMediaFile.self) { files.append(file) }
            }
            if files.count < items.count {
                message(String(localized: "No se pudo leer. Vuelve a compartirlo."), danger: true)
            }
            uploadMedia(files)
        }
    }
}

// MARK: - Names (new folder, rename)

/// A name field with its inline error and the primary action (Nueva carpeta, Renombrar).
struct NameForm: View {
    let title: LocalizedStringKey
    let label: LocalizedStringKey
    let initial: String
    let action: LocalizedStringKey
    let model: FilesBrowserModel
    var onBack: (() -> Void)?
    let onSubmit: (String) -> Void
    @State private var name = ""

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            HStack(spacing: 0) {
                if let onBack {
                    BentoIconButton(.back, label: "Atrás", action: onBack).padding(.leading, BentoSpacing.s2)
                        .padding(.top, BentoSpacing.s4)
                }
                BentoSheetHeader(title)
            }
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                BentoTextField(label, text: $name, error: model.nameError, icon: nil, submitLabel: .done,
                               autofocus: true) { onSubmit(name) }
                BentoButton(action, variant: .primary, fullWidth: true, isLoading: model.busy) { onSubmit(name) }
                    .bentoDisabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            .padding(.horizontal, BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .onAppear { if name.isEmpty { name = initial } }
    }
}

/// Renombrar as its own sheet.
struct RenameSheet: View {
    let item: DriveItemResponse
    let model: FilesBrowserModel

    var body: some View {
        NameForm(title: "Renombrar", label: "Nuevo nombre", initial: item.name, action: "Guardar", model: model) {
            model.rename(item, to: $0)
        }
        .bentoSheetStyle(detents: [.height(300), .medium])
    }
}

/// Nueva carpeta opened outside `+ Nuevo` (the folder picker has its own).
struct NewFolderSheet: View {
    let model: FilesBrowserModel

    var body: some View {
        NameForm(title: "Nueva carpeta", label: "Nombre de la carpeta", initial: String(localized: "Carpeta nueva"),
                 action: "Crear", model: model) { model.createFolder(named: $0) }
            .bentoSheetStyle(detents: [.height(300), .medium])
    }
}

// MARK: - Details

struct DetailsSheet: View {
    let item: DriveItemResponse
    let location: [String]
    let pinned: Set<String>
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Detalles", subtitle: "\(item.name)", onClose: onClose)
            ScrollView {
                BentoSection {
                    detail("Tipo") { FileKinds.fileKind(item).name }
                    if let asset = item.asset {
                        BentoRowDivider()
                        detail("Tamaño") { Text(verbatim: FileSizes.format(asset.sizeBytes)) }
                    } else if let count = item.itemCount {
                        BentoRowDivider()
                        detail("Tamaño") { Text("\(count) elementos") }
                    }
                    if let modified = FileDates.mediumWithTime(item.updatedAt) {
                        BentoRowDivider()
                        detail("Modificado") { Text(verbatim: modified) }
                    }
                    if let taken = FileDates.mediumWithTime(item.asset?.takenAt) {
                        BentoRowDivider()
                        detail("Fecha de la foto") { Text(verbatim: taken) }
                    }
                    BentoRowDivider()
                    detail("Ubicación") { Text(verbatim: location.joined(separator: " › ")) }
                    if let asset = item.asset {
                        BentoRowDivider()
                        detail("Estado") { Text(state(asset)) }
                        BentoRowDivider()
                        detail("Sin conexión") {
                            Text(ItemBadge.isPinned(asset, pinned: pinned)
                                ? "Se guarda en este teléfono para abrirlo sin conexión" : "Se descarga cuando lo abres")
                        }
                    }
                }
                .padding(.horizontal, BentoSpacing.s4)
                .padding(.bottom, BentoSpacing.s6)
            }
        }
        .bentoSheetStyle()
    }

    private func state(_ asset: AssetResponse) -> LocalizedStringKey {
        switch asset.remoteState {
        case "local_only": "Solo en este teléfono por ahora"
        case "uploading": "Subiendo a tu nube"
        case "failed": "No se pudo subir; se reintentará solo"
        default: "Guardado en tu nube"
        }
    }

    private func detail(_ label: LocalizedStringKey, @ViewBuilder value: () -> Text) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            value().bentoFont(.body).foregroundStyle(BentoColor.ink).textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Offline

/// Offline and not pinned: explains how to make it available offline.
struct OfflineSheet: View {
    let item: DriveItemResponse
    let onPin: () -> Void
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("No disponible sin conexión", onClose: onClose)
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                Text("«\(item.name)» no está guardado en este teléfono. Márcalo como «Disponible sin conexión» para abrirlo en cualquier lugar.")
                    .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                    .fixedSize(horizontal: false, vertical: true)
                BentoButton("Disponible sin conexión", icon: .download, variant: .primary, fullWidth: true,
                            action: onPin)
                BentoButton("Cerrar", variant: .ghost, fullWidth: true, action: onClose)
            }
            .padding(.horizontal, BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.height(340), .medium])
    }
}

// MARK: - Telegram

/// Enviar por Telegram: the plaintext notice, chat search and the chats.
struct TelegramSheet: View {
    let asset: AssetResponse
    let repository: FilesRepository
    let onSend: (TelegramChatResponse) -> Void
    let onClose: () -> Void
    @State private var query = ""
    @State private var chats: [TelegramChatResponse] = []
    @State private var loading = true
    @State private var failed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Enviar por Telegram", subtitle: "\(asset.filename)", onClose: onClose)
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                BentoCallout(tone: .warning, message: "Telegram recibirá una copia sin cifrar en ese chat.",
                             icon: .unlock)
                BentoTextField("Buscar chats", text: $query, icon: .search, hideLabel: true, submitLabel: .search)
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.bottom, BentoSpacing.s2)
            ScrollView {
                Group {
                    if loading && chats.isEmpty {
                        BentoLoadingState().padding(.top, BentoSpacing.s6)
                    } else if failed {
                        BentoEmptyState("Conecta tu Telegram para enviar archivos.", message: "", icon: .telegram,
                                        compact: true)
                    } else if chats.isEmpty {
                        BentoEmptyState("No encontramos chats.", message: "", icon: .search, compact: true)
                    } else {
                        LazyVStack(spacing: 0) {
                            ForEach(chats) { chat in
                                BentoListRow("\(chat.title)", action: { onSend(chat) }) {
                                    BentoAvatar(name: chat.title, size: 36)
                                }
                            }
                        }
                    }
                }
                .transition(.opacity)
            }
        }
        .bentoSheetStyle()
        .task(id: query) {
            if !query.isEmpty { try? await Task.sleep(for: .milliseconds(250)) }
            guard !Task.isCancelled else { return }
            loading = true
            do {
                let result = try await repository.telegramChats(query: query)
                withBentoAnimation(.state) {
                    chats = result
                    failed = false
                }
            } catch {
                if !(error is CancellationError) { failed = true }
            }
            loading = false
        }
    }
}

// MARK: - Folder picker (Mover a…, the Carpeta filter of Buscar)

struct FolderStep: Hashable {
    var id: String
    var name: String
}

/// A folder browser in a sheet, with native drill-in: recent destinations, folder search, `Nueva carpeta`, and the
/// confirm action for the folder on screen. `blocked`: folders that cannot be chosen (those being moved).
struct FolderPickerSheet: View {
    let title: LocalizedStringKey
    let confirmTitle: LocalizedStringKey
    let services: FilesServices
    let space: SpaceRef
    var blocked: Set<String> = []
    let start: [DriveBreadcrumbResponse]
    let onConfirm: (Destination) -> Void
    let onCancel: () -> Void
    @State private var path: [FolderStep] = []
    @State private var query = ""
    @State private var hits: [SearchItemResponse] = []

    var body: some View {
        NavigationStack(path: $path) {
            FolderLevel(parent: nil, services: services, space: space, blocked: blocked, path: $path,
                        recents: services.preferences.recentDestinations(in: space).filter { $0.id != nil },
                        query: query, hits: hits)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always),
                            prompt: Text("Buscar carpetas"))
                .navigationDestination(for: FolderStep.self) { step in
                    FolderLevel(parent: step, services: services, space: space, blocked: blocked, path: $path,
                                recents: [], query: "", hits: [])
                        .navigationTitle(Text(verbatim: step.name))
                        .navigationBarTitleDisplayMode(.inline)
                }
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancelar", action: onCancel)
                    }
                }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            let current = path.last
            let disabled = current.map { blocked.contains($0.id) } ?? false
            BentoButton(confirmTitle, variant: .primary, fullWidth: true) {
                onConfirm(Destination(id: current?.id, name: current?.name ?? String(localized: "Archivos"),
                                      spaceID: space.id))
            }
            .bentoDisabled(disabled)
            .padding(BentoSpacing.s4)
            .background(BentoColor.raised)
        }
        .tint(BentoColor.accent)
        .presentationDetents([.large])
        .presentationCornerRadius(BentoRadius.xl)
        .onAppear {
            if path.isEmpty {
                path = start.compactMap { crumb in crumb.folderId.map { FolderStep(id: $0, name: crumb.name) } }
            }
        }
        .task(id: query) {
            let text = query.trimmingCharacters(in: .whitespaces)
            guard !text.isEmpty else {
                hits = []
                return
            }
            try? await Task.sleep(for: .milliseconds(200))
            guard !Task.isCancelled else { return }
            hits = (try? await services.repository.findFolders(text, space: space)) ?? []
        }
    }
}

private struct FolderLevel: View {
    let parent: FolderStep?
    let services: FilesServices
    let space: SpaceRef
    let blocked: Set<String>
    @Binding var path: [FolderStep]
    let recents: [Destination]
    let query: String
    let hits: [SearchItemResponse]
    @State private var folders: [DriveItemResponse] = []
    @State private var loading = true
    @State private var failed = false
    @State private var creating = false
    @State private var newName = ""
    @State private var createError: String?

    var body: some View {
        List {
            if !query.trimmingCharacters(in: .whitespaces).isEmpty {
                ForEach(hits) { hit in
                    folderRow(id: hit.id, name: hit.title, subtitle: hit.subtitle)
                }
            } else {
                if parent == nil, !recents.isEmpty {
                    Section {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: BentoSpacing.s2) {
                                ForEach(recents) { recent in
                                    BentoChip("\(recent.name)", icon: .folder) {
                                        if let id = recent.id { path = [FolderStep(id: id, name: recent.name)] }
                                    }
                                }
                            }
                        }
                        .listRowInsets(EdgeInsets(top: 0, leading: BentoSpacing.s4, bottom: 0,
                                                  trailing: BentoSpacing.s4))
                    } header: {
                        Text("Recientes")
                    }
                }
                Section {
                    if loading && folders.isEmpty {
                        HStack { Spacer(); ProgressView(); Spacer() }
                    } else if failed {
                        BentoErrorState("No se pudo abrir esta carpeta.") { Task { await load() } }
                    } else if folders.isEmpty {
                        Text("No hay carpetas aquí.").bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                    } else {
                        ForEach(folders) { folder in
                            folderRow(id: folder.id, name: folder.name, subtitle: nil)
                        }
                    }
                    Button {
                        newName = String(localized: "Carpeta nueva")
                        createError = nil
                        creating = true
                    } label: {
                        Label("Nueva carpeta", systemImage: BentoIcon.newFolder.systemName)
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
        .scrollContentBackground(.hidden)
        .background(BentoColor.tray)
        .task { await load() }
        .alert("Nueva carpeta", isPresented: $creating) {
            TextField("Nombre de la carpeta", text: $newName)
            Button("Crear") { Task { await create() } }
            Button("Cancelar", role: .cancel) {}
        } message: {
            if let createError { Text(verbatim: createError) }
        }
    }

    private func folderRow(id: String, name: String, subtitle: String?) -> some View {
        let isBlocked = blocked.contains(id)
        return Button {
            path.append(FolderStep(id: id, name: name))
        } label: {
            HStack(spacing: BentoSpacing.s3) {
                BentoKindIcon(.folder, size: 32)
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: name).bentoFont(.body).foregroundStyle(BentoColor.ink)
                    if let subtitle { Text(verbatim: subtitle).bentoFont(.caption).foregroundStyle(BentoColor.inkMuted) }
                }
                Spacer()
                BentoSymbol(.chevronRight, size: .dense, weight: .semibold).foregroundStyle(BentoColor.inkSubtle)
            }
        }
        .disabled(isBlocked)
        .opacity(isBlocked ? 0.45 : 1)
        .accessibilityLabel(Text("Entrar en «\(name)»"))
    }

    private func load() async {
        loading = true
        do {
            let result = try await services.repository.folders(parent?.id, space: space)
            withBentoAnimation(.state) {
                folders = result
                failed = false
            }
        } catch {
            if !(error is CancellationError) { failed = true }
        }
        loading = false
    }

    private func create() async {
        let name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        do {
            let folder = try await services.repository.createFolder(name: SafeNames.folder(name), parentID: parent?.id,
                                                                    space: space)
            await load()
            path.append(FolderStep(id: folder.id, name: folder.name))
        } catch {
            createError = APIError.isConflict(error) ? String(localized: "Ya hay una carpeta con ese nombre aquí.")
                : String(localized: "No se pudo crear la carpeta. Inténtalo otra vez.")
            creating = true
        }
    }
}
