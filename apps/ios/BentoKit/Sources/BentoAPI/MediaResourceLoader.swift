#if canImport(AVFoundation) && canImport(UniformTypeIdentifiers)
import AVFoundation
import BentoEngine
import Foundation
import UniformTypeIdentifiers

/// Player URLs for Bento media (Android's `BentoMediaUris`). AVPlayer cannot add the bearer token or check the
/// server proof, so these use a custom scheme that AVFoundation hands to `BentoMediaLoader`, which fetches each
/// byte range through `EngineAPIClient.open`.
///
/// The viewer plays `asset(id)` (the original, `/content`) when the asset is `locally_available`, else
/// `playback(id)` (the 720p copy) when `playback_url` is set, else the original; if the copy fails to load it falls
/// back once to the original at the same position (`architecture/video-playback-copies.md` §5).
public enum BentoMediaURL {
    public static let scheme = "bento-media"

    public static func asset(_ assetID: String) -> URL { url(assetID, nil) }
    public static func playback(_ assetID: String) -> URL { url(assetID, "playback") }
    public static func motion(_ assetID: String) -> URL { url(assetID, "motion") }

    /// The loopback path a media URL stands for, or nil when it is not one of ours.
    public static func path(for url: URL?) -> String? {
        guard let url, url.scheme == scheme, url.host == "asset" else { return nil }
        let parts = url.path.split(separator: "/").map(String.init)
        guard let id = parts.first, !id.isEmpty else { return nil }
        switch parts.count == 1 ? nil : parts[1] {
        case nil: return AssetPaths.content(id)
        case "playback"?: return AssetPaths.playback(id)
        case "motion"?: return AssetPaths.motion(id)
        default: return nil
        }
    }

    private static func url(_ assetID: String, _ route: String?) -> URL {
        var components = URLComponents()
        components.scheme = scheme
        components.host = "asset"
        components.path = "/" + ([assetID] + (route.map { [$0] } ?? [])).joined(separator: "/")
        return components.url!
    }
}

/// Serves `BentoMediaURL`s to AVFoundation (Android's Media3 `bentoDataSourceFactory`): every loading request becomes
/// a verified Range request to the engine. Keep one loader alive for the app: `AVURLAsset` holds it weakly.
///
/// ```swift
/// let item = AVPlayerItem(asset: mediaLoader.asset(for: BentoMediaURL.playback(asset.id)))
/// ```
public final class BentoMediaLoader: NSObject, AVAssetResourceLoaderDelegate, @unchecked Sendable {
    private let client: EngineAPIClient
    private let queue = DispatchQueue(label: "dev.bento.media-loader")
    private let tasks = Locked<[ObjectIdentifier: Task<Void, Never>]>([:])

    public init(client: EngineAPIClient) {
        self.client = client
    }

    public func asset(for url: URL) -> AVURLAsset {
        let asset = AVURLAsset(url: url)
        asset.resourceLoader.setDelegate(self, queue: queue)
        return asset
    }

    public func resourceLoader(
        _ resourceLoader: AVAssetResourceLoader,
        shouldWaitForLoadingOfRequestedResource loadingRequest: AVAssetResourceLoadingRequest
    ) -> Bool {
        guard let path = BentoMediaURL.path(for: loadingRequest.request.url) else { return false }
        let request = LoadingRequest(loadingRequest)
        let key = ObjectIdentifier(loadingRequest)
        let task = Task { [weak self] in
            await self?.serve(request, path: path)
            _ = self?.tasks.update { $0.removeValue(forKey: key) }
        }
        tasks.update { $0[key] = task }
        return true
    }

    public func resourceLoader(
        _ resourceLoader: AVAssetResourceLoader,
        didCancel loadingRequest: AVAssetResourceLoadingRequest
    ) {
        let key = ObjectIdentifier(loadingRequest)
        tasks.update { $0.removeValue(forKey: key) }?.cancel()
    }

    private func serve(_ box: LoadingRequest, path: String) async {
        let request = box.request
        let range: String
        if let data = request.dataRequest {
            let start = data.requestedOffset
            range = data.requestsAllDataToEndOfResource
                ? "bytes=\(start)-"
                : "bytes=\(start)-\(start + Int64(data.requestedLength) - 1)"
        } else {
            range = "bytes=0-1"
        }
        do {
            let stream = try await client.open(path: path, headers: ["Range": range])
            defer { stream.cancel() }
            let http = stream.response
            guard http.statusCode == 200 || http.statusCode == 206 else {
                let body = try? await stream.readAll()
                throw APIError.http(HTTPProblem.from(status: http.statusCode, body: body))
            }
            if let info = request.contentInformationRequest {
                let mime = http.value(forHTTPHeaderField: "Content-Type")?.split(separator: ";").first.map(String.init)
                info.contentType = mime.flatMap { UTType(mimeType: $0)?.identifier } ?? UTType.mpeg4Movie.identifier
                info.contentLength = Self.totalLength(http) ?? 0
                info.isByteRangeAccessSupported = http.statusCode == 206
                    || http.value(forHTTPHeaderField: "Accept-Ranges") == "bytes"
            }
            if let data = request.dataRequest {
                // A 200 answer starts at byte 0: skip up to the offset that was asked for.
                var skip = http.statusCode == 200 ? Int(data.requestedOffset) : 0
                for try await chunk in stream.chunks {
                    try Task.checkCancellation()
                    if skip >= chunk.count {
                        skip -= chunk.count
                        continue
                    }
                    data.respond(with: skip > 0 ? chunk.subdata(in: skip..<chunk.count) : chunk)
                    skip = 0
                }
            }
            request.finishLoading()
        } catch is CancellationError {
            // AVFoundation cancelled the request; it must not be finished again.
        } catch {
            if !Task.isCancelled { request.finishLoading(with: error) }
        }
    }

    /// `Content-Range: bytes a-b/total`, else `Content-Length` of a full answer.
    static func totalLength(_ http: HTTPURLResponse) -> Int64? {
        if let range = http.value(forHTTPHeaderField: "Content-Range"), let slash = range.lastIndex(of: "/") {
            return Int64(range[range.index(after: slash)...])
        }
        return http.statusCode == 200 ? http.value(forHTTPHeaderField: "Content-Length").flatMap { Int64($0) } : nil
    }
}

/// AVFoundation's loading request is not `Sendable`; it is only touched by the one task that serves it.
private struct LoadingRequest: @unchecked Sendable {
    let request: AVAssetResourceLoadingRequest

    init(_ request: AVAssetResourceLoadingRequest) {
        self.request = request
    }
}
#endif
