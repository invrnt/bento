import BentoAPI
import BentoData
import BentoDesign
import ImageIO
import SwiftUI

/// Camera details in words: "Apple iPhone 15 Pro", "ƒ/1,8 · 1/120 s · ISO 100 · 24 mm".
struct ExifLines: Equatable, Sendable {
    var camera: String?
    var exposure: String?
    var latitude: Double?
    var longitude: Double?

    var isEmpty: Bool { camera == nil && exposure == nil && latitude == nil }

    init(camera: String? = nil, exposure: String? = nil, latitude: Double? = nil, longitude: Double? = nil) {
        self.camera = camera
        self.exposure = exposure
        self.latitude = latitude
        self.longitude = longitude
    }

    /// From the engine's summary.
    init(_ exif: ExifSummaryResponse) {
        self.init(make: exif.cameraMake, model: exif.cameraModel, lens: exif.lensModel, fNumber: exif.fNumber,
                  exposure: exif.exposureDisplay ?? exif.exposureTimeS.map(Self.exposureTime), iso: exif.iso,
                  focal: exif.focalLengthMm, latitude: exif.latitude, longitude: exif.longitude)
    }

    init(make: String?, model: String?, lens: String?, fNumber: Double?, exposure: String?, iso: Int?,
         focal: Double?, latitude: Double?, longitude: Double?) {
        let make = make?.trimmingCharacters(in: .whitespaces)
        let model = model?.trimmingCharacters(in: .whitespaces)
        var camera: String?
        if let model, !model.isEmpty {
            camera = make.map { !$0.isEmpty && !model.lowercased().hasPrefix($0.lowercased()) ? "\($0) \(model)" : model }
                ?? model
        } else if let make, !make.isEmpty {
            camera = make
        }
        if let lens, !lens.isEmpty { camera = camera.map { "\($0) · \(lens)" } ?? lens }
        var parts: [String] = []
        if let fNumber { parts.append("ƒ/" + fNumber.formatted(.number.precision(.fractionLength(0...1)))) }
        if let exposure { parts.append(exposure) }
        if let iso { parts.append("ISO \(iso)") }
        if let focal { parts.append(focal.formatted(.number.precision(.fractionLength(0...1))) + " mm") }
        self.init(camera: camera, exposure: parts.isEmpty ? nil : parts.joined(separator: " · "),
                  latitude: latitude, longitude: longitude)
    }

    static func exposureTime(_ seconds: Double) -> String {
        guard seconds > 0 else { return "" }
        if seconds >= 1 { return seconds.formatted(.number.precision(.fractionLength(0...1))) + " s" }
        return "1/\(Int((1 / seconds).rounded())) s"
    }

    /// Reads the header of an original that is on this phone (the first 256 KB hold the EXIF block).
    static func read(_ data: Data) -> ExifLines? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any] else { return nil }
        let tiff = properties[kCGImagePropertyTIFFDictionary] as? [CFString: Any]
        let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any]
        let gps = properties[kCGImagePropertyGPSDictionary] as? [CFString: Any]
        var latitude = gps?[kCGImagePropertyGPSLatitude] as? Double
        var longitude = gps?[kCGImagePropertyGPSLongitude] as? Double
        if (gps?[kCGImagePropertyGPSLatitudeRef] as? String) == "S" { latitude = latitude.map { -$0 } }
        if (gps?[kCGImagePropertyGPSLongitudeRef] as? String) == "W" { longitude = longitude.map { -$0 } }
        let isos = exif?[kCGImagePropertyExifISOSpeedRatings] as? [Int]
        let lines = ExifLines(
            make: tiff?[kCGImagePropertyTIFFMake] as? String,
            model: tiff?[kCGImagePropertyTIFFModel] as? String,
            lens: exif?[kCGImagePropertyExifLensModel] as? String,
            fNumber: exif?[kCGImagePropertyExifFNumber] as? Double,
            exposure: (exif?[kCGImagePropertyExifExposureTime] as? Double).map(exposureTime),
            iso: isos?.first,
            focal: exif?[kCGImagePropertyExifFocalLength] as? Double,
            latitude: latitude,
            longitude: longitude
        )
        return lines.isEmpty ? nil : lines
    }
}

/// Everything "Detalles" shows beyond the asset itself, loaded when the sheet opens.
struct ViewerInfoData: Equatable {
    var exif: ExifLines?
    var folderPath: String?
    var albums: [String] = []
    var devices: [String] = []
    var edited = false
    var loaded = false
}

/// "Detalles": name, capture date, size, camera, location, folder, albums, the devices it came from, where the
/// file is and whether it opens offline.
struct ViewerInfoSheet: View {
    let asset: AssetResponse
    let onRename: () -> Void
    let onEditDate: () -> Void
    let onOffline: (Bool) -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @State private var info = ViewerInfoData()

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Detalles") { dismiss() }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    row(.rename, asset.filename, String(localized: "Nombre"), action: ("Editar el nombre", onRename))
                    if asset.dateEstimated {
                        row(.calendar, captureLine, estimatedLine, action: ("Editar fecha y hora", onEditDate))
                    } else {
                        row(.calendar, captureLine, String(localized: "Fecha"),
                            action: ("Editar fecha y hora", onEditDate))
                    }
                    row(.file, sizeLine, String(localized: "Tamaño"))
                    if let camera = info.exif?.camera {
                        row(.image, camera, info.exif?.exposure ?? String(localized: "Cámara"))
                    } else if let exposure = info.exif?.exposure {
                        row(.image, exposure, String(localized: "Cámara"))
                    }
                    if let latitude = info.exif?.latitude, let longitude = info.exif?.longitude {
                        row(.location, coordinates(latitude, longitude), String(localized: "Ubicación"),
                            action: ("Abrir en Mapas", { openMaps(latitude, longitude) }))
                    }
                    if let path = info.folderPath {
                        row(.folder, path, String(localized: "Carpeta"))
                    }
                    if !info.albums.isEmpty {
                        row(.albums, info.albums.joined(separator: ", "), String(localized: "Álbumes"))
                    }
                    if !info.devices.isEmpty {
                        row(.devices, String(localized: "Añadido desde \(info.devices.joined(separator: ", "))"),
                            String(localized: "Dispositivo"))
                    }
                    if info.edited {
                        row(.edit, String(localized: "Versión editada · la anterior está en la Papelera"),
                            String(localized: "Versión"))
                    }
                    row(storageIcon, storageLine, String(localized: "Dónde está"))
                    offlineRow
                    if !info.loaded {
                        ProgressView().frame(maxWidth: .infinity).padding(BentoSpacing.s4)
                    }
                }
                .padding(.bottom, BentoSpacing.s6)
                .bentoAnimation(.layer, value: info)
            }
        }
        .bentoSheetStyle()
        .task(id: asset.id) { await load() }
    }

    private func row(_ icon: BentoIcon, _ headline: String, _ supporting: String,
                     action: (LocalizedStringKey, () -> Void)? = nil) -> some View {
        HStack(alignment: .center, spacing: 14) {
            BentoRowIcon(icon)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: headline).bentoFont(.body).foregroundStyle(BentoColor.ink).textSelection(.enabled)
                Text(verbatim: supporting).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            if let action {
                Button(action: action.1) {
                    Text(action.0).bentoFont(.labelStrong).foregroundStyle(BentoColor.accentInk)
                }
                .buttonStyle(BentoPressStyle())
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, 10)
        .frame(minHeight: 56)
    }

    private var offlineRow: some View {
        let pinned = asset.offlinePinned
        return HStack(spacing: 14) {
            BentoRowIcon(.download)
            VStack(alignment: .leading, spacing: 2) {
                Text("Disponible sin conexión").bentoFont(.body).foregroundStyle(BentoColor.ink)
                availability
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            Spacer(minLength: 0)
            Toggle("", isOn: Binding(get: { pinned }, set: onOffline))
                .labelsHidden()
                .tint(BentoColor.accent)
                .accessibilityLabel(Text("Disponible sin conexión"))
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, 10)
    }

    private var availability: Text {
        if asset.offlinePinned { return Text("Disponible sin conexión") }
        if asset.locallyAvailable { return Text("Se abre sin conexión: está en este teléfono") }
        return Text("El original necesita conexión")
    }

    // MARK: Lines

    private var captureLine: String {
        if let local = asset.takenLocal {
            let offset = MediaFormat.offset(asset.takenOffsetMin)
            let when = MediaFormat.localDateTime(local)
            return offset.isEmpty ? when : "\(when) · \(offset)"
        }
        return MediaFormat.dateTime(asset.takenAt ?? asset.createdAt)
    }

    private var estimatedLine: String {
        switch asset.takenSource {
        case "filename": String(localized: "Fecha estimada por el nombre del archivo")
        case "file_mtime": String(localized: "Fecha estimada por la fecha del archivo")
        case "upload": String(localized: "Fecha estimada por la fecha de subida")
        default: String(localized: "Fecha estimada")
        }
    }

    private var sizeLine: String {
        var parts = [MediaFormat.bytes(asset.sizeBytes)]
        if let width = asset.width, let height = asset.height, width > 0, height > 0 {
            let turned = MediaRotation.swapsAxes(MediaRotation.degrees(asset))
            let (w, h) = turned ? (height, width) : (width, height)
            let megapixels = (Double(w * h) / 1_000_000).formatted(.number.precision(.fractionLength(0...1)))
            parts.append("\(w) × \(h) · \(megapixels)\u{00A0}MP")
        }
        if MediaFormat.isVideo(asset), let duration = asset.durationMs {
            parts.append(MediaFormat.duration(milliseconds: duration))
        }
        return parts.joined(separator: " · ")
    }

    private var storageLine: String {
        switch asset.remoteState {
        case "local_only": String(localized: "En este teléfono · se subirá con Wi-Fi")
        case "uploading": String(localized: "Subiendo…")
        case "failed": String(localized: "No se pudo subir · ver actividad")
        default: String(localized: "En tu nube · cifrado")
        }
    }

    private var storageIcon: BentoIcon {
        switch asset.remoteState {
        case "local_only", "uploading": .cloudUpload
        case "failed": .cloudOff
        default: .shield
        }
    }

    private func coordinates(_ latitude: Double, _ longitude: Double) -> String {
        let style = FloatingPointFormatStyle<Double>.number.precision(.fractionLength(5))
        return "\(latitude.formatted(style)), \(longitude.formatted(style))"
    }

    private func openMaps(_ latitude: Double, _ longitude: Double) {
        var components = URLComponents(string: "https://maps.apple.com/")
        components?.queryItems = [URLQueryItem(name: "ll", value: "\(latitude),\(longitude)"),
                                  URLQueryItem(name: "q", value: asset.filename)]
        if let url = components?.url { openURL(url) }
    }

    // MARK: Loading

    private func load() async {
        let api = services.api
        let binary = services.binary
        let asset = asset
        var next = ViewerInfoData()
        if let exif = asset.exif { next.exif = ExifLines(exif) }
        info = next
        async let path = Self.folderPath(api, asset)
        async let albums = Self.albums(api, asset)
        async let detail = Self.detail(api, asset)
        async let exifRead = Self.exif(binary, asset)
        next.folderPath = await path
        next.albums = await albums
        let fullDetail = await detail
        next.devices = Array(Set((fullDetail?.sources ?? []).compactMap { $0.deviceName ?? $0.label })).sorted()
        next.edited = fullDetail?.previousVersionId != nil
        if next.exif == nil { next.exif = await exifRead } else { _ = await exifRead }
        next.loaded = true
        info = next
    }

    private nonisolated static func folderPath(_ api: BentoEndpoints, _ asset: AssetResponse) async -> String? {
        guard let value = try? await api.drivePaths(body: DrivePathsRequest(ids: [asset.id])) else { return nil }
        return value["paths"]?[asset.id]?.stringValue
    }

    private nonisolated static func albums(_ api: BentoEndpoints, _ asset: AssetResponse) async -> [String] {
        let space = asset.spaceId == SpaceRef.personalID ? nil : asset.spaceId
        guard let page = try? await api.listAlbums(limit: 200, space: space) else { return [] }
        return page.items.filter { $0.deletedAt == nil && $0.assetIds.contains(asset.id) }.map(\.title)
    }

    private nonisolated static func detail(_ api: BentoEndpoints, _ asset: AssetResponse) async -> AssetResponse? {
        try? await api.photoDetail(assetId: asset.id)
    }

    /// Only for an original on this phone, as on Android (reading a remote one would download it).
    private nonisolated static func exif(_ binary: BinaryEndpoints, _ asset: AssetResponse) async -> ExifLines? {
        guard asset.exif == nil, asset.locallyAvailable, asset.kind != "video", !asset.mimeType.hasPrefix("video/")
        else { return nil }
        guard let response = try? await binary.bytes(path: AssetPaths.content(asset.id),
                                                      headers: ["Range": "bytes=0-262143"]) else { return nil }
        return ExifLines.read(response.body)
    }
}
