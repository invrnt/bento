import BentoAPI
import BentoData
import BentoDesign
import SwiftUI
import UIKit

/// A tappable sheet row with a leading tile and free text (names that come from the person, never catalog keys).
struct PhotosSheetRow<Leading: View>: View {
    let title: String
    var subtitle: String?
    var trailing: BentoIcon?
    let action: () -> Void
    @ViewBuilder let leading: () -> Leading

    var body: some View {
        Button(action: action) {
            HStack(spacing: 14) {
                leading()
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: title).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(2)
                    if let subtitle {
                        Text(verbatim: subtitle).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted).lineLimit(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if let trailing { BentoSymbol(trailing, size: .dense).foregroundStyle(BentoColor.inkSubtle) }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .frame(minHeight: 56)
            .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle(scale: 0.99))
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Add to album

/// "Añadir a álbum": the albums of the current space with their covers, and a new album right at the top.
struct PhotosAlbumSheet: View {
    let onPick: (AlbumResponse) -> Void
    let onCreate: (String) -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var albums: [AlbumResponse]?
    @State private var failed = false
    @State private var creating = false
    @State private var name = ""
    @State private var nameError: String?

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Añadir a álbum") { dismiss() }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if creating {
                        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                            BentoTextField("Nombre del álbum", text: $name, prompt: "Por ejemplo, Viaje a Cartagena",
                                           error: nameError, submitLabel: .done, autofocus: true, onSubmit: create)
                            BentoButton("Crear", icon: .add, variant: .primary, fullWidth: true, action: create)
                        }
                        .padding(BentoSpacing.s4)
                        .transition(.bentoSettle(reduceMotion: false))
                    } else {
                        PhotosSheetRow(title: String(localized: "Nuevo álbum"), action: {
                            withBentoAnimation(.layer) { creating = true }
                        }) {
                            BentoRowIcon(.add, tint: BentoColor.accentInk, background: BentoColor.accentSoft)
                        }
                    }
                    if let albums {
                        if albums.isEmpty {
                            Text("Aún no tienes álbumes. Crea el primero aquí.")
                                .bentoFont(.body)
                                .foregroundStyle(BentoColor.inkMuted)
                                .padding(BentoSpacing.s4)
                        }
                        ForEach(albums, id: \.id) { album in
                            PhotosSheetRow(title: album.title,
                                     subtitle: String(localized: "\(album.assetIds.count) elementos")) {
                                onPick(album)
                            } leading: {
                                AlbumCover(assetID: album.coverAssetId ?? album.assetIds.first)
                            }
                        }
                    } else if failed {
                        BentoErrorState("No pudimos cargar tus álbumes.") { Task { await load() } }
                            .padding(BentoSpacing.s4)
                    } else {
                        BentoLoadingState()
                    }
                }
                .padding(.bottom, BentoSpacing.s6)
            }
        }
        .bentoSheetStyle()
        .task { await load() }
    }

    private func load() async {
        failed = false
        do {
            var all: [AlbumResponse] = []
            var cursor: String?
            repeat {
                let page = try await services.api.listAlbums(cursor: cursor, limit: 100, space: services.space.wire())
                all += page.items.filter { $0.deletedAt == nil }
                cursor = page.nextCursor
            } while cursor != nil && all.count < 1000
            albums = all.sorted { $0.updatedAt > $1.updatedAt }
        } catch {
            failed = true
        }
    }

    private func create() {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else {
            nameError = String(localized: "Escribe un nombre para el álbum.")
            BentoHaptics.perform(.reject)
            return
        }
        onCreate(title)
    }
}

/// An album's cover thumbnail in a 44 pt tile.
private struct AlbumCover: View {
    let assetID: String?

    var body: some View {
        ZStack {
            BentoColor.sunken
            if let assetID {
                BentoAsyncImage(.thumbnail(assetID)) { phase in
                    if case let .success(image) = phase { image.resizable().scaledToFill() }
                }
            } else {
                BentoSymbol(.albums).foregroundStyle(BentoColor.inkMuted)
            }
        }
        .frame(width: 44, height: 44)
        .clipShape(BentoShape.rounded(BentoRadius.sm))
        .accessibilityHidden(true)
    }
}

// MARK: - Move to folder

/// "Mover a carpeta": browse Archivos folder by folder and move the photos to the one open.
struct PhotosMoveSheet: View {
    let onPick: (String?, String) -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var path: [DriveBreadcrumbResponse] = []
    @State private var folders: [DriveItemResponse]?
    @State private var failed = false

    private var current: DriveBreadcrumbResponse? { path.last }

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Mover a carpeta") { dismiss() }
            breadcrumbs
            ScrollView {
                VStack(spacing: 0) {
                    if let folders {
                        if folders.isEmpty {
                            Text("Esta carpeta no tiene subcarpetas.")
                                .bentoFont(.body)
                                .foregroundStyle(BentoColor.inkMuted)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(BentoSpacing.s4)
                        }
                        ForEach(folders, id: \.id) { folder in
                            PhotosSheetRow(title: folder.name, trailing: .chevronRight) {
                                withBentoAnimation(.state) {
                                    path.append(DriveBreadcrumbResponse(folderId: folder.id, name: folder.name))
                                }
                            } leading: {
                                BentoKindIcon(.folder, size: 40)
                            }
                            .accessibilityHint(Text("Abrir «\(folder.name)»"))
                        }
                    } else if failed {
                        BentoErrorState("No se pudo completar la acción. Inténtalo otra vez.") {
                            Task { await load() }
                        }
                        .padding(BentoSpacing.s4)
                    } else {
                        BentoLoadingState()
                    }
                }
                .padding(.bottom, BentoSpacing.s4)
            }
            BentoButton("Mover aquí", icon: .move, variant: .primary, fullWidth: true) {
                onPick(current?.folderId, current?.name ?? String(localized: "Archivos"))
            }
            .padding(BentoSpacing.s4)
        }
        .bentoSheetStyle(detents: [.large])
        .task(id: current?.folderId) { await load() }
    }

    private var breadcrumbs: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: BentoSpacing.s1) {
                crumb(String(localized: "Archivos"), index: -1)
                ForEach(Array(path.enumerated()), id: \.offset) { index, item in
                    BentoSymbol(.chevronRight, size: .custom(12)).foregroundStyle(BentoColor.inkSubtle)
                    crumb(item.name, index: index)
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.bottom, BentoSpacing.s2)
        }
    }

    private func crumb(_ name: String, index: Int) -> some View {
        let last = index == path.count - 1
        return Button {
            withBentoAnimation(.state) { path = Array(path.prefix(index + 1)) }
        } label: {
            Text(verbatim: name)
                .bentoFont(last ? .labelStrong : .label)
                .foregroundStyle(last ? BentoColor.ink : BentoColor.accentInk)
        }
        .disabled(last)
    }

    private func load() async {
        folders = nil
        failed = false
        do {
            var items: [DriveItemResponse] = []
            var cursor: String?
            repeat {
                let page = try await services.api.driveItems(folderId: current?.folderId, cursor: cursor, limit: 200,
                                                             space: services.space.wire())
                items += page.items.filter { $0.type == "folder" }
                cursor = page.nextCursor
            } while cursor != nil && items.count < 2000
            folders = items.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        } catch {
            failed = true
        }
    }
}

// MARK: - Telegram

/// "Enviar por Telegram": search the person's chats; videos can go as their light 720p copy.
struct PhotosTelegramSheet: View {
    let assets: [AssetResponse]
    let onSend: (TelegramChatResponse, Bool) -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var chats: [TelegramChatResponse]?
    @State private var failed = false
    @State private var light = true

    /// The light version exists only when every selected video has its playback copy.
    private var offersLight: Bool {
        let videos = assets.filter(MediaFormat.isVideo)
        return !videos.isEmpty && videos.allSatisfy { $0.playbackUrl != nil }
    }

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Enviar por Telegram", subtitle: "Telegram recibirá una copia sin cifrar en ese chat.") {
                dismiss()
            }
            BentoTextField("Buscar chats", text: $query, icon: .search, hideLabel: true, submitLabel: .search)
                .padding(.horizontal, BentoSpacing.s4)
                .padding(.bottom, BentoSpacing.s2)
            if offersLight {
                BentoSwitchRow("Enviar la versión ligera",
                               summary: "El video en 720p: se sube mucho más rápido y gasta menos datos.",
                               icon: .videos, isOn: $light)
                    .padding(.horizontal, BentoSpacing.s4)
            }
            ScrollView {
                LazyVStack(spacing: 0) {
                    if let chats {
                        if chats.isEmpty {
                            Text("No encontramos chats con ese nombre.")
                                .bentoFont(.body)
                                .foregroundStyle(BentoColor.inkMuted)
                                .padding(BentoSpacing.s4)
                        }
                        ForEach(chats, id: \.id) { chat in
                            PhotosSheetRow(title: chat.title, subtitle: kindName(chat.kind)) {
                                onSend(chat, offersLight && light)
                            } leading: {
                                BentoAvatar(name: chat.title)
                            }
                        }
                    } else if failed {
                        BentoErrorState("No pudimos leer tus chats de Telegram.") { Task { await load() } }
                            .padding(BentoSpacing.s4)
                    } else {
                        BentoLoadingState()
                    }
                }
            }
        }
        .bentoSheetStyle(detents: [.large])
        .task(id: query) {
            try? await Task.sleep(for: .milliseconds(query.isEmpty ? 0 : 250))
            guard !Task.isCancelled else { return }
            await load()
        }
    }

    private func load() async {
        failed = false
        do {
            let trimmed = query.trimmingCharacters(in: .whitespaces)
            chats = try await services.api.listChats(query: trimmed.isEmpty ? nil : trimmed, limit: 50).items
        } catch is CancellationError {
        } catch {
            failed = true
        }
    }

    private func kindName(_ kind: String) -> String {
        switch kind {
        case "saved": String(localized: "Mensajes guardados")
        case "group": String(localized: "Grupo")
        case "channel": String(localized: "Canal")
        default: String(localized: "Chat")
        }
    }
}

// MARK: - Plaintext disclosure

/// Shown the first time per kind before a decrypted copy leaves Bento.
struct PhotosDisclosureSheet: View {
    let kind: Disclosure
    let onConfirm: (Bool) -> Void
    let onCancel: () -> Void
    @State private var hide = false
    @State private var answered = false

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Antes de continuar")
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                HStack(alignment: .top, spacing: BentoSpacing.s3) {
                    BentoSymbol(.unlock).foregroundStyle(BentoColor.warningInk)
                        .frame(width: 40, height: 40)
                        .background(BentoColor.warningSoft, in: BentoShape.rounded(BentoRadius.md))
                    Text(kind.body).bentoFont(.body).foregroundStyle(BentoColor.ink)
                }
                Toggle(isOn: $hide) {
                    Text("No volver a mostrar").bentoFont(.body).foregroundStyle(BentoColor.ink)
                }
                .tint(BentoColor.accent)
                HStack(spacing: BentoSpacing.s3) {
                    BentoButton("Cancelar", variant: .ghost, fullWidth: true) {
                        answered = true
                        onCancel()
                    }
                    BentoButton("Continuar", variant: .primary, fullWidth: true) {
                        answered = true
                        onConfirm(hide)
                    }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.height(300)])
        .onDisappear { if !answered { onCancel() } }
    }
}

// MARK: - Edit date

/// "Editar fecha y hora": move every capture time by days and hours, or put them all on one moment (date, time and
/// UTC offset in 15-minute steps).
struct PhotosDateSheet: View {
    enum Mode: Hashable { case shift, set }

    let count: Int
    let single: AssetResponse?
    let onDone: (EditDateResult) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var mode: Mode
    @State private var days = 0
    @State private var hours = 0
    @State private var date: Date
    @State private var offset: Int

    init(count: Int, single: AssetResponse?, onDone: @escaping (EditDateResult) -> Void) {
        self.count = count
        self.single = single
        self.onDone = onDone
        _mode = State(initialValue: single == nil ? .shift : .set)
        let start = single?.takenLocal.flatMap(MediaFormatPure.parseLocal) ?? Date()
        _date = State(initialValue: start)
        _offset = State(initialValue: single?.takenOffsetMin ?? TimeZone.current.secondsFromGMT() / 60)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Editar fecha y hora") { dismiss() }
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    if single == nil {
                        BentoSegmentedControl([
                            BentoSegment(Mode.shift, title: "Mover"),
                            BentoSegment(Mode.set, title: "Poner el mismo día"),
                        ], selection: $mode)
                    }
                    if mode == .shift { shiftControls } else { setControls }
                }
                .padding(BentoSpacing.s4)
                .bentoAnimation(.state, value: mode)
            }
            BentoButton("Guardar", variant: .primary, fullWidth: true, action: save)
                .disabled(mode == .shift && days == 0 && hours == 0)
                .padding(BentoSpacing.s4)
        }
        .bentoSheetStyle()
    }

    private var shiftControls: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            Stepper(value: $days, in: -3650...3650) {
                LabeledContent { Text(days, format: .number).monospacedDigit() } label: { Text("Días") }
            }
            .accessibilityValue(Text("\(days)"))
            Stepper(value: $hours, in: -23...23) {
                LabeledContent { Text("\(hours) h").monospacedDigit() } label: { Text("Horas") }
            }
            Text(shiftSummary)
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
                .contentTransition(.numericText())
        }
        .bentoFont(.body)
        .foregroundStyle(BentoColor.ink)
    }

    private var shiftSummary: String {
        if days == 0 && hours == 0 { return String(localized: "Elige cuánto mover las fotos") }
        var parts: [String] = []
        if days != 0 { parts.append(String(localized: "\(abs(days)) días")) }
        if hours != 0 { parts.append(String(localized: "\(abs(hours)) h")) }
        let amount = parts.count == 2 ? String(localized: "\(parts[0]) y \(parts[1])") : parts[0]
        let later = days * 24 + hours > 0
        return later ? String(localized: "\(amount) después") : String(localized: "\(amount) antes")
    }

    private var setControls: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            DatePicker(selection: $date, displayedComponents: [.date]) { Text("Fecha") }
            DatePicker(selection: $date, displayedComponents: [.hourAndMinute]) { Text("Hora") }
            Stepper(value: $offset, in: -720...840, step: 15) {
                LabeledContent { Text(verbatim: MediaFormat.offset(offset)).monospacedDigit() } label: {
                    Text("Zona horaria")
                }
            }
        }
        .environment(\.timeZone, TimeZone(secondsFromGMT: 0)!)
        .bentoFont(.body)
        .foregroundStyle(BentoColor.ink)
        .tint(BentoColor.accent)
    }

    private func save() {
        switch mode {
        case .shift: onDone(.shift(minutes: days * 1440 + hours * 60))
        case .set: onDone(.set(takenLocal: MediaFormatPure.localString(date), offset: offset))
        }
    }
}

extension MediaFormatPure {
    /// A naive local time `YYYY-MM-DDTHH:MM:SS` (read and written in GMT so no zone shifts it).
    static func parseLocal(_ value: String) -> Date? {
        let digits = value.prefix(19).split(whereSeparator: { "-T: ".contains($0) }).compactMap { Int($0) }
        guard digits.count >= 5 else { return nil }
        var components = DateComponents()
        components.year = digits[0]
        components.month = digits[1]
        components.day = digits[2]
        components.hour = digits[3]
        components.minute = digits[4]
        components.second = digits.count > 5 ? digits[5] : 0
        return Calendar.gmt.date(from: components)
    }

    static func localString(_ date: Date) -> String {
        let parts = Calendar.gmt.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
        return String(format: "%04d-%02d-%02dT%02d:%02d:%02d", parts.year ?? 1970, parts.month ?? 1, parts.day ?? 1,
                      parts.hour ?? 0, parts.minute ?? 0, parts.second ?? 0)
    }
}

// MARK: - Rename

/// Rename one photo (the extension stays).
struct PhotosRenameSheet: View {
    let asset: AssetResponse
    let onRename: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var name: String

    init(asset: AssetResponse, onRename: @escaping (String) -> Void) {
        self.asset = asset
        self.onRename = onRename
        _name = State(initialValue: (asset.filename as NSString).deletingPathExtension)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Renombrar") { dismiss() }
            BentoTextField("Nombre", text: $name, autofocus: true, onSubmit: save)
                .padding(.horizontal, BentoSpacing.s4)
            BentoButton("Guardar", variant: .primary, fullWidth: true, action: save)
                .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                .padding(.horizontal, BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.height(260)])
    }

    private func save() {
        let stem = MediaActions.safeName(name.trimmingCharacters(in: .whitespaces))
        let ext = (asset.filename as NSString).pathExtension
        onRename(ext.isEmpty ? stem : "\(stem).\(ext)")
    }
}

// MARK: - Share sheet

/// The system share sheet over decrypted copies (it also covers "Abrir con…" and "Usar como…").
struct PhotosShareSheet: UIViewControllerRepresentable {
    let urls: [URL]

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: urls, applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

#Preview("Disclosure") {
    Color.clear.sheet(isPresented: .constant(true)) {
        PhotosDisclosureSheet(kind: .share, onConfirm: { _ in }, onCancel: {})
    }
}

#Preview("Edit date") {
    Color.clear.sheet(isPresented: .constant(true)) {
        PhotosDateSheet(count: 12, single: nil) { _ in }
    }
}
