import BentoAPI
import BentoDesign
import SwiftUI

/// A QR matrix from the engine (`rows` of "0"/"1") drawn as crisp modules with a 4-module quiet zone, always dark on
/// white whatever the theme (inverted codes are not read by every camera). When the engine reserves a centre square
/// (`logo_modules`, error correction H) the Bento mark is drawn there, like the web's `QrCode`. It settles in when a
/// new code arrives. Screens that show it are sensitive (`bentoSensitive()`).
struct PairingQRCodeView: View {
    let matrix: QrMatrix
    let label: LocalizedStringKey
    @State private var shown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let shape = BentoShape.sheet
        Canvas { context, canvas in
            let quiet = 4
            let size = max(matrix.size, 1)
            let cell = min(canvas.width, canvas.height) / CGFloat(size + quiet * 2)
            let logo = logoSquare
            var path = Path()
            for (y, row) in matrix.rows.prefix(size).enumerated() {
                for (x, module) in row.prefix(size).enumerated() where module == "1" || module == "#" {
                    if let logo, logo.contains(CGPoint(x: x, y: y)) { continue }
                    path.addRect(CGRect(x: CGFloat(x + quiet) * cell, y: CGFloat(y + quiet) * cell,
                                        width: cell + 0.35, height: cell + 0.35))
                }
            }
            context.fill(path, with: .color(.black))
            if let logo {
                let inset: CGFloat = 1
                let rect = CGRect(x: (logo.minX + CGFloat(quiet) + inset) * cell,
                                  y: (logo.minY + CGFloat(quiet) + inset) * cell,
                                  width: (logo.width - inset * 2) * cell, height: (logo.height - inset * 2) * cell)
                if let mark = context.resolveSymbol(id: 0) { context.draw(mark, in: rect) }
            }
        } symbols: {
            BrandMark(size: 64).environment(\.colorScheme, .light).tag(0)
        }
        .aspectRatio(1, contentMode: .fit)
        .padding(BentoSpacing.s2)
        .background(Color.white, in: shape)
        .overlay { shape.strokeBorder(BentoColor.line, lineWidth: 1) }
        .bentoShadow(.sm, in: shape, fill: .white)
        .frame(maxWidth: 320)
        .scaleEffect(shown || reduceMotion ? 1 : 0.94)
        .opacity(shown ? 1 : 0)
        .onAppear { withBentoAnimation(.settle) { shown = true } }
        .accessibilityElement()
        .accessibilityLabel(Text(label))
        .accessibilityAddTraits(.isImage)
    }

    /// The centre square reserved for the mark, in modules, or `nil` for a plain code.
    private var logoSquare: CGRect? {
        let side = matrix.logoModules
        guard side > 0, side < matrix.size else { return nil }
        let start = CGFloat(matrix.size - side) / 2
        return CGRect(x: start, y: start, width: CGFloat(side), height: CGFloat(side))
    }
}

/// The four short-authentication emojis both devices must show. VoiceOver reads one sentence with every emoji in
/// order (the system speaks their names). The tiles drop in one after another.
struct SasEmojiRow: View {
    let emojis: [String]
    @State private var shown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .largeTitle) private var tile: CGFloat = 64

    var body: some View {
        HStack(spacing: 10) {
            ForEach(Array(emojis.enumerated()), id: \.offset) { index, emoji in
                Text(verbatim: emoji)
                    .font(.system(size: min(tile, 88) * 0.5))
                    .frame(width: min(tile, 88), height: min(tile, 88))
                    .background(BentoColor.subtle, in: BentoShape.sheet)
                    .overlay { BentoShape.sheet.strokeBorder(BentoColor.line, lineWidth: 1) }
                    .bentoShadow(.xs, in: BentoShape.sheet, fill: BentoColor.subtle)
                    .scaleEffect(shown || reduceMotion ? 1 : 0.6)
                    .opacity(shown ? 1 : 0)
                    .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion)
                        .delay(reduceMotion ? 0 : Double(index) * 0.07), value: shown)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, BentoSpacing.s2)
        .onAppear { shown = true }
        .accessibilityElement()
        .accessibilityLabel(Text("Emojis de verificación: \(emojis.joined(separator: " "))"))
        .accessibilityAddTraits(.isImage)
        .accessibilityIdentifier("pairing-sas")
    }
}

/// The two-digit number a new device shows, big, for the person to type on their other device.
struct PairingNumberTile: View {
    let number: Int

    var body: some View {
        Text(verbatim: String(number))
            .font(BentoFont.fixed(.monoLarge, pointSize: 52).weight(.semibold))
            .monospacedDigit()
            .foregroundStyle(BentoColor.ink)
            .frame(minWidth: 128, minHeight: 96)
            .padding(.horizontal, BentoSpacing.s4)
            .background(BentoColor.subtle, in: BentoShape.sheet)
            .overlay { BentoShape.sheet.strokeBorder(BentoColor.line, lineWidth: 1) }
            .frame(maxWidth: .infinity)
            .contentTransition(.numericText())
            .accessibilityElement()
            .accessibilityLabel(Text("Número para confirmar: \(String(number))"))
            .accessibilityIdentifier("pairing-number")
    }
}

/// The new device's number, typed: guessing it blind works once in ninety, where picking among a few would not.
/// Digits only, two at most.
struct PairingNumberEntry: View {
    @Binding var text: String
    var onSubmit: () -> Void
    @FocusState private var focused: Bool

    var body: some View {
        TextField(text: Binding(get: { text }, set: { text = String($0.filter(\.isNumber).prefix(2)) })) {
            Text("Número de dos cifras")
        }
        .focused($focused)
        .keyboardType(.numberPad)
        .textContentType(.oneTimeCode)
        .multilineTextAlignment(.center)
        .font(BentoFont.fixed(.monoLarge, pointSize: 52).weight(.semibold))
        .monospacedDigit()
        .foregroundStyle(BentoColor.ink)
        .tint(BentoColor.accent)
        .frame(width: 128, height: 96)
        .background(BentoColor.subtle, in: BentoShape.sheet)
        .overlay {
            BentoShape.sheet.strokeBorder(focused ? BentoColor.focus : BentoColor.line, lineWidth: focused ? 2 : 1)
        }
        .frame(maxWidth: .infinity)
        .onSubmit { if text.count == 2 { onSubmit() } }
        .accessibilityIdentifier("pairing-number-entry")
        .task {
            try? await Task.sleep(for: .milliseconds(350))
            focused = true
        }
    }
}

/// A polite live status line with a small ring ("Esperando la confirmación…").
struct SetupStatusLine: View {
    let text: LocalizedStringKey
    var centered = true

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoProgressRing(progress: nil, size: 18, lineWidth: 2, tint: BentoColor.accent)
            Text(text).bentoFont(.label).foregroundStyle(BentoColor.inkMuted)
        }
        .frame(maxWidth: .infinity, alignment: centered ? .center : .leading)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.updatesFrequently)
    }
}

/// What a Sync-channel guest shows next to the emojis: the cloud's creation date and the host's device count.
struct VaultSummaryCard: View {
    let vault: PairingVaultResponse?

    var body: some View {
        if let vault {
            VStack(alignment: .leading, spacing: 6) {
                Label {
                    Text("Nube a la que se unirá este teléfono").bentoFont(.labelStrong).foregroundStyle(BentoColor.ink)
                } icon: {
                    Image(systemName: "icloud").foregroundStyle(BentoColor.accentInk)
                }
                if let created = TrustDates.long(vault.createdAt) {
                    Text("Creada el \(created)").bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
                if let count = vault.devicesCount {
                    Text("\(count) dispositivos, según el otro dispositivo")
                        .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(BentoSpacing.s4)
            .background(BentoColor.subtle, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
            .accessibilityElement(children: .combine)
        }
    }
}

#Preview("Pairing visuals") {
    ScrollView {
        VStack(spacing: 24) {
            PairingQRCodeView(matrix: .previewMatrix, label: "Código QR para añadir un dispositivo")
            SasEmojiRow(emojis: ["🐶", "🔑", "🌵", "🎈"])
            PairingNumberTile(number: 47)
            SetupStatusLine(text: "Esperando la confirmación…")
            VaultSummaryCard(vault: PairingVaultResponse(createdAt: "2026-11-24T10:00:00Z", devicesCount: 3))
        }
        .padding()
    }
    .background(BentoColor.surface)
}

extension QrMatrix {
    /// A stand-in code for previews (finder patterns and noise, not a readable QR).
    static var previewMatrix: QrMatrix {
        let size = 29
        var rows: [String] = []
        for y in 0..<size {
            var row = ""
            for x in 0..<size {
                let finder = [(0, 0), (size - 7, 0), (0, size - 7)].contains { ox, oy in
                    let dx = x - ox, dy = y - oy
                    guard (0..<7).contains(dx), (0..<7).contains(dy) else { return false }
                    return dx == 0 || dy == 0 || dx == 6 || dy == 6 || ((2...4).contains(dx) && (2...4).contains(dy))
                }
                row.append(finder || (x * 7 + y * 13 + x * y) % 5 < 2 ? "1" : "0")
            }
            rows.append(row)
        }
        return QrMatrix(logoModules: 7, rows: rows, size: size)
    }
}
