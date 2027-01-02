import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

extension PeopleSuggestionResponse {
    var isPet: Bool { kind != "person" }
}

/// The question on screen and its place among the ones of this visit ("2 de 5").
struct PeopleQuestion: Equatable {
    let suggestion: PeopleSuggestionResponse
    let position: Int
    let total: Int
}

/// "¿Es Luna?" (docs/design/pets.md "Questions"): one question at a time. An answer moves on at once and is taken back
/// if it could not be saved. What was answered or skipped is not asked again until the screen is opened again.
@MainActor
@Observable
final class PeopleQuestionsModel {
    private var suggestions: [PeopleSuggestionResponse] = []
    private var done: Set<String> = []

    var question: PeopleQuestion? {
        let pending = suggestions.filter { !done.contains($0.id) }
        guard let next = pending.first else { return nil }
        return PeopleQuestion(suggestion: next, position: done.count + 1, total: done.count + pending.count)
    }

    /// Without an answer from the engine nothing new is shown, and nothing is said.
    func load(_ api: BentoEndpoints) async {
        guard let response = try? await api.peopleSuggestions() else { return }
        let found = response.items.filter { !$0.candidates.isEmpty }
        // The one on screen stays: a question must not change under the finger.
        let known = suggestions.compactMap { old in found.first { $0.id == old.id } }
        let knownIDs = Set(known.map(\.id))
        withBentoAnimation(.layer) { suggestions = known + found.filter { !knownIDs.contains($0.id) } }
    }

    /// "Sí, es {nombre}" with `same`, "No" or "Ninguna" without.
    func answer(_ suggestion: PeopleSuggestionResponse, same: PersonResponse?, services: CollectionsServices,
                snackbar: BentoSnackbarCenter) {
        guard !done.contains(suggestion.id) else { return }
        later(suggestion)
        let different = same == nil ? suggestion.candidates.map(\.id) : []
        let people = same.map { [$0.id] } ?? different
        Task {
            do {
                let body = PeopleSuggestionAnswerRequest(different: different, faces: suggestion.faces, same: same?.id)
                try await services.api.answerPeopleSuggestion(body: body)
                services.invalidations.invalidate(.people, .timeline)
                snackbar.dismiss()
                snackbar.showUndo(Self.answered(suggestion, same: same)) {
                    self.undo(suggestion, people: people, services: services, snackbar: snackbar)
                }
            } catch {
                putBack(suggestion)
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    /// "Ahora no": until the screen is opened again.
    func later(_ suggestion: PeopleSuggestionResponse) {
        withBentoAnimation(.layer) { _ = done.insert(suggestion.id) }
    }

    private func undo(_ suggestion: PeopleSuggestionResponse, people: [String], services: CollectionsServices,
                      snackbar: BentoSnackbarCenter) {
        Task {
            do {
                let body = PeopleSuggestionUndoRequest(faces: suggestion.faces, people: people)
                try await services.api.undoPeopleSuggestion(body: body)
                putBack(suggestion)
                services.invalidations.invalidate(.people, .timeline)
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    private func putBack(_ suggestion: PeopleSuggestionResponse) {
        withBentoAnimation(.layer) {
            done.remove(suggestion.id)
            suggestions = [suggestion] + suggestions.filter { $0.id != suggestion.id }
        }
    }

    private static func answered(_ suggestion: PeopleSuggestionResponse, same: PersonResponse?) -> String {
        if let same { return String(localized: "Listo, es \(same.displayName)") }
        let names = suggestion.candidates.map(\.displayName)
        if names.count > 1 { return String(localized: "Listo, no es \(names[0]) ni \(names[1])") }
        return String(localized: "Listo, no es \(names.first ?? "")")
    }
}

/// The question card: a few crops, who it may be, and a way to leave it for later.
struct PeopleQuestionCard: View {
    let question: PeopleQuestion
    /// Who it is, or nil for "No" and "Ninguna".
    let onAnswer: (PersonResponse?) -> Void
    let onLater: () -> Void

    private var suggestion: PeopleSuggestionResponse { question.suggestion }
    private var only: PersonResponse? { suggestion.candidates.count == 1 ? suggestion.candidates.first : nil }

    var body: some View {
        BentoCard {
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                header
                ViewThatFits(in: .horizontal) {
                    samples(size: 72)
                    samples(size: 56)
                }
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: BentoSpacing.s2) { buttons }
                    VStack(alignment: .leading, spacing: BentoSpacing.s2) { buttons }
                }
            }
            .id(suggestion.id)
            .transition(.opacity)
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: BentoSpacing.s3) {
            VStack(alignment: .leading, spacing: 2) {
                Group {
                    if let only { Text("¿Es \(only.displayName)?") } else { Text("¿Quién es?") }
                }
                .bentoFont(.sectionTitle)
                .foregroundStyle(BentoColor.ink)
                .accessibilityAddTraits(.isHeader)
                Text("\(suggestion.photoCount) fotos").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            Spacer(minLength: 0)
            if question.total > 1 {
                Text("\(question.position) de \(question.total)")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .accessibilityLabel(Text("Pregunta \(question.position) de \(question.total)"))
            }
        }
    }

    /// Up to four crops of the group, decorative.
    private func samples(size: CGFloat) -> some View {
        HStack(spacing: BentoSpacing.s2) {
            ForEach(Array(suggestion.samples.prefix(4).enumerated()), id: \.offset) { _, sample in
                FaceAvatar(box: sample, size: size, pet: suggestion.isPet)
            }
        }
    }

    // Names go in as arguments: a bare one would be looked up in the catalog ("Luna" is there as "Moon").
    @ViewBuilder
    private var buttons: some View {
        if let only {
            BentoButton("Sí, es \(only.displayName)", variant: .primary) { onAnswer(only) }
            BentoButton("No") { onAnswer(nil) }
                .accessibilityLabel(Text("No, no es \(only.displayName)"))
        } else {
            ForEach(suggestion.candidates) { candidate in
                BentoButton("\(candidate.displayName)") { onAnswer(candidate) }
            }
            BentoButton("Ninguna") { onAnswer(nil) }
        }
        BentoButton("Ahora no", variant: .ghost) { onLater() }
    }
}
