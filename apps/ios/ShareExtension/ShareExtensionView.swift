import BentoDesign
import SwiftUI

/// The compact "Guardar en Bento" sheet of the share extension (Android's `ShareSheet`): what arrived, where it goes,
/// the encryption promise and one primary action. Laca look from BentoDesign; strings from the extension's catalog.
struct ShareExtensionView: View {
    @Bindable var model: ShareExtensionModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Guardar en Bento", onClose: closeAction)
            ZStack {
                content
                    .id(phaseKey)
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .background(BentoColor.raised.ignoresSafeArea())
        .tint(BentoColor.accent)
        .bentoAnimation(.settle, value: phaseKey)
    }

    /// The header's close button, gone once the batch is saved (the sheet closes by itself).
    private var closeAction: (() -> Void)? {
        if model.phase == .saved { return nil }
        let model = model
        return { model.cancel() }
    }

    /// Saving and a failed save keep the same screen (only the button and a message change).
    private var phaseKey: String {
        switch model.phase {
        case .ready, .saving, .failed: "main"
        case .loading: "loading"
        case .locked: "locked"
        case .unavailable: "unavailable"
        case .nothing: "nothing"
        case .saved: "saved"
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.phase {
        case .loading:
            BentoLoadingState("Preparando…")
        case .locked:
            ShareMessageView(icon: .lock, tone: .neutral, title: "Bento está bloqueado",
                             message: "Desbloquea Bento para elegir dónde guardar lo que compartiste.") {
                BentoButton("Desbloquear", icon: .unlock, variant: .primary, size: .large, fullWidth: true) {
                    model.retryUnlock()
                }
                BentoButton("Cerrar", variant: .ghost, fullWidth: true) { model.cancel() }
            }
        case .unavailable:
            ShareMessageView(icon: .warning, tone: .warning, title: nil,
                             message: "Bento no puede recibir archivos ahora. Abre Bento e inténtalo de nuevo.") {
                BentoButton("Cerrar", fullWidth: true) { model.cancel() }
            }
        case .nothing:
            ShareMessageView(icon: .warning, tone: .warning, title: nil,
                             message: "No hay nada que Bento pueda guardar de lo que compartiste.") {
                BentoButton("Cerrar", fullWidth: true) { model.cancel() }
            }
        case .saved:
            ShareSavedView()
        case .ready, .saving, .failed:
            ShareMainView(model: model)
        }
    }
}

/// A short message with its actions (locked, unavailable, nothing to save).
private struct ShareMessageView<Actions: View>: View {
    let icon: BentoIcon
    let tone: BentoTone
    let title: LocalizedStringKey?
    let message: LocalizedStringKey
    @ViewBuilder let actions: () -> Actions

    var body: some View {
        VStack(spacing: BentoSpacing.s4) {
            BentoCallout(tone: tone, title: title, message: message, icon: icon)
            VStack(spacing: BentoSpacing.s2) { actions() }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.top, BentoSpacing.s2)
    }
}

/// After "Guardar en Bento": the batch waits in the inbox until the app is open.
private struct ShareSavedView: View {
    var body: some View {
        VStack(spacing: BentoSpacing.s3) {
            BentoSymbol(.checkCircle, size: .custom(48), weight: .semibold)
                .foregroundStyle(BentoColor.success)
                .accessibilityHidden(true)
            Text("Listo")
                .bentoFont(.sectionTitle)
                .foregroundStyle(BentoColor.ink)
                .accessibilityAddTraits(.isHeader)
            Text("Bento lo cifrará y lo guardará la próxima vez que abras la app.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, BentoSpacing.s6)
        .padding(.top, BentoSpacing.s8)
        .accessibilityElement(children: .combine)
    }
}

/// What arrived, where it goes and the save button.
private struct ShareMainView: View {
    @Bindable var model: ShareExtensionModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                ShareThumbnailStrip(model: model)
                VStack(alignment: .leading, spacing: 2) {
                    Text(summary)
                        .bentoFont(.bodyStrong)
                        .foregroundStyle(BentoColor.ink)
                    if let note = model.note {
                        Text("Se guardará como la nota «\(note.name)».")
                            .bentoFont(.metadata)
                            .foregroundStyle(BentoColor.inkMuted)
                    }
                }
                .accessibilityElement(children: .combine)
                if !model.unreadable.isEmpty {
                    VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                        BentoCallout(tone: .warning, title: "No se puede leer",
                                     message: "\(model.unreadable.count) archivos no se pudieron leer y no se guardarán.",
                                     icon: .warning)
                        Text(verbatim: model.unreadable.map(\.name).joined(separator: ", "))
                            .bentoFont(.metadata)
                            .foregroundStyle(BentoColor.inkMuted)
                            .lineLimit(3)
                    }
                }
                ShareDestinationRow(model: model)
                if !model.context.isPersonal {
                    ShareInfoRow(icon: .spaces, title: "Espacio", value: Text(verbatim: model.spaceName))
                }
                HStack(spacing: BentoSpacing.s2) {
                    BentoSymbol(.lock, size: .dense).foregroundStyle(BentoColor.inkSubtle)
                    Text("Se cifra antes de subir a tu nube.")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                }
                .accessibilityElement(children: .combine)
                if model.phase == .failed {
                    BentoCallout(tone: .danger, message: "No se pudo guardar. Inténtalo de nuevo.", icon: .error,
                                 announce: String(localized: "No se pudo guardar. Inténtalo de nuevo."))
                        .transition(.opacity)
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s2)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            BentoButton(saveTitle, variant: .primary, size: .large, fullWidth: true,
                        isLoading: model.phase == .saving) { model.save() }
                .padding(BentoSpacing.s4)
                .background(BentoColor.raised)
        }
    }

    private var summary: String {
        let count = String(localized: "\(model.readable.count) archivos")
        let bytes = model.totalBytes
        guard bytes > 0 else { return count }
        return "\(count) · \(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file))"
    }

    /// What goes to a shared space says so on the button too.
    private var saveTitle: LocalizedStringKey {
        if model.context.isPersonal { return "Guardar en Bento" }
        return "Guardar en \(model.spaceName)"
    }
}

/// Where it goes. The extension cannot browse folders (the engine is not running), so it offers the engine's
/// placement and the recent folders the app published; with none, the row only informs.
private struct ShareDestinationRow: View {
    @Bindable var model: ShareExtensionModel

    var body: some View {
        if model.context.folders.isEmpty {
            ShareInfoRow(icon: icon, title: title, value: value)
        } else {
            Menu {
                Button {
                    model.destination = .automatic
                } label: {
                    Label(automaticTitle, systemImage: model.destination == .automatic ? "checkmark" : automaticSymbol)
                }
                Section("Carpetas recientes") {
                    ForEach(model.context.folders) { folder in
                        Button {
                            model.destination = .folder(folder)
                        } label: {
                            Label {
                                Text(verbatim: folder.name)
                            } icon: {
                                Image(systemName: model.destination == .folder(folder) ? "checkmark" : "folder")
                            }
                        }
                    }
                }
            } label: {
                ShareInfoRow(icon: icon, title: title, value: value, chooses: true)
            }
            .buttonStyle(.plain)
            .accessibilityHint(Text("Cambia dónde se guarda"))
        }
    }

    private var automaticTitle: LocalizedStringKey { model.allMedia ? "Fotos, por fecha" : "Archivos" }
    private var automaticSymbol: String { model.allMedia ? "photo.on.rectangle" : "folder" }

    private var icon: BentoIcon {
        if case .automatic = model.destination, model.allMedia { return .photos }
        return .folder
    }

    private var title: LocalizedStringKey {
        if case .automatic = model.destination, model.allMedia { return "Fotos" }
        return "Carpeta"
    }

    private var value: Text {
        switch model.destination {
        case .automatic: model.allMedia ? Text("Por fecha") : Text("Archivos")
        case let .folder(folder): Text(verbatim: folder.name)
        }
    }
}

/// A settings-like row: icon tile, title, value and, when it opens a menu, the up-down chevron.
private struct ShareInfoRow: View {
    let icon: BentoIcon
    let title: LocalizedStringKey
    let value: Text
    var chooses = false

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoRowIcon(icon)
            Text(title)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
            Spacer(minLength: BentoSpacing.s2)
            value
                .bentoFont(.label)
                .foregroundStyle(BentoColor.inkMuted)
                .lineLimit(1)
            if chooses {
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(BentoColor.inkSubtle)
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, BentoSpacing.s3)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: 56)
        .background(BentoColor.subtle, in: RoundedRectangle(cornerRadius: BentoRadius.lg, style: .continuous))
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// The first items as 72 pt tiles: image thumbnails, a kind tile for the rest, then "+N".
private struct ShareThumbnailStrip: View {
    let model: ShareExtensionModel

    var body: some View {
        let shown = Array(model.readable.prefix(ShareExtensionModel.maxThumbnails))
        let extra = model.readable.count - shown.count
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: BentoSpacing.s2) {
                ForEach(shown) { entry in
                    tile {
                        if let image = model.thumbnails[entry.id] {
                            Image(uiImage: image)
                                .resizable()
                                .scaledToFill()
                                .frame(width: 72, height: 72)
                                .clipped()
                        } else {
                            BentoKindIcon(ShareKinds.kind(of: entry), size: 40)
                        }
                    }
                    .accessibilityElement()
                    .accessibilityLabel(Text("Vista previa de «\(entry.name)»"))
                }
                if extra > 0 {
                    tile {
                        Text(verbatim: "+\(extra)")
                            .bentoFont(.labelStrong)
                            .foregroundStyle(BentoColor.inkMuted)
                    }
                }
            }
        }
        .scrollClipDisabled()
    }

    private func tile<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ZStack { content() }
            .frame(width: 72, height: 72)
            .background(BentoColor.subtle)
            .clipShape(RoundedRectangle(cornerRadius: BentoRadius.md, style: .continuous))
    }
}

/// The Laca file kind of a shared item, from its MIME type.
enum ShareKinds {
    static func kind(of entry: ShareEntry) -> BentoFileKind {
        let mime = entry.mimeType.lowercased()
        if mime.hasPrefix("image/") { return .image }
        if mime.hasPrefix("video/") { return .video }
        if mime.hasPrefix("audio/") { return .audio }
        if mime == "application/pdf" { return .pdf }
        if mime.hasPrefix("text/") { return .text }
        if ["zip", "x-7z", "rar", "tar", "gzip"].contains(where: { mime.contains($0) }) { return .archive }
        if ["spreadsheet", "excel", "csv", "numbers"].contains(where: { mime.contains($0) }) { return .sheet }
        if ["presentation", "powerpoint", "keynote"].contains(where: { mime.contains($0) }) { return .slides }
        return .doc
    }
}

#Preview("Share sheet") {
    let model = ShareExtensionModel(
        items: [],
        context: ShareInboxContext(spaceID: "personal", spaceName: nil,
                                   folders: [ShareInboxFolder(id: "f1", name: "Facturas")],
                                   locked: false, updatedAt: .now)
    )
    return ShareExtensionView(model: model)
}
