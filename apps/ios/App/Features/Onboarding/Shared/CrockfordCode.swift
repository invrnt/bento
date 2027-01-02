import BentoDesign
import SwiftUI

/// Crockford Base32 codes as used for pairing (`XXXX-XXXX-XXXX`, 12 chars) and recovery (9 groups of 4, 36 chars).
/// Mirrors Android's `CrockfordCode` and the web `pairingCode.ts`: I and L read as 1, O as 0, U and separators drop.
enum CrockfordCode {
    static let alphabet = Set("0123456789ABCDEFGHJKMNPQRSTVWXYZ")
    static let pairingLength = 12
    static let recoveryLength = 36
    static let groupSize = 4

    /// One typed character as its canonical code character, or `nil` when it is not part of a code.
    static func canonical(_ character: Character) -> Character? {
        let upper = Character(character.uppercased())
        switch upper {
        case "I", "L": return "1"
        case "O": return "0"
        default: return alphabet.contains(upper) ? upper : nil
        }
    }

    static func normalize(_ input: String) -> String {
        String(input.compactMap(canonical))
    }

    /// Pulls the code out of `bento://join?v=1&c=…`, `https://…/join#v=1&c=…` or `c=…`; otherwise the input.
    static func extract(_ input: String) -> String {
        let raw = input.trimmingCharacters(in: .whitespacesAndNewlines)
        let lower = raw.lowercased()
        guard raw.contains("://") || lower.contains("c=") else { return raw }
        var value: Substring?
        if lower.hasPrefix("c=") {
            value = raw.dropFirst(2)
        } else {
            for separator in ["?c=", "#c=", "&c="] {
                if let range = lower.range(of: separator) {
                    let offset = lower.distance(from: lower.startIndex, to: range.upperBound)
                    value = raw.dropFirst(offset)
                    break
                }
            }
        }
        guard let value else { return raw }
        let code = value.prefix { !"&#".contains($0) && !$0.isWhitespace }
        guard !code.isEmpty else { return raw }
        return String(code).removingPercentEncoding ?? String(code)
    }

    /// Groups an already normalized code: `ABCD-EFGH-JK`.
    static func format(_ code: String, groupSize: Int = groupSize) -> String {
        groups(code, size: groupSize).joined(separator: "-")
    }

    static func groups(_ code: String, size: Int = groupSize) -> [String] {
        var result: [String] = []
        var current = ""
        for character in code {
            current.append(character)
            if current.count == size {
                result.append(current)
                current = ""
            }
        }
        if !current.isEmpty { result.append(current) }
        return result
    }

    /// Live input handling: accepts codes and pasted links, returns normalized characters capped at `length`.
    static func fromInput(_ input: String, length: Int) -> String {
        String(normalize(extract(input)).prefix(length))
    }
}

/// A Crockford code entry drawn as its groups (three per row, like the recovery kit), over a transparent system text
/// field that takes the typing, the paste menu and VoiceOver. Characters are normalized as they come (links and
/// dashes included), the group being typed is outlined, an error shakes the groups once, and `onComplete` runs when
/// the last character lands.
struct CrockfordCodeField: View {
    let label: LocalizedStringKey
    @Binding var code: String
    var length: Int = CrockfordCode.pairingLength
    var hint: LocalizedStringKey?
    var error: String?
    var autofocus = false
    var onComplete: ((String) -> Void)?

    @FocusState private var focused: Bool
    @State private var shake = 0
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .title2) private var cellHeight: CGFloat = 52

    private var groupCount: Int { (length + CrockfordCode.groupSize - 1) / CrockfordCode.groupSize }
    private var rows: [[Int]] {
        stride(from: 0, to: groupCount, by: 3).map { start in Array(start..<min(start + 3, groupCount)) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label)
                .bentoFont(.label)
                .foregroundStyle(BentoColor.ink)
                .accessibilityHidden(true)
            ZStack {
                grid
                    .modifier(CodeShakeEffect(shakes: CGFloat(shake)))
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                TextField(text: binding) { Text(label) }
                    .focused($focused)
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .keyboardType(.asciiCapable)
                    .submitLabel(.done)
                    .foregroundStyle(.clear)
                    .tint(.clear)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .contentShape(Rectangle())
                    .accessibilityLabel(Text(label))
                    .accessibilityValue(Text(verbatim: spokenValue))
                    .accessibilityHint(hint.map { Text($0) } ?? Text(verbatim: ""))
                    .onSubmit { if code.count == length { onComplete?(code) } }
            }
            .onTapGesture { focused = true }
            message
        }
        .opacity(isEnabled ? 1 : 0.45)
        .bentoAnimation(.state, value: error)
        .onChange(of: error) { _, newValue in
            guard let newValue else { return }
            BentoHaptics.perform(.reject)
            AccessibilityNotification.Announcement(newValue).post()
            if !reduceMotion { withAnimation(.linear(duration: 0.36)) { shake += 1 } }
        }
        .task {
            guard autofocus else { return }
            try? await Task.sleep(for: .milliseconds(350))
            focused = true
        }
    }

    private var binding: Binding<String> {
        Binding {
            code
        } set: { newValue in
            let normalized = CrockfordCode.fromInput(newValue, length: length)
            guard normalized != code else { return }
            let completed = normalized.count == length && code.count != length
            withBentoAnimation(.color) { code = normalized }
            if completed { onComplete?(normalized) }
        }
    }

    private var grid: some View {
        let groups = CrockfordCode.groups(code)
        let active = min(code.count / CrockfordCode.groupSize, groupCount - 1)
        return VStack(spacing: BentoSpacing.s2) {
            ForEach(rows, id: \.self) { row in
                HStack(spacing: BentoSpacing.s2) {
                    ForEach(row, id: \.self) { index in
                        cell(text: index < groups.count ? groups[index] : "", isActive: focused && index == active,
                             size: min(CrockfordCode.groupSize, length - index * CrockfordCode.groupSize))
                    }
                    if row.count < 3 && groupCount > 3 {
                        ForEach(0..<(3 - row.count), id: \.self) { _ in Color.clear.frame(maxWidth: .infinity) }
                    }
                }
            }
        }
    }

    private func cell(text: String, isActive: Bool, size: Int) -> some View {
        let shape = BentoShape.rounded(BentoRadius.md)
        let placeholder = String(repeating: "·", count: max(0, size - text.count))
        return HStack(spacing: 0) {
            Text(verbatim: text).foregroundStyle(BentoColor.ink)
            Text(verbatim: placeholder).foregroundStyle(BentoColor.inkSubtle.opacity(0.7))
        }
        .bentoFont(.monoLarge)
        .lineLimit(1)
        .minimumScaleFactor(0.6)
        .frame(maxWidth: .infinity, minHeight: cellHeight)
        .background(text.isEmpty ? BentoColor.subtle : BentoColor.raised, in: shape)
        .overlay {
            shape.strokeBorder(borderColor(isActive: isActive, filled: text.count == size),
                               lineWidth: isActive || error != nil ? 2 : 1)
        }
        .bentoAnimation(.color, value: isActive)
    }

    private func borderColor(isActive: Bool, filled: Bool) -> Color {
        if error != nil { return BentoColor.danger }
        if isActive { return BentoColor.focus }
        return filled ? BentoColor.lineStrong : BentoColor.line
    }

    @ViewBuilder
    private var message: some View {
        if let error {
            HStack(alignment: .top, spacing: 6) {
                Image(systemName: "exclamationmark.circle").font(.footnote)
                Text(verbatim: error).bentoFont(.metadata)
            }
            .foregroundStyle(BentoColor.dangerInk)
            .accessibilityHidden(true)
            .transition(.bentoSettle(reduceMotion: reduceMotion))
        } else if let hint {
            Text(hint)
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
                .accessibilityHidden(true)
        }
    }

    /// "ABCD, EFGH" spelled out, or how many characters are still missing.
    private var spokenValue: String {
        if code.isEmpty { return "" }
        let spelled = CrockfordCode.groups(code).map { $0.map(String.init).joined(separator: " ") }
            .joined(separator: ", ")
        let count = String(code.count)
        let total = String(length)
        return "\(spelled). " + String(localized: "\(count) de \(total) caracteres")
    }
}

/// A short horizontal shake (invalid code).
struct CodeShakeEffect: GeometryEffect {
    var shakes: CGFloat
    var animatableData: CGFloat {
        get { shakes }
        set { shakes = newValue }
    }

    func effectValue(size: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 7 * sin(shakes * .pi * 4), y: 0))
    }
}

#Preview("Code fields") {
    CodeFieldPreview()
}

private struct CodeFieldPreview: View {
    @State private var pairing = "AB12CD"
    @State private var recovery = "ABCD1234EFGH5678JKMN"

    var body: some View {
        VStack(spacing: 24) {
            CrockfordCodeField(label: "Código de emparejamiento", code: $pairing,
                               hint: "12 caracteres. También puedes pegar el enlace que te muestra el otro dispositivo.")
            CrockfordCodeField(label: "Código de recuperación", code: $recovery, length: 36,
                               error: "Revisa el código: algún carácter no es correcto.")
        }
        .padding()
        .background(BentoColor.surface)
    }
}
