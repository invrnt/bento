import CoreGraphics
import XCTest
@testable import BentoEngine

final class OcrTests: XCTestCase {
    func testMappingUsesTopLeftPixelBoxesLikeMLKit() {
        let result = OcrMapping.map(lines: [
            .init(text: "Hola", box: CGRect(x: 0.1, y: 0.7, width: 0.5, height: 0.2), confidence: 0.9),
            .init(text: "  ", box: .zero, confidence: 1),
            .init(text: "mundo", box: CGRect(x: 0, y: 0, width: 1, height: 0.1), confidence: 2),
        ], width: 1000, height: 500, language: "es")
        XCTAssertEqual(result["text"] as? String, "Hola\nmundo")
        XCTAssertEqual(result["language"] as? String, "es")
        let lines = result["lines"] as? [[String: Any]] ?? []
        XCTAssertEqual(lines.count, 2)
        XCTAssertEqual(lines[0]["box"] as? [Int], [100, 50, 500, 100])
        XCTAssertEqual(try XCTUnwrap(lines[0]["confidence"] as? Double), 0.9, accuracy: 0.001)
        XCTAssertEqual(lines[1]["box"] as? [Int], [0, 450, 1000, 50])
        XCTAssertTrue(lines[1]["confidence"] is NSNull, "out-of-range confidences are dropped")
    }

    func testLanguageOfTheRecognizedText() {
        let spanish = "La factura del mes de marzo está pagada y guardada en la carpeta"
        XCTAssertEqual(OcrMapping.language(of: spanish), "es")
        XCTAssertEqual(OcrMapping.language(of: "The invoice for March was paid and saved in the folder"), "en")
        XCTAssertNil(OcrMapping.language(of: "ok"))
    }

    func testRecognizesRenderedText() throws {
        let ocr = IOSOcr()
        guard try ocr.available() else { throw XCTSkip("Vision text recognition is not available here") }
        let directory = try TestMedia.directory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let source = directory.appendingPathComponent("text.png")
        TestMedia.write(TestMedia.textImage(["BENTO 2024", "Factura pagada"]), to: source, type: .png)
        let json: String
        do {
            json = try ocr.recognize(source: source.path, maxSide: 1000)
        } catch {
            #if targetEnvironment(simulator)
            throw XCTSkip("Vision could not run in this simulator (\(BridgeFailure.code(of: error) ?? "?"))")
            #else
            throw error
            #endif
        }
        let result = TestMedia.json(json)
        let text = (result["text"] as? String ?? "").uppercased()
        XCTAssertTrue(text.contains("BENTO"), text)
        let lines = result["lines"] as? [[String: Any]] ?? []
        XCTAssertFalse(lines.isEmpty)
        for line in lines {
            let box = line["box"] as? [Int] ?? []
            XCTAssertEqual(box.count, 4)
            // The image was downscaled from 1200×500 to 1000×417: boxes are in those pixels.
            XCTAssertLessThanOrEqual((box.first ?? 0) + (box.dropFirst(2).first ?? 0), 1001)
        }
        XCTAssertEqual(TestMedia.code { try ocr.recognize(source: "/missing.png", maxSide: 1000) }, "not_found")
    }
}
