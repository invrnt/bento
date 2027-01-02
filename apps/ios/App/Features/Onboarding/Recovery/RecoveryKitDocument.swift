import BentoAPI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The printable recovery kit (Android `RecoveryKitPdf`): one A4 page, always light, with the code in groups, its QR,
/// how to use it and the warning. Built in memory only when the person saves or prints it; never cached.
struct RecoveryKitDocument {
    let code: String
    let qr: QrMatrix?
    let accountName: String?
    let vaultCreatedAt: String?

    static let fileName = String(localized: "Kit de recuperación de Bento.pdf")

    private static let page = CGRect(x: 0, y: 0, width: 595, height: 842)
    private static let margin: CGFloat = 48
    private static let ink = UIColor(red: 0.11, green: 0.10, blue: 0.09, alpha: 1)
    private static let muted = UIColor(red: 0.38, green: 0.36, blue: 0.33, alpha: 1)
    private static let line = UIColor(red: 0.86, green: 0.84, blue: 0.80, alpha: 1)
    private static let sunken = UIColor(red: 0.96, green: 0.95, blue: 0.93, alpha: 1)
    private static let shu = UIColor(red: 0.78, green: 0.24, blue: 0.16, alpha: 1)

    func pdfData() -> Data {
        let format = UIGraphicsPDFRendererFormat()
        format.documentInfo = [kCGPDFContextTitle as String: String(localized: "Kit de recuperación de Bento")]
        let renderer = UIGraphicsPDFRenderer(bounds: Self.page, format: format)
        return renderer.pdfData { context in
            context.beginPage()
            draw()
        }
    }

    private func draw() {
        let width = Self.page.width - Self.margin * 2
        var y = Self.margin

        // Header: mark, title, tagline.
        let mark = CGRect(x: Self.margin, y: y, width: 34, height: 34)
        drawMark(in: mark)
        text(String(localized: "Kit de recuperación de Bento"), font: .systemFont(ofSize: 22, weight: .bold),
             color: Self.ink, at: CGPoint(x: Self.margin + 46, y: y - 1), width: width - 46)
        text(String(localized: "Tu nube privada, en orden."), font: .systemFont(ofSize: 11), color: Self.muted,
             at: CGPoint(x: Self.margin + 46, y: y + 24), width: width - 46)
        y += 58

        // Facts.
        var facts: [(String, String)] = []
        if let accountName, !accountName.isEmpty {
            facts.append((String(localized: "Cuenta de Telegram"), accountName))
        }
        if let created = TrustDates.long(vaultCreatedAt) {
            facts.append((String(localized: "Nube creada el"), created))
        }
        facts.append((String(localized: "Kit generado el"), TrustDates.long(Date())))
        for (label, value) in facts {
            text(label, font: .systemFont(ofSize: 10, weight: .medium), color: Self.muted,
                 at: CGPoint(x: Self.margin, y: y), width: 150)
            text(value, font: .systemFont(ofSize: 11, weight: .semibold), color: Self.ink,
                 at: CGPoint(x: Self.margin + 150, y: y - 1), width: width - 150)
            y += 18
        }
        y += 10
        y += text(String(localized: "Guárdalo fuera de tus dispositivos. Con tu Telegram y este código puedes recuperar todo."),
                  font: .systemFont(ofSize: 11), color: Self.ink, at: CGPoint(x: Self.margin, y: y), width: width)
        y += 16

        // Code box with the groups and the QR.
        let qrSide: CGFloat = qr == nil ? 0 : 150
        let box = CGRect(x: Self.margin, y: y, width: width, height: max(qrSide + 32, 150))
        let path = UIBezierPath(roundedRect: box, cornerRadius: 14)
        Self.sunken.setFill()
        path.fill()
        Self.line.setStroke()
        path.lineWidth = 1
        path.stroke()
        let groups = RecoveryCodes.groups(code)
        let font = UIFont.monospacedSystemFont(ofSize: 17, weight: .semibold)
        let codeWidth = box.width - qrSide - 48
        for (index, group) in groups.enumerated() {
            let row = CGFloat(index / 3)
            let column = CGFloat(index % 3)
            let cellWidth = codeWidth / 3
            text(group, font: font, color: Self.ink,
                 at: CGPoint(x: box.minX + 16 + column * cellWidth, y: box.minY + 22 + row * 36), width: cellWidth)
        }
        if let qr {
            drawQR(qr, in: CGRect(x: box.maxX - qrSide - 16, y: box.minY + 16, width: qrSide, height: qrSide))
        }
        y = box.maxY + 24

        // How to use it, warning, footer.
        y += text(String(localized: """
        Para usarlo: abre Bento en un dispositivo nuevo, elige «Ya uso Bento en otro dispositivo» › «No tengo el otro \
        dispositivo», inicia sesión en Telegram y escribe este código o escanea el QR.
        """), font: .systemFont(ofSize: 11), color: Self.ink, at: CGPoint(x: Self.margin, y: y), width: width)
        y += 14
        let warning = NSMutableAttributedString(
            string: String(localized: "Importante:") + " ",
            attributes: [.font: UIFont.systemFont(ofSize: 11, weight: .bold), .foregroundColor: Self.shu]
        )
        warning.append(NSAttributedString(
            string: String(localized: """
            cualquier persona con acceso a tu Telegram y a este código puede abrir tu nube. No lo compartas ni lo \
            guardes junto a tu teléfono.
            """),
            attributes: [.font: UIFont.systemFont(ofSize: 11), .foregroundColor: Self.ink]
        ))
        let warningHeight = warning.boundingRect(with: CGSize(width: width, height: .greatestFiniteMagnitude),
                                                 options: .usesLineFragmentOrigin, context: nil).height
        warning.draw(with: CGRect(x: Self.margin, y: y, width: width, height: ceil(warningHeight)),
                     options: .usesLineFragmentOrigin, context: nil)

        let footer = String(localized: "\("Bento") no guarda copias de este código. Si generas uno nuevo, este dejará de funcionar.")
        text(footer, font: .systemFont(ofSize: 9), color: Self.muted,
             at: CGPoint(x: Self.margin, y: Self.page.height - Self.margin - 14), width: width)
    }

    /// Draws `string` wrapped to `width`; returns its height.
    @discardableResult
    private func text(_ string: String, font: UIFont, color: UIColor, at origin: CGPoint, width: CGFloat) -> CGFloat {
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color]
        let bounds = (string as NSString).boundingRect(
            with: CGSize(width: width, height: .greatestFiniteMagnitude),
            options: .usesLineFragmentOrigin, attributes: attributes, context: nil
        )
        let height = ceil(bounds.height)
        (string as NSString).draw(with: CGRect(x: origin.x, y: origin.y, width: width, height: height),
                                  options: .usesLineFragmentOrigin, attributes: attributes, context: nil)
        return height
    }

    /// Bento's mark: the lacquered box with its four compartments.
    private func drawMark(in rect: CGRect) {
        let box = UIBezierPath(roundedRect: rect, cornerRadius: rect.width * 0.24)
        Self.ink.setFill()
        box.fill()
        let inset = rect.width * 0.2
        let gap = rect.width * 0.08
        let cell = (rect.width - inset * 2 - gap) / 2
        UIColor.white.setFill()
        for row in 0..<2 {
            for column in 0..<2 {
                let origin = CGPoint(x: rect.minX + inset + CGFloat(column) * (cell + gap),
                                     y: rect.minY + inset + CGFloat(row) * (cell + gap))
                let fill = row == 0 && column == 1 ? Self.shu : UIColor.white
                fill.setFill()
                UIBezierPath(roundedRect: CGRect(origin: origin, size: CGSize(width: cell, height: cell)),
                             cornerRadius: cell * 0.2).fill()
            }
        }
    }

    private func drawQR(_ matrix: QrMatrix, in rect: CGRect) {
        let quiet = 2
        let modules = matrix.size + quiet * 2
        let unit = rect.width / CGFloat(modules)
        UIColor.white.setFill()
        UIBezierPath(rect: rect).fill()
        Self.ink.setFill()
        let side = matrix.logoModules
        let logoStart = (matrix.size - side) / 2
        let hasLogo = side > 0 && side < matrix.size
        func inLogo(_ x: Int, _ y: Int) -> Bool {
            hasLogo && (logoStart..<logoStart + side).contains(x) && (logoStart..<logoStart + side).contains(y)
        }
        for (y, row) in matrix.rows.enumerated() {
            for (x, character) in row.enumerated() where (character == "1" || character == "#") && !inLogo(x, y) {
                UIBezierPath(rect: CGRect(x: rect.minX + CGFloat(x + quiet) * unit,
                                          y: rect.minY + CGFloat(y + quiet) * unit,
                                          width: unit + 0.2, height: unit + 0.2)).fill()
            }
        }
        if hasLogo {
            let inset = unit
            drawMark(in: CGRect(x: rect.minX + CGFloat(logoStart + quiet) * unit + inset,
                                y: rect.minY + CGFloat(logoStart + quiet) * unit + inset,
                                width: CGFloat(side) * unit - inset * 2, height: CGFloat(side) * unit - inset * 2))
        }
    }
}

/// The PDF for `fileExporter`.
struct RecoveryKitPDF: FileDocument {
    static var readableContentTypes: [UTType] { [.pdf] }

    let data: Data

    init(data: Data) {
        self.data = data
    }

    init(configuration: ReadConfiguration) throws {
        data = configuration.file.regularFileContents ?? Data()
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

/// The system print panel with the kit; `false` when this device cannot print.
@MainActor
enum RecoveryKitPrint {
    static func print(_ document: RecoveryKitDocument) -> Bool {
        guard UIPrintInteractionController.isPrintingAvailable else { return false }
        let controller = UIPrintInteractionController.shared
        let info = UIPrintInfo.printInfo()
        info.jobName = String(localized: "Kit de recuperación de Bento")
        info.outputType = .grayscale
        controller.printInfo = info
        controller.printingItem = document.pdfData()
        _ = controller.present(animated: true, completionHandler: nil)
        return true
    }
}
