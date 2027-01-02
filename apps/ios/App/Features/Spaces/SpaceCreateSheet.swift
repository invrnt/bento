import BentoAPI
import BentoDesign
import SwiftUI

/// Where a create attempt is (Android's `SpaceCreateViewModel`): the same `creationId` goes with every retry, so a
/// lost answer never makes two spaces.
enum SpaceCreatePhase: Equatable {
    case editing
    case working
    /// No answer arrived: it may or may not exist. Retrying with the same id is safe.
    case uncertain
}

/// Whether a refused create can be edited and sent again (else the outcome is uncertain).
func isCreateRefusal(_ problem: SpaceProblem) -> Bool {
    let refusals: Set<String> = [SpaceProblem.limit, SpaceProblem.vault, SpaceProblem.invalid, SpaceProblem.notFound,
                                 SpaceError.disabled, "telegram_not_authorized", "telegram_not_configured"]
    return refusals.contains(problem.code)
}

/// "Un espacio para compartir": name (1–40) and color, with a live preview of its tile.
struct SpaceCreateSheet: View {
    let onDone: (SpaceResponse?) -> Void
    @Environment(\.collections) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var name = ""
    @State private var color = SpaceColor.indigo
    @State private var phase = SpaceCreatePhase.editing
    @State private var creationID = UUID().uuidString.lowercased()
    @State private var error: String?
    @State private var showsNameError = false
    @State private var created = 0

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    HStack(spacing: BentoSpacing.s4) {
                        SpaceTile(name: name.isEmpty ? String(localized: "Familia") : name, color: color.rawValue,
                                  size: 56)
                            .animation(BentoMotion.pop.animation(reduceMotion: reduceMotion), value: color)
                        Text("Todos los que invites verán y podrán añadir fotos y archivos aquí. Tu espacio personal sigue siendo solo tuyo.")
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.inkMuted)
                    }
                    BentoTextField("Nombre", text: $name, prompt: "Familia",
                                   error: showsNameError && !isSpaceName(name)
                                       ? String(localized: "Escribe un nombre de 1 a 40 caracteres.") : nil,
                                   submitLabel: .done, autofocus: true, onSubmit: submit)
                    colorPicker
                    if phase == .working {
                        working
                    } else if let error {
                        BentoCallout(tone: phase == .uncertain ? .warning : .danger, message: LocalizedStringKey(error),
                                     icon: .warning) { EmptyView() }
                            .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                    }
                    BentoButton(phase == .uncertain ? "Reintentar" : "Crear espacio", variant: .primary,
                                size: .large, fullWidth: true, isLoading: phase == .working, action: submit)
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s4)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: phase)
            }
            .background(BentoColor.surface)
            .navigationTitle("Un espacio para compartir")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancelar") { onDone(nil) }
                }
            }
        }
        .bentoSheetStyle(detents: [.large])
        .interactiveDismissDisabled(phase == .working)
        .bentoHaptic(.confirm, trigger: created)
    }

    private var colorPicker: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            Text("Color").bentoFont(.label).foregroundStyle(BentoColor.inkMuted)
            HStack(spacing: BentoSpacing.s3) {
                ForEach(SpaceColor.allCases) { option in
                    Button {
                        withAnimation(BentoMotion.press.animation(reduceMotion: reduceMotion)) { color = option }
                    } label: {
                        Circle()
                            .fill(option.fill)
                            .frame(width: 40, height: 40)
                            .overlay {
                                if option == color {
                                    Image(systemName: "checkmark").font(.body.weight(.bold))
                                        .foregroundStyle(option.content)
                                        .transition(.scale.combined(with: .opacity))
                                }
                            }
                            .padding(3)
                            .overlay(Circle().strokeBorder(option == color ? option.fill : .clear, lineWidth: 2))
                            .bentoTouchTarget()
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(option.name))
                    .accessibilityAddTraits(option == color ? .isSelected : [])
                }
            }
            .bentoHaptic(.segmentTick, trigger: color)
        }
    }

    private var working: some View {
        HStack(alignment: .top, spacing: BentoSpacing.s3) {
            BentoLoader(size: 20)
            VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                Text(verbatim: String(localized: "Creando \(name.trimmingCharacters(in: .whitespaces))…"))
                    .bentoFont(.bodyStrong)
                Text("Suele tardar unos segundos. Puedes salir de esta pantalla: seguirá por su cuenta.")
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func submit() {
        guard phase != .working, let services else { return }
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSpaceName(clean) else {
            showsNameError = true
            return
        }
        error = nil
        phase = .working
        let request = SpaceCreateRequest(color: color.rawValue, creationId: creationID, name: clean)
        Task {
            switch await trySpace({ try await services.api.createSpace(body: request) }) {
            case let .success(space):
                created += 1
                await services.spaces.refresh()
                onDone(space)
            case let .failure(problem):
                if problem.code == SpaceProblem.notFound { creationID = UUID().uuidString.lowercased() }
                if isCreateRefusal(problem) {
                    phase = .editing
                    error = problem.code == SpaceProblem.limit
                        ? String(localized: "Ya llegaste al máximo de espacios compartidos, contando tus solicitudes.")
                        : problem.code == SpaceProblem.vault
                        ? String(localized: "Tu Bento todavía se está preparando. En un momento podrás crear un espacio.")
                        : problem.text(space: clean)
                } else {
                    phase = .uncertain
                    error = String(localized: "No llegó la confirmación de que \(clean) está listo. Reintenta cuando quieras: no se creará dos veces.")
                }
            }
        }
    }
}

#Preview {
    Color.clear.sheet(isPresented: .constant(true)) { SpaceCreateSheet { _ in } }
}
