#if canImport(SwiftUI) && canImport(UIKit)
import SwiftUI
import UIKit

private struct BentoImageLoaderKey: EnvironmentKey {
    static let defaultValue: BentoImageLoader? = nil
}

extension EnvironmentValues {
    /// The app's image loader; set once at the root: `.environment(\.bentoImageLoader, loader)`.
    public var bentoImageLoader: BentoImageLoader? {
        get { self[BentoImageLoaderKey.self] }
        set { self[BentoImageLoaderKey.self] = newValue }
    }
}

/// The phase of a `BentoAsyncImage`.
public enum BentoImagePhase {
    case empty
    case success(Image)
    case failure
}

/// An asset image loaded through `BentoImageLoader` (the Coil `AsyncImage` of Android). A memory hit draws in the
/// first frame, so scrolling back through a grid never flashes placeholders; a miss loads while the view is on
/// screen and is cancelled when it leaves.
///
/// ```swift
/// BentoAsyncImage(.thumbnail(asset)) { phase in
///     switch phase {
///     case let .success(image): image.resizable().scaledToFill()
///     default: Rectangle().fill(BentoColor.surfaceSunken)
///     }
/// }
/// ```
public struct BentoAsyncImage<Content: View>: View {
    @Environment(\.bentoImageLoader) private var loader
    @State private var loaded: (key: String, image: UIImage)?
    @State private var failedKey: String?
    private let image: BentoImage
    private let content: (BentoImagePhase) -> Content

    public init(_ image: BentoImage, @ViewBuilder content: @escaping (BentoImagePhase) -> Content) {
        self.image = image
        self.content = content
    }

    public var body: some View {
        content(phase)
            .task(id: image) {
                guard let loader, current == nil else { return }
                do {
                    let decoded = try await loader.load(image)
                    if let uiImage = decoded.uiImage { loaded = (image.cacheKey, uiImage) }
                } catch is CancellationError {
                    // The view went away or shows another image.
                } catch {
                    if !Task.isCancelled { failedKey = image.cacheKey }
                }
            }
    }

    private var current: UIImage? {
        if let loaded, loaded.key == image.cacheKey { return loaded.image }
        return loader?.cached(image)?.uiImage
    }

    private var phase: BentoImagePhase {
        if let current { return .success(Image(uiImage: current)) }
        return failedKey == image.cacheKey ? .failure : .empty
    }
}
#endif
