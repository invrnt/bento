import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// The sheets the viewer opens.
enum ViewerSheet: Identifiable {
    case info(AssetResponse)
    case addToAlbum(AssetResponse)
    case move(AssetResponse)
    case telegram(AssetResponse)
    case editDate(AssetResponse)
    case rename(AssetResponse)
    case publicLink(AssetResponse)

    var id: String {
        switch self {
        case let .info(asset): "info:\(asset.id)"
        case let .addToAlbum(asset): "album:\(asset.id)"
        case let .move(asset): "move:\(asset.id)"
        case let .telegram(asset): "telegram:\(asset.id)"
        case let .editDate(asset): "date:\(asset.id)"
        case let .rename(asset): "rename:\(asset.id)"
        case let .publicLink(asset): "link:\(asset.id)"
        }
    }
}

/// The full-screen viewer (Android's `ViewerScreen`): it zooms out of the tapped tile (iOS 18) and pages sideways
/// through the same timeline the grid shows, loading months as the person swipes. Photos pinch and double-tap to
/// zoom; videos play their light copy when the original is not on the phone; motion photos move with
/// "Movimiento". A tap hides the chrome; a swipe down closes. Actions: share, edit a copy, favorite, album, trash and
/// the rest in "Más" (Telegram, save to Photos, folder, rename, date, rotate, offline, speed, details).
struct ViewerScreen: View {
    let request: ViewerRequest
    let actions: MediaActions
    @Binding var current: String?
    let onNavigate: (AppRoute) -> Void

    @Environment(PhotosServices.self) private var services
    @Environment(BentoSnackbarCenter.self) private var shellSnackbar: BentoSnackbarCenter?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var position: Int?
    @State private var chrome = true
    @State private var zoomed = false
    @State private var pull: Double = 0
    @State private var sheet: ViewerSheet?
    @State private var editing: AssetResponse?
    @State private var motionOn = false
    @State private var rate: Float = 1
    @State private var snackbar = BentoSnackbarCenter()

    init(request: ViewerRequest, actions: MediaActions, current: Binding<String?>,
         onNavigate: @escaping (AppRoute) -> Void) {
        self.request = request
        self.actions = actions
        _current = current
        self.onNavigate = onNavigate
        _position = State(initialValue: request.feed.position(request.startID) ?? 0)
    }

    private var feed: ViewerFeed { request.feed }

    private var asset: AssetResponse? { position.flatMap(feed.item) }

    var body: some View {
        let count = feed.count()
        ZStack {
            BentoColor.black.opacity(1 - pull * 0.9).ignoresSafeArea()
            pager(count: count)
                .scaleEffect(reduceMotion ? 1 : 1 - pull * 0.12)
            chromeLayer
                .opacity(chrome && pull == 0 ? 1 : 0)
                .allowsHitTesting(chrome)
        }
        .statusBarHidden(!chrome)
        .persistentSystemOverlays(chrome ? .automatic : .hidden)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: chrome)
        .environment(\.colorScheme, .dark)
        .onChange(of: position, initial: true) { _, index in
            guard let index else { return }
            feed.ensure(index)
            feed.ensure(index + 1)
            if index > 0 { feed.ensure(index - 1) }
            if let id = feed.item(index)?.id, id != current {
                current = id
                motionOn = false
            }
        }
        .onChange(of: count) { _, next in
            if next == 0 { dismiss() } else if let position, position >= next { self.position = next - 1 }
        }
        .onAppear { actions.snackbar = snackbar }
        .onDisappear {
            actions.snackbar = shellSnackbar
            actions.cleanExports()
        }
        .sheet(item: $sheet) { sheet in
            sheetContent(sheet)
                .environment(services)
                .environment(\.bentoImageLoader, services.images)
                .environment(snackbar)
        }
        .sheet(item: Binding(get: { actions.shareItems }, set: { actions.shareItems = $0 }),
               onDismiss: { actions.cleanExports() }) { items in
            PhotosShareSheet(urls: items.urls).ignoresSafeArea()
        }
        .sheet(item: Binding(get: { actions.pendingDisclosure }, set: { actions.pendingDisclosure = $0 })) { kind in
            PhotosDisclosureSheet(kind: kind, onConfirm: { actions.confirmDisclosure(hideNextTime: $0) },
                                     onCancel: { actions.cancelDisclosure() })
        }
        .fullScreenCover(item: $editing) { asset in
            PhotoEditorScreen(asset: asset) { saved in
                editing = nil
                if saved { snackbar.show(String(localized: "Copia guardada junto al original"), tone: .success) }
            }
            .environment(services)
            .environment(\.bentoImageLoader, services.images)
        }
        .bentoSnackbarHost(snackbar, bottomPadding: chrome ? 88 : 0)
    }

    // MARK: Pager

    private func pager(count: Int) -> some View {
        ScrollView(.horizontal) {
            LazyHStack(spacing: 0) {
                ForEach(0..<count, id: \.self) { index in
                    page(index)
                        .containerRelativeFrame([.horizontal, .vertical])
                        .id(index)
                }
            }
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.paging)
        .scrollPosition(id: $position)
        .scrollIndicators(.hidden)
        .scrollDisabled(zoomed || pull > 0)
        .ignoresSafeArea()
    }

    @ViewBuilder
    private func page(_ index: Int) -> some View {
        let isCurrent = index == position
        if let asset = feed.item(index) {
            let callbacks = PageCallbacks(
                onTap: { withBentoAnimation(.state) { chrome.toggle() } },
                onZoom: { value in
                    zoomed = value
                    if value { chrome = false }
                },
                onPull: { value in pull = value },
                onPullEnd: { close in
                    if close { dismiss() } else { withBentoAnimation(.follow) { pull = 0 } }
                }
            )
            if MediaFormat.isVideo(asset) {
                VideoPage(asset: asset, isCurrent: isCurrent, chrome: chrome, rate: rate, callbacks: callbacks)
            } else {
                ZStack {
                    PhotoPage(asset: asset, isCurrent: isCurrent, callbacks: callbacks)
                    if asset.motion, motionOn, isCurrent, !zoomed {
                        MotionOverlay(asset: asset).transition(.opacity)
                    }
                }
            }
        } else {
            ProgressView()
                .tint(BentoColor.white)
                .onAppear { feed.ensure(index) }
        }
    }

    // MARK: Chrome

    private var chromeLayer: some View {
        VStack(spacing: 0) {
            topBar
            Spacer()
            if let asset { bottomBar(asset) }
        }
    }

    private var topBar: some View {
        HStack(spacing: BentoSpacing.s1) {
            BentoIconButton(.chevronDown, label: "Cerrar el visor", variant: .overlay) { dismiss() }
            if let asset {
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: MediaFormat.longDate(MediaFormat.dayOf(asset)))
                        .bentoFont(.labelStrong)
                    Text(verbatim: asset.filename)
                        .bentoFont(.metadata)
                        .opacity(0.8)
                        .lineLimit(1)
                }
                .foregroundStyle(BentoColor.white)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
                .contentTransition(.opacity)
                if asset.motion {
                    Toggle(isOn: $motionOn.animation(BentoMotion.state.current)) {
                        Label("Movimiento", systemImage: motionOn ? "livephoto" : "livephoto.slash")
                    }
                    .toggleStyle(.button)
                    .buttonStyle(.bordered)
                    .buttonBorderShape(.capsule)
                    .tint(motionOn ? BentoColor.accent : BentoColor.white)
                    .foregroundStyle(BentoColor.white)
                }
                BentoIconButton(.info, label: "Detalles", variant: .overlay) { sheet = .info(asset) }
            } else {
                Spacer()
            }
        }
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.vertical, BentoSpacing.s1)
        .background(alignment: .top) {
            LinearGradient(colors: [BentoColor.black.opacity(0.55), .clear], startPoint: .top, endPoint: .bottom)
                .ignoresSafeArea()
                .frame(height: 140)
                .allowsHitTesting(false)
        }
    }

    private func bottomBar(_ asset: AssetResponse) -> some View {
        let video = MediaFormat.isVideo(asset)
        return HStack(spacing: 0) {
            barButton(.share, "Compartir", busy: actions.busy) {
                actions.export(.share) { actions.share([asset]) }
            }
            if !video, request.allowsEditing {
                barButton(.edit, "Editar") { editing = asset }
            }
            barButton(asset.favorite ? .heartFilled : .heart,
                      asset.favorite ? "Quitar de favoritos" : "Añadir a favoritos",
                      tint: asset.favorite ? BentoColor.shu : nil) {
                BentoHaptics.perform(.segmentTick)
                actions.favorite([asset], !asset.favorite)
            }
            .symbolEffect(.bounce, value: asset.favorite)
            barButton(.albums, "Añadir a álbum") { sheet = .addToAlbum(asset) }
            barButton(.delete, "Eliminar") { actions.trash([asset.id]) }
            moreMenu(asset, video: video)
        }
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.top, BentoSpacing.s3)
        .background(alignment: .bottom) {
            LinearGradient(colors: [.clear, BentoColor.black.opacity(0.6)], startPoint: .top, endPoint: .bottom)
                .ignoresSafeArea()
                .frame(height: 160)
                .allowsHitTesting(false)
        }
    }

    private func moreMenu(_ asset: AssetResponse, video: Bool) -> some View {
        Menu {
            Button { sheet = .telegram(asset) } label: {
                Label("Enviar por Telegram…", systemImage: BentoIcon.telegram.systemName)
            }
            if PublicLinkTarget.asset(asset).isSupported {
                Button { sheet = .publicLink(asset) } label: {
                    Label("Crear enlace público", systemImage: "link")
                }
            }
            Button { actions.export(.saveToPhotos) { actions.saveToPhotos([asset]) } } label: {
                Label("Guardar en Fotos", systemImage: BentoIcon.saveToPhone.systemName)
            }
            Button { sheet = .move(asset) } label: {
                Label("Mover a carpeta", systemImage: BentoIcon.move.systemName)
            }
            Divider()
            Button { sheet = .rename(asset) } label: {
                Label("Renombrar", systemImage: BentoIcon.rename.systemName)
            }
            Button { sheet = .editDate(asset) } label: {
                Label("Editar fecha y hora", systemImage: BentoIcon.calendar.systemName)
            }
            if !video {
                Button { actions.rotate(asset) } label: {
                    Label("Girar", systemImage: "rotate.right")
                }
            }
            Button { Task { _ = await actions.setOffline(asset, pinned: !asset.offlinePinned) } } label: {
                Label(asset.offlinePinned ? "Quitar de sin conexión" : "Disponible sin conexión",
                      systemImage: BentoIcon.download.systemName)
            }
            if video {
                Picker(selection: $rate) {
                    Text("0,5×").tag(Float(0.5))
                    Text("Normal").tag(Float(1))
                    Text("1,5×").tag(Float(1.5))
                    Text("2×").tag(Float(2))
                } label: {
                    Label("Velocidad de reproducción", systemImage: "gauge.with.dots.needle.67percent")
                }
                .pickerStyle(.menu)
            }
            Divider()
            Button { sheet = .info(asset) } label: {
                Label("Detalles", systemImage: BentoIcon.info.systemName)
            }
        } label: {
            barLabel(.more, "Más", tint: nil)
        }
        .accessibilityLabel(Text("Más opciones"))
    }

    private func barButton(_ icon: BentoIcon, _ title: LocalizedStringKey, busy: Bool = false, tint: Color? = nil,
                           action: @escaping () -> Void) -> some View {
        Button(action: action) {
            if busy {
                BentoProgressRing(progress: nil, size: 22, lineWidth: 2, tint: BentoColor.white)
                    .frame(maxWidth: .infinity, minHeight: 52)
            } else {
                barLabel(icon, title, tint: tint)
            }
        }
        .buttonStyle(BentoPressStyle(scale: 0.9))
        .accessibilityLabel(Text(title))
    }

    private func barLabel(_ icon: BentoIcon, _ title: LocalizedStringKey, tint: Color?) -> some View {
        VStack(spacing: 3) {
            BentoSymbol(icon, size: .large)
                .foregroundStyle(tint ?? BentoColor.white)
            Text(title).bentoFont(.caption).lineLimit(1).minimumScaleFactor(0.7)
                .foregroundStyle(BentoColor.white.opacity(0.9))
        }
        .frame(maxWidth: .infinity, minHeight: 52)
        .contentShape(Rectangle())
    }

    // MARK: Sheets

    @ViewBuilder
    private func sheetContent(_ sheet: ViewerSheet) -> some View {
        switch sheet {
        case let .info(asset):
            ViewerInfoSheet(
                asset: feed.item(position ?? 0)?.id == asset.id ? (feed.item(position ?? 0) ?? asset) : asset,
                onRename: { self.sheet = .rename(asset) },
                onEditDate: { self.sheet = .editDate(asset) },
                onOffline: { pinned in Task { _ = await actions.setOffline(asset, pinned: pinned) } }
            )
        case let .addToAlbum(asset):
            PhotosAlbumSheet(
                onPick: { album in
                    actions.addToAlbum(album, SelectionSnapshot(explicit: [asset]))
                    self.sheet = nil
                },
                onCreate: { title in
                    actions.createAlbum(title, SelectionSnapshot(explicit: [asset]))
                    self.sheet = nil
                }
            )
        case let .move(asset):
            PhotosMoveSheet { folderID, name in
                actions.move(SelectionSnapshot(explicit: [asset]), folderID: folderID, folderName: name)
                self.sheet = nil
            }
        case let .telegram(asset):
            PhotosTelegramSheet(assets: [asset]) { chat, light in
                actions.sendTelegram([asset], chat: chat, light: light)
                self.sheet = nil
            }
        case let .editDate(asset):
            PhotosDateSheet(count: 1, single: asset) { result in
                switch result {
                case let .set(local, offset): actions.editDate(asset, takenLocal: local, offset: offset)
                case .shift: actions.editDates(SelectionSnapshot(explicit: [asset]), result)
                }
                self.sheet = nil
            }
        case let .rename(asset):
            PhotosRenameSheet(asset: asset) { name in
                actions.rename(asset, to: name)
                self.sheet = nil
            }
        case let .publicLink(asset):
            PublicLinkSheet(target: .asset(asset)).environment(shellSnackbar ?? snackbar)
        }
    }
}
