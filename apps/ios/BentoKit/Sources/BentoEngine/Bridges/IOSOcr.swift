import BentoFFI
import CoreGraphics
import Foundation
import NaturalLanguage
import Vision

/// Maps Vision's observations to the OCR result shape the engine reads from ML Kit (`ocr_mlkit.rs`):
/// `{text, language, lines:[{text, box:[x,y,w,h], confidence}]}`, boxes in pixels of the (downscaled) image that was
/// recognized, origin top-left.
enum OcrMapping {
    struct RawLine: Equatable, Sendable {
        /// Vision's normalized bounding box (origin bottom-left).
        var text: String
        var box: CGRect
        var confidence: Float?
    }

    static func map(lines: [RawLine], width: Int, height: Int, language: String?) -> [String: Any] {
        let kept = lines.filter { !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        return [
            "text": kept.map(\.text).joined(separator: "\n"),
            "language": BridgeJSON.value(language),
            "lines": kept.map { line -> [String: Any] in
                let x = Int((line.box.minX * CGFloat(width)).rounded())
                let top = Int(((1 - line.box.maxY) * CGFloat(height)).rounded())
                let w = max(0, Int((line.box.width * CGFloat(width)).rounded()))
                let h = max(0, Int((line.box.height * CGFloat(height)).rounded()))
                let confidence = line.confidence.map(Double.init).flatMap { (0...1).contains($0) ? $0 : nil }
                return ["text": line.text, "box": [x, top, w, h], "confidence": BridgeJSON.value(confidence)]
            },
        ]
    }

    /// `es` or `en` (BCP-47, as ML Kit reports), or nil when the text is too short to tell.
    static func language(of text: String) -> String? {
        guard text.count >= 3 else { return nil }
        let recognizer = NLLanguageRecognizer()
        recognizer.languageConstraints = [.spanish, .english]
        recognizer.processString(text)
        return recognizer.dominantLanguage?.rawValue
    }
}

/// Bridge `ocr` over Vision `VNRecognizeTextRequest` (accurate, Spanish and English, on-device). The image is decoded
/// with ImageIO at `max_side` with its orientation applied, so boxes are in the same pixels ML Kit reports.
public final class IOSOcr: BentoFFI.Ocr, @unchecked Sendable {
    private let languages: [String]
    private let timeout: TimeInterval
    private let lock = NSLock()
    private var supported: Bool?

    public init(languages: [String] = ["es-ES", "en-US"], timeout: TimeInterval = 60) {
        self.languages = languages
        self.timeout = timeout
    }

    public func available() throws -> Bool {
        if let supported = lock.withLock({ supported }) { return supported }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        let known = (try? request.supportedRecognitionLanguages()) ?? []
        let answer = !known.isEmpty
        lock.withLock { supported = answer }
        return answer
    }

    public func recognize(source: String, maxSide: Int32) throws -> String {
        try bridgeCall {
            guard try available() else { throw BridgeFailure.error(BridgeCode.unsupported) }
            let imageSource = try ImageDecoding.imageSource(BridgeSource.parse(source))
            let image = try ImageDecoding.thumbnail(imageSource, maxSide: Int(maxSide))
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = true
            let known = Set((try? request.supportedRecognitionLanguages()) ?? [])
            let wanted = languages.filter(known.contains)
            if !wanted.isEmpty { request.recognitionLanguages = wanted }
            let lines = try perform(request, on: image)
            let text = lines.map(\.text).joined(separator: "\n")
            return try BridgeJSON.encode(OcrMapping.map(lines: lines, width: image.width, height: image.height,
                                                        language: OcrMapping.language(of: text)))
        }
    }

    /// Runs the request off the engine thread so a stuck recognition can be cancelled after `timeout`.
    private func perform(_ request: VNRecognizeTextRequest, on image: CGImage) throws -> [OcrMapping.RawLine] {
        let work = Unchecked((request, VNImageRequestHandler(cgImage: image, orientation: .up, options: [:])))
        let box = ResultBox<[OcrMapping.RawLine]>()
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .utility).async {
            let (request, handler) = work.value
            do {
                try handler.perform([request])
                let lines = (request.results ?? []).compactMap { observation -> OcrMapping.RawLine? in
                    guard let best = observation.topCandidates(1).first else { return nil }
                    return OcrMapping.RawLine(text: best.string, box: observation.boundingBox,
                                              confidence: best.confidence)
                }
                box.set(.success(lines))
            } catch {
                box.set(.failure(error))
            }
            done.signal()
        }
        guard done.wait(timeout: .now() + timeout) == .success else {
            work.value.0.cancel()
            throw BridgeFailure.error(BridgeCode.cancelled)
        }
        switch box.get() {
        case let .success(lines): return lines
        default: throw BridgeFailure.error(BridgeCode.io)
        }
    }
}
