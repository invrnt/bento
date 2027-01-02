import AVKit
import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// The built-in viewer of Colecciones: swipe between items, pinch or double-tap to zoom, drag down to close, videos
/// play through the engine; in a shared space, likes and comments. Replaced by the Fotos viewer when the app sets
/// `\.assetViewerOpener`.
struct AssetViewer: View {
    let request: AssetViewerRequest
    let actions: CollectionMediaActions
    let context: MediaActionContext
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var currentID: String
    @State private var chromeHidden = false
    @State private var drag: CGSize = .zero
    @State private var zoomed = false

    init(request: AssetViewerRequest, actions: CollectionMediaActions, context: MediaActionContext) {
        self.request = request
        self.actions = actions
        self.context = context
        _currentID = State(initialValue: request.startID)
    }

    private var current: AssetResponse? {
        request.assets.first { $0.id == currentID }
    }

    var body: some View {
        let progress = Double(min(abs(drag.height) / 300, 1))
        ZStack {
            Color.black.opacity(1 - progress * 0.8).ignoresSafeArea()
            TabView(selection: $currentID) {
                ForEach(request.assets) { asset in
                    ViewerPage(asset: asset, zoomed: $zoomed, onTap: toggleChrome)
                        .tag(asset.id)
                }
            }
            .tabViewStyle(.page(indexDisplayMode: .never))
            .ignoresSafeArea()
            .offset(y: drag.height)
            .scaleEffect(1 - progress * 0.15)
            .simultaneousGesture(dismissDrag)
            if !chromeHidden, let current {
                chrome(current).transition(.opacity)
            }
        }
        .statusBarHidden(chromeHidden)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: chromeHidden)
        .mediaActionsHost(actions)
        .environment(\.colorScheme, .dark)
    }

    private var dismissDrag: some Gesture {
        DragGesture(minimumDistance: 20)
            .onChanged { value in
                guard !zoomed, abs(value.translation.height) > abs(value.translation.width) else { return }
                drag = CGSize(width: 0, height: value.translation.height)
            }
            .onEnded { value in
                if abs(value.translation.height) > 140 || abs(value.predictedEndTranslation.height) > 400 {
                    dismiss()
                } else {
                    withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) { drag = .zero }
                }
            }
    }

    private func toggleChrome() {
        chromeHidden.toggle()
    }

    private func chrome(_ asset: AssetResponse) -> some View {
        VStack {
            HStack(spacing: BentoSpacing.s2) {
                Button { dismiss() } label: {
                    Image(systemName: "xmark").font(.body.weight(.semibold)).frame(width: 44, height: 44)
                        .background(.ultraThinMaterial, in: Circle())
                }
                .accessibilityLabel(Text("Cerrar"))
                VStack(alignment: .leading, spacing: 0) {
                    if let date = CollectionsFormat.date(asset.takenAt ?? asset.createdAt) {
                        Text(date, format: .dateTime.day().month(.wide).year()).bentoFont(.labelStrong)
                        Text(date, format: .dateTime.hour().minute()).bentoFont(.caption).opacity(0.75)
                    }
                }
                Spacer()
                if let services, let spaceID = services.currentSpace.value.sharedID {
                    SpaceSocialBar(spaceID: spaceID, assetID: asset.id,
                                   spaceName: spaceName(services.currentSpace.value.name))
                        .id(asset.id)
                }
            }
            .foregroundStyle(.white)
            .padding(.horizontal, BentoSpacing.s3)
            Spacer()
            HStack {
                viewerButton(asset.favorite ? "heart.fill" : "heart",
                             asset.favorite ? "Quitar de favoritos" : "Añadir a favoritos") {
                    actions.setFavorite([asset], !asset.favorite)
                }
                .foregroundStyle(asset.favorite ? BentoColor.shu : .white)
                Spacer()
                viewerButton("square.and.arrow.up", "Compartir") { actions.share([asset]) }
                Spacer()
                viewerButton("paperplane", "Enviar por Telegram") { actions.sendToTelegram(asset) }
                Spacer()
                Menu {
                    MediaContextMenu(assets: [asset], actions: actions, context: context)
                } label: {
                    Image(systemName: "ellipsis").font(.title3).frame(width: 48, height: 48)
                }
                .accessibilityLabel(Text("Más opciones"))
                Spacer()
                viewerButton("trash", "Enviar a la papelera") {
                    actions.trash([asset])
                    dismiss()
                }
            }
            .foregroundStyle(.white)
            .padding(.horizontal, BentoSpacing.s5)
            .padding(.vertical, BentoSpacing.s2)
            .background(.ultraThinMaterial, in: Capsule())
            .padding(.horizontal, BentoSpacing.s4)
        }
        .padding(.vertical, BentoSpacing.s2)
    }

    private func viewerButton(_ symbol: String, _ label: LocalizedStringKey,
                              action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.title3).frame(width: 48, height: 48).contentShape(Rectangle())
        }
        .accessibilityLabel(Text(label))
    }
}

/// One item: a zoomable photo (thumbnail, then preview, then the original when zoomed) or a video.
private struct ViewerPage: View {
    let asset: AssetResponse
    @Binding var zoomed: Bool
    let onTap: () -> Void
    @State private var scale: CGFloat = 1
    @State private var base: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var lastOffset: CGSize = .zero
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if CollectionsFormat.isVideo(asset) {
            ViewerVideo(asset: asset)
        } else {
            photo
                .scaleEffect(scale)
                .offset(offset)
                .gesture(scale > 1 ? pan : nil)
                .simultaneousGesture(pinch)
                .onTapGesture(count: 2) { toggleZoom() }
                .onTapGesture(perform: onTap)
                .accessibilityLabel(Text(verbatim: MediaTile.label(asset)))
                .accessibilityAddTraits(.isImage)
                .accessibilityZoomAction { action in
                    withAnimation { setScale(action.direction == .zoomIn ? min(scale * 2, 4) : max(scale / 2, 1)) }
                }
        }
    }

    private var photo: some View {
        BentoAsyncImage(scale > 1.4 ? .original(asset.id, version: asset.thumbnailEtag)
            : .preview(asset.id, version: asset.thumbnailEtag)) { phase in
            if let image = phase.image {
                image.resizable().scaledToFit()
            } else {
                BentoAsyncImage(.thumbnail(asset)) { small in
                    if let image = small.image {
                        image.resizable().scaledToFit().blur(radius: 6)
                    } else {
                        BentoLoader(size: 32, tint: .white)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var pinch: some Gesture {
        MagnifyGesture()
            .onChanged { value in setScale(base * value.magnification, animated: false) }
            .onEnded { _ in
                withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) {
                    setScale(min(max(scale, 1), 4))
                }
            }
    }

    private var pan: some Gesture {
        DragGesture()
            .onChanged { value in
                offset = CGSize(width: lastOffset.width + value.translation.width,
                                height: lastOffset.height + value.translation.height)
            }
            .onEnded { _ in lastOffset = offset }
    }

    private func toggleZoom() {
        withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) { setScale(scale > 1 ? 1 : 2.5) }
    }

    private func setScale(_ value: CGFloat, animated: Bool = true) {
        scale = value
        if animated { base = value }
        if value <= 1 {
            offset = .zero
            lastOffset = .zero
        }
        zoomed = value > 1.01
    }
}

/// A video streamed through `BentoMediaLoader` (the light version when there is one).
private struct ViewerVideo: View {
    let asset: AssetResponse
    @Environment(\.collections) private var services
    @State private var player: AVPlayer?

    var body: some View {
        ZStack {
            if let player {
                VideoPlayer(player: player)
            } else {
                BentoAsyncImage(.thumbnail(asset)) { phase in
                    (phase.image ?? Image(systemName: "video")).resizable().scaledToFit()
                }
            }
        }
        .task(id: asset.id) {
            guard let services, player == nil else { return }
            let url = asset.playbackUrl != nil ? BentoMediaURL.playback(asset.id) : BentoMediaURL.asset(asset.id)
            player = AVPlayer(playerItem: AVPlayerItem(asset: services.media.asset(for: url)))
        }
        .onDisappear {
            player?.pause()
        }
    }
}
