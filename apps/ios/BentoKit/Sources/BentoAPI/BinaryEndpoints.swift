import Foundation
import BentoEngine
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// Thumbnail sizes the engine stores (`api/android-endpoints.md` §5).
public enum ThumbnailSize: Int, Sendable, Hashable, CaseIterable {
    case small = 256
    case medium = 512
    case large = 1024

    /// The nearest stored size not smaller than `pixels` (or the largest).
    public static func atLeast(_ pixels: Int) -> ThumbnailSize {
        allCases.first { $0.rawValue >= pixels } ?? .large
    }
}

/// Paths of the binary asset routes, in one place (the image loader and the video player use them too).
public enum AssetPaths {
    public static func thumbnail(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/thumbnail" }
    /// The preview JPEG (at most 1600 px).
    public static func preview(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/preview" }
    /// The original bytes, Range-capable.
    public static func content(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/content" }
    /// A video's 720p playback copy (`video/mp4`, Range; 404 `playback_unavailable` without one).
    public static func playback(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/playback" }
    /// The original as an attachment (download, share, edit at full quality).
    public static func download(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/download" }
    /// A Motion Photo's embedded MP4 (`video/mp4`, Range; 404 when the asset is not a Motion Photo).
    public static func motion(_ assetID: String) -> String { "/api/assets/\(segment(assetID))/motion" }

    /// An asset id as one path segment; ids never contain separators, so one that does is a programming error.
    static func segment(_ value: String) -> String {
        precondition(!value.isEmpty && !value.contains(where: { "/?#".contains($0) || $0.isWhitespace }),
                     "bad asset id")
        return BentoEndpoints.segment(value)
    }
}

/// A file to upload, streamed from disk (never read whole into memory).
public struct UploadFile: Sendable, Hashable {
    public var url: URL
    public var fileName: String
    public var mimeType: String

    public init(url: URL, fileName: String? = nil, mimeType: String = "application/octet-stream") {
        self.url = url
        self.fileName = fileName ?? url.lastPathComponent
        self.mimeType = mimeType
    }
}

/// The operations the generator leaves out (multipart, binary bodies, plain text): Android's `BinaryEndpoints`.
public struct BinaryEndpoints: Sendable {
    public let client: EngineAPIClient
    /// Where multipart bodies are assembled before they stream out (`Caches/Bento/tmp` in the app).
    public let temporaryDirectory: URL

    public init(client: EngineAPIClient, temporaryDirectory: URL = FileManager.default.temporaryDirectory) {
        self.client = client
        self.temporaryDirectory = temporaryDirectory
    }

    /// `POST /api/assets/upload` (multipart `file` plus `folder_id`, `mode`, `space_id`, `file_mtime_ms`,
    /// `source_kind`; a nil `spaceID` is the personal space). The body is written to a temporary file next to the
    /// original and streamed from there, so a large video never sits in memory.
    public func uploadAsset(
        _ file: UploadFile,
        folderID: String? = nil,
        mode: String? = nil,
        spaceID: String? = nil,
        fileModifiedMilliseconds: Int? = nil,
        sourceKind: String? = nil
    ) async throws -> AssetResponse {
        var fields: [(String, String)] = []
        if let folderID { fields.append(("folder_id", folderID)) }
        if let mode { fields.append(("mode", mode)) }
        if let spaceID { fields.append(("space_id", spaceID)) }
        if let fileModifiedMilliseconds { fields.append(("file_mtime_ms", String(fileModifiedMilliseconds))) }
        if let sourceKind { fields.append(("source_kind", sourceKind)) }
        let multipart = Multipart()
        let bodyURL = temporaryDirectory.appendingPathComponent("upload-\(UUID().uuidString).multipart")
        defer { try? FileManager.default.removeItem(at: bodyURL) }
        try FileManager.default.createDirectory(at: temporaryDirectory, withIntermediateDirectories: true)
        try multipart.write(fields: fields, file: file, to: bodyURL)
        let (data, http) = try await EngineTransport.mapping {
            try await client.upload(path: "/api/assets/upload", headers: ["Content-Type": multipart.contentType],
                                    fromFile: bodyURL)
        }
        let response = try EngineTransport.response(data: data, http: http)
        return try BentoEndpoints.decode(AssetResponse.self, from: response.body)
    }

    /// `POST /api/photos/{id}/edited-copy` (multipart `file`): stores an edited photo as a new photo next to
    /// `originalID` (same capture time, space and folder). The original never changes.
    public func uploadEditedCopy(originalID: String, fileName: String, mimeType: String, data: Data)
        async throws -> AssetResponse {
        let multipart = Multipart()
        let body = multipart.body(fields: [], fileName: fileName, mimeType: mimeType, data: data)
        let path = "/api/photos/\(BentoEndpoints.segment(originalID))/edited-copy"
        let response = try await bytes(method: "POST", path: path, headers: ["Content-Type": multipart.contentType],
                                       body: body)
        return try BentoEndpoints.decode(AssetResponse.self, from: response.body)
    }

    /// A thumbnail's JPEG bytes (widgets and tests; screens use `BentoImageLoader`).
    public func thumbnailBytes(_ assetID: String, size: ThumbnailSize = .small) async throws -> Data {
        try await bytes(path: "\(AssetPaths.thumbnail(assetID))?size=\(size.rawValue)").body
    }

    /// The preview JPEG's bytes (at most 1600 px).
    public func previewBytes(_ assetID: String) async throws -> Data {
        try await bytes(path: AssetPaths.preview(assetID)).body
    }

    /// The original file's bytes, e.g. to edit a photo at full quality. Large files: use `download(_:to:)`.
    public func originalBytes(_ assetID: String) async throws -> Data {
        try await bytes(path: AssetPaths.download(assetID)).body
    }

    /// Streams the original to `destination` (replaced if it exists) and returns the response headers.
    @discardableResult
    public func download(_ assetID: String, to destination: URL) async throws -> APIResponse {
        let stream = try await EngineTransport.mapping { try await client.open(path: AssetPaths.download(assetID)) }
        defer { stream.cancel() }
        let http = stream.response
        guard (200..<300).contains(http.statusCode) else {
            let body = try? await stream.readAll()
            _ = try EngineTransport.response(data: body ?? Data(), http: http)
            throw APIError.http(HTTPProblem.from(status: http.statusCode, body: body))
        }
        let partial = destination.appendingPathExtension("part")
        _ = FileManager.default.createFile(atPath: partial.path, contents: nil)
        let handle = try FileHandle(forWritingTo: partial)
        do {
            try await EngineTransport.mapping {
                for try await chunk in stream.chunks { try handle.write(contentsOf: chunk) }
            }
            try handle.close()
        } catch {
            try? handle.close()
            try? FileManager.default.removeItem(at: partial)
            throw error
        }
        try? FileManager.default.removeItem(at: destination)
        try FileManager.default.moveItem(at: partial, to: destination)
        return try EngineTransport.response(data: Data(), http: http)
    }

    /// `GET /api/account/avatar`: the Telegram account photo, or nil when there is none.
    public func accountAvatar() async throws -> Data? {
        try await optionalBytes(path: "/api/account/avatar")
    }

    /// A shared-space member's Telegram photo (small JPEG), or nil when they have none.
    public func spaceMemberAvatar(spaceID: String, userID: String) async throws -> Data? {
        let path = "/api/spaces/\(BentoEndpoints.segment(spaceID))/members/\(BentoEndpoints.segment(userID))/avatar"
        return try await optionalBytes(path: path)
    }

    /// `GET /api/smart-search/license`: the embedding model's license text.
    public func smartSearchLicense() async throws -> String {
        String(decoding: try await bytes(path: "/api/smart-search/license").body, as: UTF8.self)
    }

    /// Any binary GET (or small body) through the verified client; error statuses throw `APIError`.
    public func bytes(method: String = "GET", path: String, headers: [String: String] = [:], body: Data? = nil)
        async throws -> APIResponse {
        let (data, http) = try await EngineTransport.mapping {
            try await client.send(method: method, path: path, headers: headers, body: body)
        }
        return try EngineTransport.response(data: data, http: http)
    }

    private func optionalBytes(path: String) async throws -> Data? {
        do {
            let response = try await bytes(path: path)
            return response.status == 204 || response.body.isEmpty ? nil : response.body
        } catch let APIError.http(problem) where problem.kind == .notFound {
            return nil
        }
    }
}

/// `multipart/form-data` bodies (RFC 7578).
struct Multipart: Sendable {
    let boundary = "bento-\(UUID().uuidString)"

    var contentType: String { "multipart/form-data; boundary=\(boundary)" }

    func body(fields: [(String, String)], fileName: String, mimeType: String, data: Data) -> Data {
        var body = head(fields: fields, fileName: fileName, mimeType: mimeType)
        body.append(data)
        body.append(tail)
        return body
    }

    /// Writes the body to `url`, copying the file in 1 MiB pieces.
    func write(fields: [(String, String)], file: UploadFile, to url: URL) throws {
        _ = FileManager.default.createFile(atPath: url.path, contents: nil)
        let output = try FileHandle(forWritingTo: url)
        defer { try? output.close() }
        try output.write(contentsOf: head(fields: fields, fileName: file.fileName, mimeType: file.mimeType))
        let input = try FileHandle(forReadingFrom: file.url)
        defer { try? input.close() }
        while let chunk = try input.read(upToCount: 1 << 20), !chunk.isEmpty {
            try output.write(contentsOf: chunk)
        }
        try output.write(contentsOf: tail)
    }

    func head(fields: [(String, String)], fileName: String, mimeType: String) -> Data {
        var text = ""
        for (name, value) in fields {
            text += "--\(boundary)\r\nContent-Disposition: form-data; name=\"\(Self.quoted(name))\"\r\n\r\n\(value)\r\n"
        }
        text += "--\(boundary)\r\nContent-Disposition: form-data; name=\"file\"; "
        text += "filename=\"\(Self.quoted(fileName))\"\r\n"
        text += "Content-Type: \(Self.headerSafe(mimeType))\r\n\r\n"
        return Data(text.utf8)
    }

    var tail: Data { Data("\r\n--\(boundary)--\r\n".utf8) }

    /// A quoted-string parameter: no line breaks, `"` and `\` escaped (the engine sanitizes the name again).
    static func quoted(_ value: String) -> String {
        headerSafe(value).replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"")
    }

    static func headerSafe(_ value: String) -> String {
        String(value.unicodeScalars.filter { $0 != "\r" && $0 != "\n" && $0 != "\0" }.map(Character.init))
    }
}
