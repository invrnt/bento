import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// What a row or tile can do (the context menu, the ellipsis menu and the VoiceOver actions).
struct FileItemActions {
    var open: (DriveItemResponse) -> Void
    var select: (DriveItemResponse) -> Void
    var share: (DriveItemResponse) -> Void
    var saveToFiles: (DriveItemResponse) -> Void
    var pin: (DriveItemResponse, Bool) -> Void
    var move: (DriveItemResponse) -> Void
    var rename: (DriveItemResponse) -> Void
    var favorite: (DriveItemResponse, Bool) -> Void
    var telegram: (DriveItemResponse) -> Void
    var details: (DriveItemResponse) -> Void
    var trash: (DriveItemResponse) -> Void
}

/// The menu of one Drive item (Android's `menuActions`): folders open, move, rename, details and delete; files add
/// share, save, offline, favorite and Telegram.
struct FileItemMenu: View {
    let item: DriveItemResponse
    let pinned: Set<String>
    let actions: FileItemActions

    var body: some View {
        if item.isFolder {
            Button { actions.open(item) } label: { Label("Abrir carpeta", systemImage: BentoIcon.folder.systemName) }
        } else {
            Button { actions.open(item) } label: { Label("Abrir", systemImage: BentoIcon.preview.systemName) }
        }
        Button { actions.select(item) } label: { Label("Seleccionar", systemImage: BentoIcon.select.systemName) }
        if let asset = item.asset {
            Section {
                Button { actions.share(item) } label: { Label("Compartir", systemImage: BentoIcon.share.systemName) }
                Button { actions.saveToFiles(item) } label: {
                    Label("Guardar en Archivos", systemImage: BentoIcon.saveToPhone.systemName)
                }
                let isPinned = ItemBadge.isPinned(asset, pinned: pinned)
                Button { actions.pin(item, !isPinned) } label: {
                    Label(isPinned ? "Quitar de sin conexión" : "Disponible sin conexión",
                          systemImage: isPinned ? "pin.slash" : "pin")
                }
                Button { actions.telegram(item) } label: {
                    Label("Enviar por Telegram…", systemImage: BentoIcon.telegram.systemName)
                }
            }
        }
        Section {
            Button { actions.move(item) } label: { Label("Mover", systemImage: BentoIcon.move.systemName) }
            Button { actions.rename(item) } label: { Label("Renombrar", systemImage: BentoIcon.rename.systemName) }
            if let asset = item.asset {
                Button { actions.favorite(item, !asset.favorite) } label: {
                    Label(asset.favorite ? "Quitar de favoritos" : "Favorito",
                          systemImage: asset.favorite ? BentoIcon.heartFilled.systemName : BentoIcon.heart.systemName)
                }
            }
            Button { actions.details(item) } label: { Label("Detalles", systemImage: BentoIcon.info.systemName) }
        }
        Section {
            Button(role: .destructive) { actions.trash(item) } label: {
                Label("Eliminar", systemImage: BentoIcon.trash.systemName)
            }
        }
    }
}

/// The small leading image of a row: the thumbnail for media (ThumbHash first), else the kind tile.
struct FileLeading: View {
    let item: DriveItemResponse
    var size: CGFloat = 40

    var body: some View {
        if let asset = item.asset, FileKinds.hasThumbnail(asset) {
            AssetThumbnail(asset: asset, kind: FileKinds.fileKind(item))
                .frame(width: size, height: size)
                .clipShape(BentoShape.rounded(BentoRadius.md))
                .overlay(alignment: .bottomTrailing) {
                    if FileKinds.openKind(asset) == .video {
                        Image(bento: .play).font(.system(size: 8, weight: .bold)).foregroundStyle(BentoColor.white)
                            .padding(3).background(BentoColor.black.opacity(0.5), in: Circle()).padding(2)
                    }
                }
        } else {
            BentoKindIcon(FileKinds.fileKind(item), size: size)
        }
    }
}

/// A thumbnail through the app's image loader, or the kind tile when it cannot load.
struct AssetThumbnail: View {
    let asset: AssetResponse
    let kind: BentoFileKind
    var size: ThumbnailSize = .small

    var body: some View {
        BentoAsyncImage(.thumbnail(asset, size: size)) { phase in
            switch phase {
            case let .success(image):
                BentoThumbnail(image: image, thumbhash: asset.thumbhash)
            case .empty:
                BentoThumbnail(image: nil, thumbhash: asset.thumbhash)
            case .failure:
                ZStack {
                    kind.softColor
                    Image(bento: kind.icon).font(.system(size: 18, weight: .medium)).foregroundStyle(kind.color)
                }
            }
        }
    }
}

/// A list row of Archivos.
struct FileRow: View {
    let item: DriveItemResponse
    let pinned: Set<String>
    let selecting: Bool
    let selected: Bool
    let actions: FileItemActions
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let badges = ItemBadge.of(item, pinned: pinned)
        HStack(spacing: 0) {
            Button { actions.open(item) } label: {
                HStack(spacing: 14) {
                    if selecting {
                        BentoSelectionCheck(isSelected: selected)
                            .transition(reduceMotion ? .opacity : .scale(scale: 0.6).combined(with: .opacity))
                    }
                    FileLeading(item: item)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: item.name)
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.ink)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                        HStack(spacing: 6) {
                            Text(verbatim: FileSupporting.line(item))
                                .bentoFont(.metadata)
                                .foregroundStyle(BentoColor.inkMuted)
                                .lineLimit(1)
                            ForEach(badges, id: \.self) { badge in
                                BentoSymbol(badge.icon, size: .custom(14)).foregroundStyle(badge.tint)
                            }
                            if item.asset?.favorite == true {
                                BentoFavoriteMark(isFavorite: true, size: .custom(14))
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    if item.isFolder, !selecting {
                        BentoSymbol(.chevronRight, size: .dense, weight: .semibold)
                            .foregroundStyle(BentoColor.inkSubtle)
                    }
                }
                .padding(.leading, BentoSpacing.s4)
                .padding(.trailing, selecting ? BentoSpacing.s4 : BentoSpacing.s1)
                .padding(.vertical, BentoSpacing.s2)
                .frame(minHeight: 64)
                .contentShape(Rectangle())
            }
            .buttonStyle(FileRowStyle(selected: false))
            if !selecting {
                Menu {
                    FileItemMenu(item: item, pinned: pinned, actions: actions)
                } label: {
                    BentoSymbol(.more, size: .standard, weight: .semibold)
                        .foregroundStyle(BentoColor.inkMuted)
                        .bentoTouchTarget()
                }
                .padding(.trailing, BentoSpacing.s2)
                .accessibilityHidden(true)
                .transition(.opacity)
            }
        }
        .background(selected ? BentoColor.accentSoft : .clear)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: selected)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: selecting)
        .contextMenu { FileItemMenu(item: item, pinned: pinned, actions: actions) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: accessibilityText(badges)))
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .accessibilityHint(item.isFolder ? Text("Abrir carpeta") : Text("Abrir"))
        .accessibilityAction { actions.open(item) }
        .accessibilityActions { FileAccessibilityActions(item: item, pinned: pinned, actions: actions) }
    }

    private func accessibilityText(_ badges: [ItemBadge]) -> String {
        var parts = [item.name, FileSupporting.line(item)]
        if item.asset?.favorite == true { parts.append(String(localized: "Favorito")) }
        for badge in badges {
            switch badge {
            case .offline: parts.append(String(localized: "Disponible sin conexión"))
            case .onDevice: parts.append(String(localized: "En este teléfono"))
            case .localOnly: parts.append(String(localized: "Solo en este teléfono"))
            case .uploading: parts.append(String(localized: "Subiendo a tu nube"))
            case .failed: parts.append(String(localized: "No se pudo subir; se reintentará"))
            }
        }
        return parts.joined(separator: ", ")
    }
}

/// VoiceOver custom actions of a row or tile (the same as its menu).
struct FileAccessibilityActions: View {
    let item: DriveItemResponse
    let pinned: Set<String>
    let actions: FileItemActions

    var body: some View {
        Button("Seleccionar") { actions.select(item) }
        if let asset = item.asset {
            Button("Compartir") { actions.share(item) }
            Button("Guardar en Archivos") { actions.saveToFiles(item) }
            let isPinned = ItemBadge.isPinned(asset, pinned: pinned)
            Button(isPinned ? "Quitar de sin conexión" : "Disponible sin conexión") { actions.pin(item, !isPinned) }
        }
        Button("Mover") { actions.move(item) }
        Button("Renombrar") { actions.rename(item) }
        Button("Detalles") { actions.details(item) }
        Button("Eliminar") { actions.trash(item) }
    }
}

/// A grid tile of Archivos: a square image (or kind tile) with the name below.
struct FileTile: View {
    let item: DriveItemResponse
    let pinned: Set<String>
    let selecting: Bool
    let selected: Bool
    let actions: FileItemActions
    let zoom: Namespace.ID

    var body: some View {
        Button { actions.open(item) } label: {
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                tileImage
                    .aspectRatio(1, contentMode: .fit)
                    .clipShape(BentoShape.rounded(selected ? BentoRadius.xl : BentoRadius.lg))
                    .overlay {
                        BentoShape.rounded(selected ? BentoRadius.xl : BentoRadius.lg)
                            .strokeBorder(selected ? BentoColor.accent : BentoColor.line, lineWidth: selected ? 2 : 1)
                    }
                    .overlay(alignment: .topLeading) {
                        if selecting { BentoSelectionCheck(isSelected: selected).padding(BentoSpacing.s2) }
                    }
                    .overlay(alignment: .topTrailing) {
                        let badges = ItemBadge.of(item, pinned: pinned)
                        if !badges.isEmpty || item.asset?.favorite == true {
                            HStack(spacing: 3) {
                                if item.asset?.favorite == true { BentoFavoriteMark(isFavorite: true, size: .custom(12)) }
                                ForEach(badges, id: \.self) { BentoSymbol($0.icon, size: .custom(12)).foregroundStyle($0.tint) }
                            }
                            .padding(.horizontal, 6).padding(.vertical, 4)
                            .background(BentoColor.raised.opacity(0.92), in: Capsule())
                            .padding(BentoSpacing.s1_5)
                        }
                    }
                    .filesZoomSource(id: item.id, in: zoom)
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: item.name).bentoFont(.label).foregroundStyle(BentoColor.ink).lineLimit(2)
                        .multilineTextAlignment(.leading)
                    Text(verbatim: FileSupporting.line(item)).bentoFont(.caption).foregroundStyle(BentoColor.inkMuted)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle())
        .contextMenu { FileItemMenu(item: item, pinned: pinned, actions: actions) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: "\(item.name), \(FileSupporting.line(item))"))
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .accessibilityActions { FileAccessibilityActions(item: item, pinned: pinned, actions: actions) }
    }

    @ViewBuilder
    private var tileImage: some View {
        let kind = FileKinds.fileKind(item)
        if let asset = item.asset, FileKinds.hasThumbnail(asset) {
            AssetThumbnail(asset: asset, kind: kind, size: .medium)
                .overlay(alignment: .bottomTrailing) {
                    if FileKinds.openKind(asset) == .video {
                        BentoVideoBadge(duration: asset.durationMs.map(Self.duration)).padding(6)
                    }
                }
        } else {
            ZStack {
                kind.softColor
                Image(bento: kind.icon).font(.system(size: 34, weight: .medium)).foregroundStyle(kind.color)
            }
        }
    }

    static func duration(_ ms: Int) -> String {
        let seconds = ms / 1000
        return seconds >= 3600 ? String(format: "%ld:%02ld:%02ld", seconds / 3600, seconds / 60 % 60, seconds % 60)
            : String(format: "%ld:%02ld", seconds / 60, seconds % 60)
    }
}

/// Pressed and selected backgrounds of a row.
struct FileRowStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        StyledBody(configuration: configuration, selected: selected)
    }

    private struct StyledBody: View {
        let configuration: ButtonStyleConfiguration
        let selected: Bool
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .background(selected ? BentoColor.accentSoft : configuration.isPressed ? BentoColor.pressed : .clear)
                .animation(BentoMotion.color.animation(reduceMotion: reduceMotion), value: configuration.isPressed)
                .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: selected)
        }
    }
}

/// A chip-shaped label (the look of `BentoChip`) for `Menu` triggers, which cannot host a button.
struct FilesChipLabel: View {
    let title: Text
    var icon: BentoIcon?
    var trailingIcon: BentoIcon? = .chevronDown
    var isSelected = false

    var body: some View {
        HStack(spacing: 6) {
            if isSelected {
                BentoSymbol(.check, size: .dense, weight: .semibold)
            } else if let icon {
                BentoSymbol(icon, size: .dense)
            }
            title.bentoFont(.label).lineLimit(1)
            if let trailingIcon { BentoSymbol(trailingIcon, size: .dense) }
        }
        .foregroundStyle(isSelected ? BentoColor.accentInk : BentoColor.ink)
        .padding(.horizontal, 14)
        .frame(minHeight: 36)
        .background(isSelected ? BentoColor.accentSoft : BentoColor.raised, in: Capsule())
        .overlay { Capsule().strokeBorder(isSelected ? BentoColor.accent.opacity(0.35) : BentoColor.line, lineWidth: 1) }
        .padding(.vertical, 4)
        .contentShape(Capsule())
    }
}

extension View {
    /// Grid tiles zoom into their preview on iOS 18; earlier systems use the standard cover.
    @ViewBuilder
    func filesZoomSource(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            matchedTransitionSource(id: id, in: namespace)
        } else {
            self
        }
    }

    @ViewBuilder
    func filesZoomDestination(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            navigationTransition(.zoom(sourceID: id, in: namespace))
        } else {
            self
        }
    }
}
