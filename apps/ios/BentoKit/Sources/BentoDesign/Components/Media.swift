import SwiftUI

/// Square, borderless media tile (brand.md §12). Without an `image` it shows the ThumbHash blur when one is given, or
/// the `sunken` well; the image fades in over it (180 ms; 120 ms fade with Reduce Motion), and one already there on
/// first appearance shows without a fade. `isSelected` insets the image 8 pt with a 12 pt radius on a spring: it
/// settles into its compartment while the grid cell keeps its size. Taps and VoiceOver actions belong to the grid.
public struct BentoThumbnail<Overlay: View>: View {
    let image: Image?
    let thumbhash: String?
    let isSelected: Bool
    let selectionMode: Bool
    let aspectRatio: CGFloat
    let label: LocalizedStringKey?
    let overlay: Overlay
    @State private var placeholder: Image?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(
        image: Image?,
        thumbhash: String? = nil,
        isSelected: Bool = false,
        selectionMode: Bool = false,
        aspectRatio: CGFloat = 1,
        label: LocalizedStringKey? = nil,
        @ViewBuilder overlay: () -> Overlay
    ) {
        self.image = image
        self.thumbhash = thumbhash
        self.isSelected = isSelected
        self.selectionMode = selectionMode
        self.aspectRatio = aspectRatio
        self.label = label
        self.overlay = overlay()
        _placeholder = State(initialValue: thumbhash.flatMap { ThumbHashImageCache.shared.peek($0) })
    }

    public var body: some View {
        Color.clear
            .aspectRatio(aspectRatio, contentMode: .fit)
            .overlay {
                ZStack {
                    BentoColor.sunken
                    if let placeholder {
                        placeholder.resizable().transition(.opacity)
                    }
                    if let image {
                        image.resizable().scaledToFill().transition(.opacity)
                    }
                }
                .clipShape(BentoShape.rounded(isSelected ? 12 : 0))
                .padding(isSelected ? BentoSpacing.s2 : 0)
            }
            .background(isSelected ? BentoColor.accentSoft : BentoColor.sunken)
            .clipped()
            .overlay { overlay }
            .overlay(alignment: .topLeading) {
                if selectionMode {
                    BentoSelectionCheck(isSelected: isSelected).padding(BentoSpacing.s2)
                        .transition(.opacity.combined(with: .scale(scale: 0.8)))
                }
            }
            .animation(reduceMotion ? .easeOut(duration: BentoDuration.fast)
                : BentoEasing.easeOut(duration: BentoDuration.base), value: image == nil)
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: isSelected)
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: selectionMode)
            .task(id: thumbhash) {
                guard let thumbhash, placeholder == nil else { return }
                placeholder = await ThumbHashImageCache.shared.image(for: thumbhash)
            }
            .accessibilityElement()
            .accessibilityHidden(label == nil)
            .accessibilityLabel(label.map { Text($0) } ?? Text(verbatim: ""))
            .accessibilityAddTraits(isSelected ? [.isImage, .isSelected] : .isImage)
    }
}

public extension BentoThumbnail where Overlay == EmptyView {
    init(image: Image?, thumbhash: String? = nil, isSelected: Bool = false, selectionMode: Bool = false,
         aspectRatio: CGFloat = 1, label: LocalizedStringKey? = nil) {
        self.init(image: image, thumbhash: thumbhash, isSelected: isSelected, selectionMode: selectionMode,
                  aspectRatio: aspectRatio, label: label) { EmptyView() }
    }
}

/// Overlay pill for video tiles: ▶ and the duration, white on a dark veil (readable over any photo).
public struct BentoVideoBadge: View {
    let duration: String?

    public init(duration: String?) {
        self.duration = duration
    }

    public var body: some View {
        HStack(spacing: 3) {
            Image(bento: .play).font(.system(size: 9, weight: .bold))
            if let duration { Text(verbatim: duration).bentoFont(.badge).monospacedDigit() }
        }
        .foregroundStyle(BentoColor.white)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(BentoColor.black.opacity(0.5), in: Capsule())
        .accessibilityHidden(true)
    }
}

/// The favorite heart: the only shu element outside the logo (brand.md §4.3). Filled shu when favorite; an outline in
/// `ink-muted` (white on media) otherwise.
public struct BentoFavoriteMark: View {
    let isFavorite: Bool
    let size: BentoIconSize
    let onMedia: Bool

    public init(isFavorite: Bool, size: BentoIconSize = .standard, onMedia: Bool = false) {
        self.isFavorite = isFavorite
        self.size = size
        self.onMedia = onMedia
    }

    public var body: some View {
        BentoSymbol(isFavorite ? .heartFilled : .heart, size: size)
            .foregroundStyle(isFavorite ? BentoColor.shu : onMedia ? BentoColor.white : BentoColor.inkMuted)
    }
}

/// Toggle for favorites with the right VoiceOver state ("Añadir a favoritos" / "Quitar de favoritos"). The heart
/// bounces when it fills.
public struct BentoFavoriteButton: View {
    @Binding var isFavorite: Bool
    let onMedia: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(isFavorite: Binding<Bool>, onMedia: Bool = false) {
        _isFavorite = isFavorite
        self.onMedia = onMedia
    }

    public var body: some View {
        Button { isFavorite.toggle() } label: {
            BentoFavoriteMark(isFavorite: isFavorite, size: .large, onMedia: onMedia)
                .symbolEffect(.bounce, options: .nonRepeating, value: reduceMotion ? false : isFavorite)
                .bentoTouchTarget()
        }
        .buttonStyle(BentoPressStyle(scale: 0.9))
        .accessibilityLabel(isFavorite ? Text("Quitar de favoritos", bundle: .module)
            : Text("Añadir a favoritos", bundle: .module))
        .accessibilityAddTraits(isFavorite ? [.isToggle, .isSelected] : .isToggle)
    }
}

/// File kinds and their compartment palette (brand.md §4.5): a `kind-*` icon on its `kind-*-soft` tile.
public enum BentoFileKind: Sendable, CaseIterable {
    case folder, pdf, doc, sheet, slides, image, video, audio, archive, text

    public var color: Color {
        switch self {
        case .folder: BentoColor.kindFolder
        case .pdf: BentoColor.kindPdf
        case .doc: BentoColor.kindDoc
        case .sheet: BentoColor.kindSheet
        case .slides: BentoColor.kindSlides
        case .image: BentoColor.kindImage
        case .video: BentoColor.kindVideo
        case .audio: BentoColor.kindAudio
        case .archive: BentoColor.kindArchive
        case .text: BentoColor.kindText
        }
    }

    public var softColor: Color {
        switch self {
        case .folder: BentoColor.kindFolderSoft
        case .pdf: BentoColor.kindPdfSoft
        case .doc: BentoColor.kindDocSoft
        case .sheet: BentoColor.kindSheetSoft
        case .slides: BentoColor.kindSlidesSoft
        case .image: BentoColor.kindImageSoft
        case .video: BentoColor.kindVideoSoft
        case .audio: BentoColor.kindAudioSoft
        case .archive: BentoColor.kindArchiveSoft
        case .text: BentoColor.kindTextSoft
        }
    }

    public var icon: BentoIcon {
        switch self {
        case .folder: .folder
        case .pdf: .pdf
        case .doc: .document
        case .sheet: .sheet
        case .slides: .slides
        case .image: .image
        case .video: .video
        case .audio: .audio
        case .archive: .archive
        case .text: .text
        }
    }

    /// The kind's name for VoiceOver ("Carpeta", "Hoja de cálculo").
    public var name: Text {
        switch self {
        case .folder: Text("Carpeta", bundle: .module)
        case .pdf: Text("PDF", bundle: .module)
        case .doc: Text("Documento", bundle: .module)
        case .sheet: Text("Hoja de cálculo", bundle: .module)
        case .slides: Text("Presentación", bundle: .module)
        case .image: Text("Imagen", bundle: .module)
        case .video: Text("Video", bundle: .module)
        case .audio: Text("Audio", bundle: .module)
        case .archive: Text("Comprimido", bundle: .module)
        case .text: Text("Archivo de texto", bundle: .module)
        }
    }
}

/// The kind tile that leads file rows (36 pt by default, 30 pt in dense lists).
public struct BentoKindIcon: View {
    let kind: BentoFileKind
    let size: CGFloat

    public init(_ kind: BentoFileKind, size: CGFloat = 36) {
        self.kind = kind
        self.size = size
    }

    public var body: some View {
        Image(bento: kind.icon)
            .font(.system(size: size * 0.5, weight: .medium))
            .foregroundStyle(kind.color)
            .frame(width: size, height: size)
            .background(kind.softColor, in: BentoShape.rounded(BentoRadius.md))
            .accessibilityElement()
            .accessibilityLabel(kind.name)
    }
}

#Preview("Media") {
    MediaPreview()
}

private struct MediaPreview: View {
    @State private var selected: Set<Int> = [1]
    @State private var favorite = false

    var body: some View {
        ScrollView {
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 2), count: 3), spacing: 2) {
                ForEach(0..<6) { index in
                    BentoThumbnail(image: nil, thumbhash: "1QcSHQRnh493V4dIh4eXh1h4kJUI",
                                   isSelected: selected.contains(index), selectionMode: true) {
                        if index == 2 {
                            BentoVideoBadge(duration: "0:42")
                                .padding(6)
                                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                        }
                    }
                    .onTapGesture {
                        if selected.contains(index) { selected.remove(index) } else { selected.insert(index) }
                    }
                }
            }
            HStack {
                BentoFavoriteButton(isFavorite: $favorite)
                ForEach(BentoFileKind.allCases, id: \.self) { BentoKindIcon($0, size: 30) }
            }
            .padding()
        }
        .background(BentoColor.surface)
    }
}
