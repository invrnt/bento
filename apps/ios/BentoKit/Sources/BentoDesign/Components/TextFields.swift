import SwiftUI
import UIKit

/// Text field with a label that is always present (visible unless `hideLabel`, which keeps it for VoiceOver only),
/// an optional hint and error. The border turns `focus` (2 pt) while editing and `danger` with an error. `isSecure`
/// masks the value and adds a show/hide toggle that keeps the keyboard up. `error` is an already localized string so
/// VoiceOver can announce it the moment it appears. `autofocus` raises the keyboard once the field appears.
public struct BentoTextField: View {
    let label: LocalizedStringKey
    @Binding var text: String
    let prompt: LocalizedStringKey?
    let hint: LocalizedStringKey?
    let error: String?
    let icon: BentoIcon?
    let isSecure: Bool
    let hideLabel: Bool
    let contentType: UITextContentType?
    let keyboard: UIKeyboardType
    let submitLabel: SubmitLabel
    let autofocus: Bool
    let onSubmit: (() -> Void)?

    @State private var revealed = false
    @FocusState private var focus: Field?
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    enum Field: Hashable { case plain, secure }

    public init(
        _ label: LocalizedStringKey,
        text: Binding<String>,
        prompt: LocalizedStringKey? = nil,
        hint: LocalizedStringKey? = nil,
        error: String? = nil,
        icon: BentoIcon? = nil,
        isSecure: Bool = false,
        hideLabel: Bool = false,
        contentType: UITextContentType? = nil,
        keyboard: UIKeyboardType = .default,
        submitLabel: SubmitLabel = .done,
        autofocus: Bool = false,
        onSubmit: (() -> Void)? = nil
    ) {
        self.label = label
        _text = text
        self.prompt = prompt
        self.hint = hint
        self.error = error
        self.icon = icon
        self.isSecure = isSecure
        self.hideLabel = hideLabel
        self.contentType = contentType
        self.keyboard = keyboard
        self.submitLabel = submitLabel
        self.autofocus = autofocus
        self.onSubmit = onSubmit
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !hideLabel {
                Text(label)
                    .bentoFont(.label)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityHidden(true)
            }
            HStack(spacing: 10) {
                if let icon { BentoSymbol(icon).foregroundStyle(BentoColor.inkSubtle) }
                field
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.ink)
                    .tint(BentoColor.accent)
                    .textContentType(contentType)
                    .keyboardType(keyboard)
                    .submitLabel(submitLabel)
                    .onSubmit { onSubmit?() }
                    .padding(.vertical, 13)
                    .frame(maxWidth: .infinity)
                    .accessibilityLabel(Text(label))
                    .accessibilityHint(hint.map { Text($0) } ?? Text(verbatim: ""))
                    .accessibilityValue(error.map { Text(verbatim: $0) } ?? Text(verbatim: ""))
                if isSecure { revealButton }
                if !text.isEmpty, !isSecure, focus != nil { clearButton }
            }
            .padding(.leading, icon == nil ? 14 : 12)
            .padding(.trailing, isSecure || (!text.isEmpty && focus != nil) ? 2 : 14)
            .frame(minHeight: 48)
            .background(BentoColor.raised, in: BentoShape.control)
            .overlay { BentoShape.control.strokeBorder(borderColor, lineWidth: focus != nil ? 2 : 1) }
            .bentoShadow(.xs, in: BentoShape.control)
            .contentShape(BentoShape.control)
            .onTapGesture { focus = isSecure && !revealed ? .secure : .plain }
            message
        }
        .opacity(isEnabled ? 1 : 0.45)
        .animation(BentoMotion.color.animation(reduceMotion: reduceMotion), value: focus)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: error)
        .onChange(of: error) { _, newValue in
            if let newValue { AccessibilityNotification.Announcement(newValue).post() }
        }
        .task {
            guard autofocus else { return }
            // Wait for the presenting transition; focusing during it drops the keyboard on some systems.
            try? await Task.sleep(for: .milliseconds(350))
            focus = isSecure && !revealed ? .secure : .plain
        }
    }

    @ViewBuilder
    private var field: some View {
        let promptText = prompt.map { Text($0).foregroundStyle(BentoColor.inkSubtle) }
        if isSecure && !revealed {
            SecureField(text: $text, prompt: promptText) { Text(label) }
                .focused($focus, equals: .secure)
        } else {
            TextField(text: $text, prompt: promptText) { Text(label) }
                .focused($focus, equals: .plain)
                .autocorrectionDisabled(isSecure)
                .textInputAutocapitalization(isSecure ? .never : nil)
        }
    }

    private var revealButton: some View {
        BentoIconButton(
            revealed ? .eyeOff : .eye,
            labelText: revealed ? Text("Ocultar contraseña", bundle: .module)
                : Text("Mostrar contraseña", bundle: .module),
            dense: true
        ) {
            let wasFocused = focus != nil
            revealed.toggle()
            if wasFocused { focus = revealed ? .plain : .secure }
        }
    }

    private var clearButton: some View {
        Button { text = "" } label: {
            Image(systemName: "xmark.circle.fill")
                .font(.system(size: 16))
                .foregroundStyle(BentoColor.inkSubtle)
                .bentoTouchTarget()
        }
        .buttonStyle(BentoPressStyle())
        .accessibilityLabel(Text("Borrar el texto", bundle: .module))
        .transition(.opacity)
    }

    @ViewBuilder
    private var message: some View {
        if let error {
            HStack(alignment: .top, spacing: 6) {
                BentoSymbol(.error, size: .dense).padding(.top, 1)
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

    private var borderColor: Color {
        if error != nil { return BentoColor.danger }
        if focus != nil { return BentoColor.focus }
        return BentoColor.line
    }
}

#Preview("Text fields") {
    TextFieldsPreview()
}

private struct TextFieldsPreview: View {
    @State private var name = "Viajes"
    @State private var password = ""
    @State private var code = "ABCD"

    var body: some View {
        VStack(spacing: 20) {
            BentoTextField("Nombre de la carpeta", text: $name, hint: "Puedes cambiarlo después.")
            BentoTextField("Contraseña", text: $password, prompt: "Al menos 8 caracteres", isSecure: true,
                           contentType: .password)
            BentoTextField("Código", text: $code, error: "El código no es válido. Revísalo e inténtalo otra vez.",
                           icon: .key)
            BentoTextField("Buscar", text: $name, prompt: "Buscar en Bento", icon: .search, hideLabel: true)
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.surface)
    }
}
