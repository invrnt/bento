import AVFoundation
import BentoAPI
import BentoData
import BentoDesign
import SwiftUI
import UIKit

/// What a page tells the viewer while the person interacts with it.
struct PageCallbacks {
    /// Single tap: show or hide the chrome.
    var onTap: () -> Void
    /// The photo is zoomed in (the pager stops paging and the chrome hides).
    var onZoom: (Bool) -> Void
    /// iOS 17 swipe-down dismissal: how far the photo was pulled (0…1), and the release.
    var onPull: (CGFloat) -> Void
    var onPullEnd: (Bool) -> Void
}

// MARK: - Photo

/// A photo page: the grid's thumbnail at once, the preview over it, the original once zoomed past 1.6×; pinch,
/// double-tap and pan in a `UIScrollView`. A rotation override turns the decoded image.
struct PhotoPage: View {
    let asset: AssetResponse
    let isCurrent: Bool
    let callbacks: PageCallbacks
    @Environment(\.bentoImageLoader) private var loader
    @State private var image: UIImage?
    @State private var quality = 0
    @State private var wantsOriginal = false
    @State private var failed = false

    var body: some View {
        ZoomableImage(image: image, resetToken: isCurrent, callbacks: PageCallbacks(
            onTap: callbacks.onTap,
            onZoom: { zoomed in
                if zoomed { wantsOriginal = true }
                callbacks.onZoom(zoomed)
            },
            onPull: callbacks.onPull,
            onPullEnd: callbacks.onPullEnd
        ))
        .overlay {
            if image == nil {
                if failed {
                    VStack(spacing: BentoSpacing.s2) {
                        BentoSymbol(.cloudOff, size: .large)
                        Text("No se pudo abrir este elemento.").bentoFont(.body)
                    }
                    .foregroundStyle(BentoColor.white.opacity(0.8))
                } else {
                    ProgressView().tint(BentoColor.white)
                }
            }
        }
        .accessibilityElement()
        .accessibilityLabel(Text(verbatim: TileLabel.describe(asset, day: MediaFormat.dayOf(asset), selected: false)))
        .accessibilityAddTraits(.isImage)
        .task(id: "\(asset.id)|\(asset.rotation)|\(asset.thumbnailEtag ?? "")") { await loadPreview() }
        .task(id: wantsOriginal && isCurrent) {
            guard wantsOriginal, isCurrent, quality < 2, !MediaFormat.isVideo(asset) else { return }
            await load(.original(asset.id, version: asset.updatedAt), quality: 2)
        }
    }

    private func loadPreview() async {
        guard let loader else { return }
        quality = 0
        if let cached = loader.cached(.thumbnail(asset, size: .medium))?.uiImage
            ?? loader.cached(.thumbnail(asset))?.uiImage {
            image = cached.rotated(MediaRotation.degrees(asset))
        }
        await load(.preview(asset.id, version: asset.thumbnailEtag), quality: 1)
    }

    private func load(_ request: BentoImage, quality level: Int) async {
        guard let loader else { return }
        do {
            let decoded = try await loader.load(request)
            guard let ui = decoded.uiImage, level > quality else { return }
            image = ui.rotated(MediaRotation.degrees(asset))
            quality = level
        } catch is CancellationError {
        } catch {
            if image == nil { failed = true }
        }
    }
}

extension UIImage {
    /// The same pixels shown turned clockwise by `degrees` (0/90/180/270).
    func rotated(_ degrees: Int) -> UIImage {
        guard degrees != 0, let cgImage else { return self }
        let orientation: UIImage.Orientation = switch degrees {
        case 90: .right
        case 180: .down
        default: .left
        }
        return UIImage(cgImage: cgImage, scale: scale, orientation: orientation)
    }
}

/// Pinch and double-tap zoom, pan and (on iOS 17) the swipe-down pull, in a `UIScrollView`.
struct ZoomableImage: UIViewRepresentable {
    let image: UIImage?
    /// Changes when the page stops being current: the zoom resets.
    let resetToken: Bool
    let callbacks: PageCallbacks

    func makeUIView(context: Context) -> ZoomScrollView {
        let view = ZoomScrollView()
        view.callbacks = callbacks
        return view
    }

    func updateUIView(_ view: ZoomScrollView, context: Context) {
        view.callbacks = callbacks
        view.setImage(image)
        if !resetToken, view.zoomScale > view.minimumZoomScale {
            view.setZoomScale(view.minimumZoomScale, animated: false)
        }
    }
}

final class ZoomScrollView: UIScrollView, UIScrollViewDelegate {
    private let imageView = UIImageView()
    var callbacks: PageCallbacks?
    private var zoomed = false
    private var lastBounds: CGSize = .zero
    /// iOS 18 dismisses through the zoom transition's own gesture; iOS 17 pulls the photo down here.
    private let pullsToDismiss: Bool = {
        if #available(iOS 18.0, *) { return false }
        return true
    }()

    override init(frame: CGRect) {
        super.init(frame: frame)
        delegate = self
        showsVerticalScrollIndicator = false
        showsHorizontalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        decelerationRate = .fast
        bouncesZoom = true
        maximumZoomScale = 5
        alwaysBounceVertical = pullsToDismiss
        imageView.contentMode = .scaleAspectFit
        imageView.isAccessibilityElement = false
        addSubview(imageView)

        let double = UITapGestureRecognizer(target: self, action: #selector(doubleTapped(_:)))
        double.numberOfTapsRequired = 2
        addGestureRecognizer(double)
        let single = UITapGestureRecognizer(target: self, action: #selector(singleTapped))
        single.require(toFail: double)
        addGestureRecognizer(single)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func setImage(_ image: UIImage?) {
        guard imageView.image !== image else { return }
        let sizeChanged = imageView.image?.size != image?.size
        imageView.image = image
        if sizeChanged { layoutImage(force: true) }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != lastBounds { layoutImage(force: true) }
        center()
    }

    /// Fits the image in the bounds at zoom 1.
    private func layoutImage(force: Bool) {
        lastBounds = bounds.size
        guard let size = imageView.image?.size, size.width > 0, size.height > 0, bounds.width > 0 else {
            imageView.frame = bounds
            contentSize = bounds.size
            return
        }
        let scale = min(bounds.width / size.width, bounds.height / size.height)
        let fitted = CGSize(width: size.width * scale, height: size.height * scale)
        if force { zoomScale = 1 }
        imageView.frame = CGRect(origin: .zero, size: fitted)
        contentSize = fitted
        // Twice the screen's pixels or the image's own, whichever lets the person see more.
        maximumZoomScale = max(3, min(8, 1 / scale))
        center()
    }

    private func center() {
        let offsetX = max(0, (bounds.width - contentSize.width) / 2)
        let offsetY = max(0, (bounds.height - contentSize.height) / 2)
        imageView.center = CGPoint(x: contentSize.width / 2 + offsetX, y: contentSize.height / 2 + offsetY)
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { imageView }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        center()
        let now = zoomScale > minimumZoomScale + 0.01
        alwaysBounceVertical = pullsToDismiss && !now
        if now != zoomed {
            zoomed = now
            callbacks?.onZoom(now)
        }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard pullsToDismiss, !zoomed, isDragging || isDecelerating else { return }
        let pull = min(1, abs(contentOffset.y) / max(1, bounds.height * 0.5))
        callbacks?.onPull(pull)
    }

    func scrollViewWillEndDragging(_ scrollView: UIScrollView, withVelocity velocity: CGPoint,
                                   targetContentOffset: UnsafeMutablePointer<CGPoint>) {
        guard pullsToDismiss, !zoomed else { return }
        let far = abs(contentOffset.y) > bounds.height * 0.18
        let fast = abs(velocity.y) > 1.6
        let dismiss = far || fast
        if dismiss { callbacks?.onPull(1) } else { callbacks?.onPull(0) }
        callbacks?.onPullEnd(dismiss)
    }

    @objc private func singleTapped() { callbacks?.onTap() }

    @objc private func doubleTapped(_ recognizer: UITapGestureRecognizer) {
        if zoomScale > minimumZoomScale + 0.01 {
            setZoomScale(minimumZoomScale, animated: true)
            return
        }
        let point = recognizer.location(in: imageView)
        let scale = min(maximumZoomScale, 2.5)
        let size = CGSize(width: bounds.width / scale, height: bounds.height / scale)
        zoom(to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width,
                        height: size.height), animated: true)
    }
}

// MARK: - Video

/// Which file a video streams (video-playback-copies.md §5): the original when it is on this phone, else the 720p
/// playback copy unless it failed in this viewer, else the original. After an error with the copy, the original
/// takes over once at the same time.
enum VideoSource: Equatable {
    case original, playback

    static func choose(locallyAvailable: Bool, playbackURL: String?, playbackFailed: Bool) -> VideoSource {
        if locallyAvailable { return .original }
        if let playbackURL, !playbackURL.isEmpty, !playbackFailed { return .playback }
        return .original
    }

    static func fallback(_ current: VideoSource?) -> VideoSource? { current == .playback ? .original : nil }

    func url(_ assetID: String) -> URL {
        self == .playback ? BentoMediaURL.playback(assetID) : BentoMediaURL.asset(assetID)
    }
}

/// Plays one video through `BentoMediaLoader` (decrypted on the fly). Owned by the page; paused off screen.
@MainActor
@Observable
final class VideoPlayback {
    let player = AVPlayer()
    private(set) var playing = false
    private(set) var failed = false
    private(set) var buffering = true
    private(set) var time: Double = 0
    private(set) var duration: Double = 0
    var muted = false {
        didSet { player.isMuted = muted }
    }
    var rate: Float = 1 {
        didSet { if playing { player.rate = rate } }
    }

    @ObservationIgnored private var source: VideoSource?
    @ObservationIgnored private var playbackFailed = false
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var observations: [NSKeyValueObservation] = []
    @ObservationIgnored private var endObserver: NSObjectProtocol?
    @ObservationIgnored private var asset: AssetResponse?
    @ObservationIgnored private weak var loader: BentoMediaLoader?
    @ObservationIgnored private var seeking = false

    init() {
        player.automaticallyWaitsToMinimizeStalling = true
        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 0.25, preferredTimescale: 600),
                                                      queue: .main) { [weak self] time in
            MainActor.assumeIsolated {
                guard let self, !self.seeking else { return }
                self.time = time.seconds.isFinite ? time.seconds : 0
            }
        }
        observations.append(player.observe(\.timeControlStatus, options: [.new]) { [weak self] player, _ in
            let status = player.timeControlStatus
            Task { @MainActor in
                self?.buffering = status == .waitingToPlayAtSpecifiedRate
                self?.playing = status != .paused
            }
        })
    }

    func attach(_ asset: AssetResponse, loader: BentoMediaLoader) {
        guard self.asset?.id != asset.id else { return }
        self.asset = asset
        self.loader = loader
        let choice = VideoSource.choose(locallyAvailable: asset.locallyAvailable, playbackURL: asset.playbackUrl,
                                        playbackFailed: playbackFailed)
        start(choice, at: 0)
    }

    private func start(_ choice: VideoSource, at seconds: Double) {
        guard let asset, let loader else { return }
        source = choice
        failed = false
        let item = AVPlayerItem(asset: loader.asset(for: choice.url(asset.id)))
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        endObserver = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item,
                                                             queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.player.seek(to: .zero)
                self?.player.pause()
            }
        }
        observations = Array(observations.prefix(1))
        observations.append(item.observe(\.status, options: [.new]) { [weak self] item, _ in
            let status = item.status
            let duration = item.duration.seconds
            Task { @MainActor in self?.itemChanged(status, duration: duration) }
        })
        player.replaceCurrentItem(with: item)
        if seconds > 0 { player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600)) }
    }

    private func itemChanged(_ status: AVPlayerItem.Status, duration: Double) {
        switch status {
        case .readyToPlay:
            if duration.isFinite { self.duration = duration }
        case .failed:
            if let next = VideoSource.fallback(source) {
                playbackFailed = true
                start(next, at: time)
                if playing { player.play() }
            } else {
                failed = true
            }
        default:
            break
        }
    }

    func play() {
        guard !failed else { return }
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        if duration > 0, time >= duration - 0.3 { player.seek(to: .zero) }
        player.playImmediately(atRate: rate)
    }

    func pause() { player.pause() }

    func toggle() { playing ? pause() : play() }

    func seek(to seconds: Double, final: Bool) {
        seeking = !final
        time = seconds
        player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600), toleranceBefore: .zero,
                    toleranceAfter: .zero)
    }

    func skip(_ delta: Double) {
        seek(to: min(max(0, time + delta), max(duration, 0)), final: true)
    }

    func stop() {
        player.pause()
        player.replaceCurrentItem(with: nil)
        asset = nil
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        endObserver = nil
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        timeObserver = nil
    }
}

/// An `AVPlayerLayer` host.
struct PlayerLayerView: UIViewRepresentable {
    let player: AVPlayer
    var gravity: AVLayerVideoGravity = .resizeAspect

    func makeUIView(context: Context) -> PlayerUIView {
        let view = PlayerUIView()
        view.playerLayer.player = player
        view.playerLayer.videoGravity = gravity
        view.isAccessibilityElement = false
        return view
    }

    func updateUIView(_ view: PlayerUIView, context: Context) {
        if view.playerLayer.player !== player { view.playerLayer.player = player }
    }

    final class PlayerUIView: UIView {
        override static var layerClass: AnyClass { AVPlayerLayer.self }
        var playerLayer: AVPlayerLayer { layer as! AVPlayerLayer }
    }
}

/// A video page: the thumbnail until the first frame, the player, and (with the chrome) play/pause, a scrubber,
/// the time, ±10 s and mute. Plays when it becomes the current page, pauses when it leaves.
struct VideoPage: View {
    let asset: AssetResponse
    let isCurrent: Bool
    let chrome: Bool
    let rate: Float
    let callbacks: PageCallbacks
    @Environment(PhotosServices.self) private var services
    @State private var playback: VideoPlayback?

    var body: some View {
        ZStack {
            if let playback {
                VideoSurface(asset: asset, isCurrent: isCurrent, chrome: chrome, playback: playback,
                             onTap: callbacks.onTap)
            } else {
                Color.clear
            }
        }
        .onAppear {
            let next = playback ?? VideoPlayback()
            next.attach(asset, loader: services.media)
            next.rate = rate
            playback = next
            if isCurrent { next.play() }
        }
        .onChange(of: isCurrent) { _, current in
            if current { playback?.play() } else { playback?.pause() }
        }
        .onChange(of: rate) { _, value in playback?.rate = value }
        .onDisappear {
            playback?.stop()
            playback = nil
        }
    }
}

private struct VideoSurface: View {
    let asset: AssetResponse
    let isCurrent: Bool
    let chrome: Bool
    let playback: VideoPlayback
    let onTap: () -> Void
    @State private var scrub: Double?

    var body: some View {
        ZStack {
            BentoAsyncImage(.thumbnail(asset, size: .large)) { phase in
                if case let .success(image) = phase {
                    image.resizable().scaledToFit().rotationEffect(.degrees(Double(MediaRotation.degrees(asset))))
                }
            }
            .opacity(playback.time > 0 || playback.playing ? 0 : 1)
            PlayerLayerView(player: playback.player)
                .rotationEffect(.degrees(Double(MediaRotation.degrees(asset))))
            Color.clear.contentShape(Rectangle()).onTapGesture(perform: onTap)
            if playback.failed {
                VStack(spacing: BentoSpacing.s2) {
                    BentoSymbol(.cloudOff, size: .large)
                    Text("No se pudo abrir este elemento.").bentoFont(.body)
                }
                .foregroundStyle(BentoColor.white.opacity(0.85))
            } else if playback.buffering && isCurrent && playback.playing {
                ProgressView().tint(BentoColor.white).controlSize(.large)
            }
            if chrome && !playback.failed { controls.transition(.opacity) }
        }
        .animation(BentoMotion.state.current, value: chrome)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: TileLabel.describe(asset, day: MediaFormat.dayOf(asset), selected: false)))
        .accessibilityAction(named: playback.playing ? Text("Pausar") : Text("Reproducir")) { playback.toggle() }
        .accessibilityAction(named: Text("Retroceder 10 segundos")) { playback.skip(-10) }
        .accessibilityAction(named: Text("Avanzar 10 segundos")) { playback.skip(10) }
    }

    private var controls: some View {
        VStack {
            Spacer()
            HStack(spacing: 44) {
                roundButton("gobackward.10", label: "Retroceder 10 segundos", size: 22) { playback.skip(-10) }
                roundButton(playback.playing ? "pause.fill" : "play.fill",
                            label: playback.playing ? "Pausar" : "Reproducir", size: 30) { playback.toggle() }
                    .contentTransition(.symbolEffect(.replace))
                roundButton("goforward.10", label: "Avanzar 10 segundos", size: 22) { playback.skip(10) }
            }
            Spacer()
            HStack(spacing: BentoSpacing.s3) {
                Text(verbatim: MediaFormat.duration(milliseconds: Int((scrub ?? playback.time) * 1000)))
                    .bentoFont(.metadata).monospacedDigit()
                Slider(value: Binding(get: { scrub ?? playback.time }, set: { scrub = $0
                    playback.seek(to: $0, final: false) }),
                       in: 0...max(playback.duration, 0.1)) { editing in
                    if !editing, let value = scrub {
                        playback.seek(to: value, final: true)
                        scrub = nil
                    }
                }
                .tint(BentoColor.white)
                .accessibilityLabel(Text("Posición de reproducción"))
                Text(verbatim: MediaFormat.duration(milliseconds: Int(playback.duration * 1000)))
                    .bentoFont(.metadata).monospacedDigit()
                Button { playback.muted.toggle() } label: {
                    Image(systemName: playback.muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
                        .frame(width: 44, height: 44)
                }
                .accessibilityLabel(playback.muted ? Text("Activar el sonido") : Text("Silenciar"))
            }
            .foregroundStyle(BentoColor.white)
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.bottom, 96)
        }
    }

    private func roundButton(_ symbol: String, label: LocalizedStringKey, size: CGFloat,
                             action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: size, weight: .semibold))
                .foregroundStyle(BentoColor.white)
                .frame(width: size * 2.2, height: size * 2.2)
                .background(BentoColor.black.opacity(0.45), in: Circle())
        }
        .buttonStyle(BentoPressStyle(scale: 0.9))
        .accessibilityLabel(Text(label))
    }
}

// MARK: - Motion photo

/// A motion photo's movie (`/motion`), looped and muted over the still while "Movimiento" is on.
struct MotionOverlay: View {
    let asset: AssetResponse
    @Environment(PhotosServices.self) private var services
    @State private var player: AVQueuePlayer?
    @State private var looper: AVPlayerLooper?
    @State private var ready = false

    var body: some View {
        Group {
            if let player {
                PlayerLayerView(player: player)
                    .rotationEffect(.degrees(Double(MediaRotation.degrees(asset))))
                    .opacity(ready ? 1 : 0)
            }
        }
        .allowsHitTesting(false)
        .task {
            let item = AVPlayerItem(asset: services.media.asset(for: BentoMediaURL.motion(asset.id)))
            let queue = AVQueuePlayer()
            queue.isMuted = true
            looper = AVPlayerLooper(player: queue, templateItem: item)
            player = queue
            queue.play()
            try? await Task.sleep(for: .milliseconds(350))
            withBentoAnimation(.state) { ready = true }
        }
        .onDisappear {
            player?.pause()
            looper = nil
            player = nil
        }
    }
}
