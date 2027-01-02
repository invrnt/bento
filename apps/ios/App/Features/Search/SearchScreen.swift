import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Buscar: full screen, opened from the search pill (zooms out of it on iOS 18). Text search with search by meaning
/// when it is on, filters (Tipo, Fecha, Carpeta, Origen, Dispositivo), recents kept on this phone, suggestion chips,
/// grouped results with thumbnails, and previews in place. Folders and albums open in their tabs.
struct SearchScreen: View {
    let services: FilesServices?
    /// Opens Archivos at `folderID`, selecting `itemID` there when set.
    var onOpenFolder: (_ folderID: String?, _ itemID: String?) -> Void = { _, _ in }
    var onOpenAlbum: (_ albumID: String) -> Void = { _ in }
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        if let services {
            SearchContent(services: services, onOpenFolder: onOpenFolder, onOpenAlbum: onOpenAlbum)
                .filesEnvironment(services)
        } else {
            VStack(spacing: BentoSpacing.s4) {
                HStack {
                    Spacer()
                    BentoTextAction("Cancelar") { dismiss() }
                }
                BentoErrorState("No se pudo buscar. Inténtalo otra vez.", title: "El motor no pudo arrancar")
                Spacer()
            }
            .bentoGutters()
            .background(BentoColor.tray.ignoresSafeArea())
        }
    }
}

private struct SearchContent: View {
    let onOpenFolder: (String?, String?) -> Void
    let onOpenAlbum: (String) -> Void
    @State private var model: SearchViewModel
    @State private var snackbar = BentoSnackbarCenter()
    @State private var preview: FilePreview?
    @State private var layout: FilesLayout = .list
    @State private var rangeFrom = Calendar.current.date(byAdding: .month, value: -1, to: .now) ?? .now
    @State private var rangeTo = Date.now
    @Namespace private var zoom
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(services: FilesServices, onOpenFolder: @escaping (String?, String?) -> Void,
         onOpenAlbum: @escaping (String) -> Void) {
        self.onOpenFolder = onOpenFolder
        self.onOpenAlbum = onOpenAlbum
        _model = State(initialValue: SearchViewModel(services: services))
    }

    private var services: FilesServices { model.services }

    var body: some View {
        VStack(spacing: 0) {
            field
            filterBar
            ScrollView {
                content
                    .bentoGutters()
                    .padding(.top, BentoSpacing.s2)
                    .padding(.bottom, BentoSpacing.s8)
                    .bentoAnimation(.state, value: phase)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .task { model.start() }
        .sheet(item: $model.sheet) { sheet in sheetView(sheet) }
        .fullScreenCover(item: $preview) { preview in
            FilePreviewScreen(preview: preview, services: services) { self.preview = nil }
                .filesZoomDestination(id: preview.id, in: zoom)
                .filesEnvironment(services)
        }
        .bentoSnackbarHost(snackbar)
    }

    /// What the body shows, for the cross-fade between states.
    private var phase: Int {
        if model.idle { return 0 }
        if model.loading && model.results.isEmpty { return 1 }
        if model.failed { return 2 }
        if model.noResults { return 3 }
        return 4
    }

    // MARK: Field and filters

    private var field: some View {
        HStack(spacing: BentoSpacing.s1) {
            BentoTextField(fieldLabel, text: Binding(get: { model.query }, set: { model.setQuery($0) }),
                           prompt: "Fotos, archivos, texto en imágenes…", icon: model.meaningOn ? .sparkles : .search,
                           hideLabel: true, submitLabel: .search, autofocus: true) { model.submit() }
                .accessibilityIdentifier("search-field")
            BentoTextAction("Cancelar") { dismiss() }
        }
        .bentoGutters(.leading)
        .padding(.trailing, BentoSpacing.s1)
        .padding(.top, BentoSpacing.s2)
    }

    private var fieldLabel: LocalizedStringKey {
        if let folder = model.filters.folder, !folder.name.isEmpty { return "Buscar en «\(folder.name)»" }
        return "Buscar en Bento"
    }

    private var filterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: BentoSpacing.s2) {
                kindMenu
                dateMenu
                Button { model.sheet = .folder } label: {
                    FilesChipLabel(title: model.filters.folder.map { Text("En «\($0.name)»") } ?? Text("Carpeta"),
                                   icon: .folder, isSelected: model.filters.folder != nil)
                }
                .buttonStyle(.plain)
                originMenu
                Button { model.showDevices() } label: {
                    FilesChipLabel(title: model.filters.device.map { Text(verbatim: $0.label) } ?? Text("Dispositivo"),
                                   icon: .devices, isSelected: model.filters.device != nil)
                }
                .buttonStyle(.plain)
                if model.filters.count > 1 {
                    BentoChip("Quitar filtros", icon: .close) { model.clearFilters() }
                        .transition(.bentoPop(reduceMotion: reduceMotion))
                }
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s2)
            .bentoAnimation(.state, value: model.filters)
        }
        .accessibilityLabel(Text("Filtros"))
    }

    private var kindMenu: some View {
        Menu {
            Picker(selection: Binding(get: { model.filters.kind }, set: { model.setKind($0) })) {
                Text("Cualquiera").tag(SearchKind?.none)
                ForEach(SearchKind.allCases) { kind in
                    Label { Text(kind.title) } icon: { Image(systemName: kind.icon.systemName) }
                        .tag(SearchKind?.some(kind))
                }
            } label: { Text("Tipo de archivo") }
        } label: {
            FilesChipLabel(title: model.filters.kind.map { Text($0.title) } ?? Text("Tipo"),
                           icon: model.filters.kind?.icon ?? .filter, isSelected: model.filters.kind != nil)
        }
        .accessibilityHint(Text("Tipo de archivo"))
    }

    private var dateMenu: some View {
        Menu {
            Button("Cualquiera") { model.setDate(nil) }
            Button("Este mes") { model.thisMonth() }
            Button("El año pasado") { model.lastYear() }
            ForEach(model.suggestions.years, id: \.self) { year in
                Button(String(year)) { model.year(year) }
            }
            Divider()
            Button { model.sheet = .dateRange } label: { Label("Elegir fechas…", systemImage: "calendar") }
        } label: {
            FilesChipLabel(title: model.filters.date.map { Text(verbatim: $0.label) } ?? Text("Fecha"),
                           icon: .calendar, isSelected: model.filters.date != nil)
        }
    }

    private var originMenu: some View {
        Menu {
            Picker(selection: Binding(get: { model.filters.origin }, set: { model.setOrigin($0) })) {
                Text("Cualquiera").tag(OriginFilter?.none)
                ForEach(OriginFilter.allCases) { origin in
                    Label { Text(origin.title) } icon: { Image(systemName: origin.icon.systemName) }
                        .tag(OriginFilter?.some(origin))
                }
            } label: { Text("De dónde viene") }
        } label: {
            FilesChipLabel(title: model.filters.origin.map { Text($0.title) } ?? Text("Origen"),
                           icon: model.filters.origin?.icon ?? .thisPhone, isSelected: model.filters.origin != nil)
        }
    }

    // MARK: Body states

    @ViewBuilder
    private var content: some View {
        switch phase {
        case 0:
            SearchIdleView(model: model)
                .transition(.bentoSettle(reduceMotion: reduceMotion))
        case 1:
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                HStack(spacing: BentoSpacing.s2) {
                    ProgressView().controlSize(.small)
                    Text("Buscando…").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
                .accessibilityElement(children: .combine)
                FilesSkeleton(layout: layout)
            }
            .transition(.opacity)
        case 2:
            BentoErrorState("No se pudo buscar. Inténtalo otra vez.") { model.retry() }
                .padding(.top, BentoSpacing.s4)
                .transition(.opacity)
        case 3:
            noResults
                .padding(.top, BentoSpacing.s6)
                .transition(.bentoSettle(reduceMotion: reduceMotion))
        default:
            results
                .transition(.opacity)
        }
    }

    @ViewBuilder
    private var noResults: some View {
        let trimmed = model.query.trimmingCharacters(in: .whitespacesAndNewlines)
        if model.filters.active {
            if trimmed.isEmpty {
                BentoEmptyState("No hay resultados con estos filtros", message: "Prueba a quitar algunos filtros.",
                                icon: .search) { filterActions }
            } else {
                BentoEmptyState("No encontramos «\(trimmed)»", message: "Prueba a quitar algunos filtros.",
                                icon: .search) { filterActions }
            }
        } else {
            BentoEmptyState("No encontramos «\(trimmed)»", message: "Revisa la ortografía o prueba con otras palabras.",
                            icon: .search)
        }
    }

    private var filterActions: some View {
        VStack(spacing: BentoSpacing.s2) {
            if model.canSearchEverywhere {
                BentoButton("Buscar en todas las carpetas", icon: .folder, variant: .primary) {
                    model.searchEverywhere()
                }
            }
            BentoButton("Quitar filtros", icon: .close) { model.clearFilters() }
        }
    }

    private var results: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s5) {
            HStack {
                if model.loading {
                    ProgressView().controlSize(.small)
                        .accessibilityLabel(Text("Buscando…"))
                }
                Spacer()
                BentoIconButton(layout == .list ? .grid : .list,
                                label: layout == .list ? "Cuadrícula" : "Lista", dense: true) {
                    withBentoAnimation(.settle) { layout = layout == .list ? .grid : .list }
                }
            }
            if model.indexing {
                BentoCallout(message: "Algunos archivos aún se están indexando: pueden aparecer más resultados en un rato.",
                             icon: .clock)
            }
            ForEach(Array(model.grouped.enumerated()), id: \.element.id) { index, section in
                VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                    Text(section.group.title)
                        .bentoFont(.sectionTitle)
                        .foregroundStyle(BentoColor.ink)
                        .accessibilityAddTraits(.isHeader)
                    if section.group == .photos || layout == .grid {
                        tiles(section.items)
                    } else {
                        rows(section.items)
                    }
                }
                .bentoAppear(order: index)
            }
            if model.nextCursor != nil {
                Group {
                    if model.loadingMore {
                        ProgressView().frame(maxWidth: .infinity).padding(.vertical, BentoSpacing.s3)
                    } else {
                        BentoButton("Ver más resultados", fullWidth: true) { model.loadMore() }
                    }
                }
                .onAppear { model.loadMore() }
            }
        }
    }

    private func rows(_ items: [SearchItemResponse]) -> some View {
        VStack(spacing: 0) {
            ForEach(Array(items.enumerated()), id: \.element.resultKey) { index, item in
                if index > 0 { BentoRowDivider(inset: 70) }
                SearchResultRow(item: item, query: model.query, opening: model.opening == item.id) { open(item) }
                    .contextMenu { menu(item) }
            }
        }
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .clipShape(BentoShape.card)
    }

    private func tiles(_ items: [SearchItemResponse]) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 104), spacing: 6)], spacing: 6) {
            ForEach(items, id: \.resultKey) { item in
                SearchResultTile(item: item, opening: model.opening == item.id) { open(item) }
                    .filesZoomSource(id: item.assetId ?? item.id, in: zoom)
                    .contextMenu { menu(item) }
            }
        }
    }

    @ViewBuilder
    private func menu(_ item: SearchItemResponse) -> some View {
        Button { open(item) } label: { Label("Abrir", systemImage: BentoIcon.preview.systemName) }
        if let location = FileLocation.of(item) {
            Button {
                onOpenFolder(location.folderID, location.itemID)
            } label: {
                Label(item.type == "folder" ? "Abrir ubicación de la carpeta" : "Abrir ubicación del archivo",
                      systemImage: BentoIcon.folder.systemName)
            }
        }
    }

    // MARK: Opening

    private func open(_ item: SearchItemResponse) {
        guard model.opening == nil else { return }
        Task {
            do {
                switch try await model.resolve(item) {
                case let .preview(preview):
                    let asset = preview.asset
                    if FileKinds.openKind(asset).needsOriginal, !services.connectivity.online,
                       !ItemBadge.opensOffline(asset, pinned: services.preferences.pinned) {
                        snackbar.show(String(localized: "«\(asset.filename)» no está guardado en este teléfono. Márcalo como «Disponible sin conexión» para abrirlo en cualquier lugar."))
                        return
                    }
                    self.preview = preview
                case let .folder(folderID, itemID):
                    onOpenFolder(folderID, itemID)
                case let .album(albumID):
                    onOpenAlbum(albumID)
                case nil:
                    break
                }
            } catch {
                snackbar.show(String(localized: "No se pudo abrir el archivo. Inténtalo otra vez."), tone: .danger)
            }
        }
    }

    // MARK: Sheets

    @ViewBuilder
    private func sheetView(_ sheet: SearchSheet) -> some View {
        switch sheet {
        case .folder:
            FolderPickerSheet(title: "Carpeta", confirmTitle: "Buscar aquí", services: services, space: model.space,
                              start: [], onConfirm: { model.setFolder($0) }, onCancel: { model.sheet = nil })
        case .dateRange:
            dateRangeSheet
        case .device:
            deviceSheet
        }
    }

    private var dateRangeSheet: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Fecha") { model.sheet = nil }
            DatePicker("Desde", selection: $rangeFrom, in: ...rangeTo, displayedComponents: .date)
            DatePicker("Hasta", selection: $rangeTo, in: rangeFrom..., displayedComponents: .date)
            BentoButton("Aplicar", variant: .primary, fullWidth: true) {
                model.setDate(.range(from: SearchDay(rangeFrom), to: SearchDay(rangeTo)))
            }
            Spacer(minLength: 0)
        }
        .bentoFont(.body)
        .padding(BentoSpacing.s4)
        .bentoSheetStyle(detents: [.medium])
    }

    private var deviceSheet: some View {
        let rows = SearchDevice.rows(model.devices, selected: model.filters.device)
        return VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            BentoSheetHeader("Qué dispositivo lo añadió") { model.sheet = nil }
            if rows.isEmpty {
                Text("Ningún dispositivo ha añadido fotos todavía.")
                    .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                    .padding(.vertical, BentoSpacing.s4)
            } else {
                ScrollView {
                    VStack(spacing: 0) {
                        deviceRow(Text("Cualquiera"), selected: model.filters.device == nil) { model.setDevice(nil) }
                        ForEach(rows) { device in
                            BentoRowDivider(inset: 56)
                            deviceRow(Text(verbatim: device.label), selected: model.filters.device?.id == device.id) {
                                model.setDevice(device)
                            }
                        }
                    }
                    .background(BentoColor.raised, in: BentoShape.card)
                    .clipShape(BentoShape.card)
                }
            }
        }
        .padding(BentoSpacing.s4)
        .bentoSheetStyle(detents: [.medium, .large])
    }

    private func deviceRow(_ title: Text, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: BentoSpacing.s3) {
                BentoRowIcon(.devices)
                title.bentoFont(.body).foregroundStyle(BentoColor.ink)
                Spacer()
                if selected { BentoSymbol(.check, weight: .semibold).foregroundStyle(BentoColor.accentInk) }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .frame(minHeight: 52)
            .contentShape(Rectangle())
        }
        .buttonStyle(FileRowStyle(selected: selected))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

extension SearchItemResponse {
    /// One row per (type, id): a file can match as a document and as a page.
    var resultKey: String { "\(type)/\(id)" }
}

// MARK: - Idle

/// Before typing: recents (kept on this phone), types, when, recent folders and albums.
private struct SearchIdleView: View {
    let model: SearchViewModel

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s5) {
            if !model.recents.isEmpty {
                VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                    BentoSectionHeader("Búsquedas recientes", actionTitle: "Borrar historial") {
                        withBentoAnimation(.state) { model.clearRecents() }
                    }
                    .padding(.horizontal, -BentoSpacing.s4 + 4)
                    VStack(spacing: 0) {
                        ForEach(Array(model.recents.enumerated()), id: \.element) { index, recent in
                            if index > 0 { BentoRowDivider(inset: 52) }
                            recentRow(recent)
                        }
                    }
                    .background(BentoColor.raised, in: BentoShape.card)
                    .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
                    .clipShape(BentoShape.card)
                    Text("Solo se guardan en este teléfono.")
                        .bentoFont(.caption).foregroundStyle(BentoColor.inkMuted)
                }
                .bentoAppear(order: 0)
            }

            chipSection("Tipos", order: 1) {
                ForEach(SearchKind.suggested) { kind in
                    BentoChip(kind.title, icon: kind.icon) { model.setKind(kind) }
                }
            }

            chipSection("Cuándo", order: 2) {
                BentoChip("Este mes", icon: .calendar) { model.thisMonth() }
                BentoChip("El año pasado", icon: .calendar) { model.lastYear() }
                ForEach(model.suggestions.years, id: \.self) { year in
                    BentoChip("\(String(year))", icon: .calendar) { model.year(year) }
                }
            }

            if !model.suggestions.folders.isEmpty {
                chipSection("Carpetas recientes", order: 3) {
                    ForEach(model.suggestions.folders) { folder in
                        BentoChip("\(folder.name)", icon: .folder) { model.setFolder(folder) }
                    }
                }
            }

            if !model.suggestions.albums.isEmpty {
                chipSection("Álbumes", order: 4) {
                    ForEach(model.suggestions.albums) { album in
                        BentoChip("\(album.title)", icon: .albums) {
                            model.setKind(.albums)
                            model.setQuery(album.title)
                        }
                    }
                }
            }
        }
        .padding(.top, BentoSpacing.s2)
    }

    private func recentRow(_ recent: String) -> some View {
        HStack(spacing: 0) {
            Button { model.pickRecent(recent) } label: {
                HStack(spacing: BentoSpacing.s3) {
                    BentoSymbol(.clock).foregroundStyle(BentoColor.inkMuted)
                    Text(verbatim: recent).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(1)
                    Spacer(minLength: 0)
                }
                .padding(.leading, BentoSpacing.s4)
                .frame(minHeight: 48)
                .contentShape(Rectangle())
            }
            .buttonStyle(FileRowStyle(selected: false))
            BentoIconButton(.close, label: "Quitar «\(recent)» de las recientes", dense: true) {
                withBentoAnimation(.state) { model.removeRecent(recent) }
            }
            .padding(.trailing, BentoSpacing.s1)
        }
    }

    private func chipSection<Chips: View>(_ title: LocalizedStringKey, order: Int,
                                          @ViewBuilder chips: () -> Chips) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            Text(title).bentoFont(.labelStrong).foregroundStyle(BentoColor.inkMuted)
                .accessibilityAddTraits(.isHeader)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: BentoSpacing.s2) { chips() }
                    .padding(.horizontal, BentoSpacing.s4)
            }
            .padding(.horizontal, -BentoSpacing.s4)
        }
        .bentoAppear(order: order)
    }
}

// MARK: - Results

/// The small leading image of a hit: its thumbnail (never the original), else the kind tile.
private struct SearchThumb: View {
    let item: SearchItemResponse
    var size: CGFloat = 44

    var body: some View {
        let kind = SearchText.kind(item)
        if let assetID = item.assetId, SearchText.hasThumbnail(item) {
            BentoAsyncImage(.thumbnail(assetID, size: .small)) { phase in
                switch phase {
                case let .success(image): image.resizable().scaledToFill()
                case .failure: BentoKindIcon(kind, size: size)
                case .empty: BentoColor.subtle
                }
            }
            .frame(width: size, height: size)
            .clipShape(BentoShape.rounded(BentoRadius.md))
        } else {
            BentoKindIcon(kind, size: size)
        }
    }
}

struct SearchResultRow: View {
    let item: SearchItemResponse
    let query: String
    var opening = false
    let action: () -> Void

    var body: some View {
        let reasons = MatchReason.of(item)
        let snippet = SearchText.snippet(item)
        Button(action: action) {
            HStack(alignment: .top, spacing: BentoSpacing.s3) {
                SearchThumb(item: item)
                VStack(alignment: .leading, spacing: 3) {
                    Text(SearchText.attributed(item.title, ranges: SearchText.highlights(item.title, query: query)))
                        .bentoFont(.body).foregroundStyle(BentoColor.ink)
                        .lineLimit(2).multilineTextAlignment(.leading)
                    if let supporting {
                        Text(verbatim: supporting).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                            .lineLimit(1)
                    }
                    HStack(spacing: 4) {
                        if reasons.contains(.meaning) {
                            BentoSymbol(.sparkles, size: .dense).foregroundStyle(BentoColor.accentInk)
                        }
                        Text(verbatim: reasons.first.map { $0.copy(for: item, query: query) } ?? "")
                            .bentoFont(.caption).foregroundStyle(BentoColor.inkMuted).lineLimit(1)
                    }
                    if let snippet {
                        Text(SearchText.attributed(snippet.text, ranges: snippet.ranges))
                            .bentoFont(.caption).foregroundStyle(BentoColor.inkMuted)
                            .lineLimit(2).multilineTextAlignment(.leading)
                            .padding(.horizontal, BentoSpacing.s2).padding(.vertical, 4)
                            .background(BentoColor.subtle, in: BentoShape.rounded(BentoRadius.sm))
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if opening {
                    ProgressView().controlSize(.small)
                } else if item.type == "folder" || item.type == "album" {
                    BentoSymbol(.chevronRight, size: .dense).foregroundStyle(BentoColor.inkMuted)
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s3)
            .contentShape(Rectangle())
        }
        .buttonStyle(FileRowStyle(selected: false))
        .accessibilityElement(children: .combine)
    }

    private var supporting: String? {
        switch item.type {
        case "folder": return String(localized: "Carpeta")
        case "album": return String(localized: "Álbum")
        default:
            let parts = [SearchText.subtitle(item), item.folderName, item.sizeBytes.map(FileSizes.format)]
            let line = parts.compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
            return line.isEmpty ? nil : line
        }
    }
}

struct SearchResultTile: View {
    let item: SearchItemResponse
    var opening = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Color.clear
                .aspectRatio(1, contentMode: .fit)
                .overlay {
                    if SearchText.hasThumbnail(item), let assetID = item.assetId {
                        BentoAsyncImage(.thumbnail(assetID, size: .medium)) { phase in
                            switch phase {
                            case let .success(image): image.resizable().scaledToFill()
                            case .failure: BentoKindIcon(SearchText.kind(item), size: 40)
                            case .empty: BentoColor.subtle
                            }
                        }
                    } else {
                        VStack(spacing: BentoSpacing.s2) {
                            BentoKindIcon(SearchText.kind(item), size: 40)
                            Text(verbatim: item.title).bentoFont(.caption).foregroundStyle(BentoColor.ink)
                                .lineLimit(2).multilineTextAlignment(.center)
                                .padding(.horizontal, BentoSpacing.s2)
                        }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(BentoColor.raised)
                    }
                }
                .overlay(alignment: .bottomTrailing) {
                    if item.type == "video" {
                        BentoSymbol(.play, size: .dense).foregroundStyle(.white)
                            .padding(6)
                            .shadow(radius: 2)
                    }
                }
                .overlay {
                    if opening { ProgressView().tint(.white) }
                }
                .clipShape(BentoShape.rounded(BentoRadius.md))
                .contentShape(BentoShape.rounded(BentoRadius.md))
        }
        .buttonStyle(BentoPressStyle())
        .accessibilityLabel(Text(label))
    }

    private var label: String {
        switch item.type {
        case "video": String(localized: "Video, \(item.title)")
        case "photo": String(localized: "Foto, \(item.title)")
        default: item.title
        }
    }
}

// MARK: - Previews

#Preview("Result rows") {
    let item = SearchItemResponse(
        assetId: "a1", folderId: "f1", folderName: "Facturas", id: "a1", matchReasons: ["ocr_text"],
        mimeType: "application/pdf", origin: nil, processingState: "ready", reason: "", score: 1, sizeBytes: 182_000,
        snippet: SearchSnippetResponse(highlights: [[9, 16]], source: "ocr", text: "Total de factura 2026: 120 €"),
        spaceId: "personal", subtitle: "Pagina 2", thumbnailUrl: nil, title: "Factura luz marzo.pdf",
        type: "pdf_page", updatedAt: nil)
    return VStack(spacing: 0) {
        SearchResultRow(item: item, query: "factura") {}
    }
    .background(BentoColor.raised, in: BentoShape.card)
    .padding()
    .background(BentoColor.tray)
}
