import BentoAPI
import BentoDesign
import SwiftUI

/// Comments people see: a comment its author deleted disappears; one an organizer removed leaves a trace.
func visibleComments(_ social: SpaceSocialResponse) -> [SpaceCommentResponse] {
    social.comments.filter { !$0.deleted || $0.deletedByUserId != $0.authorUserId }
}

@MainActor
@Observable
final class SpaceSocialModel {
    let spaceID: String
    let assetID: String
    private(set) var social: SpaceSocialResponse?
    private(set) var failed = false
    var sending = false

    init(spaceID: String, assetID: String) {
        self.spaceID = spaceID
        self.assetID = assetID
    }

    func load(_ services: CollectionsServices) async {
        do {
            social = try await services.api.assetSocial(spaceId: spaceID, assetId: assetID)
            failed = false
        } catch is CancellationError {
        } catch {
            failed = social == nil
        }
    }

    /// Optimistic like: the count moves at once and goes back if the engine refuses.
    func toggleLike(_ services: CollectionsServices) async -> SpaceProblem? {
        guard var current = social else { return nil }
        let liked = !current.likes.likedByMe
        current.likes.likedByMe = liked
        current.likes.count += liked ? 1 : -1
        let before = social
        social = current
        switch await trySpace({
            try await services.api.setLike(spaceId: self.spaceID, assetId: self.assetID,
                                           body: SpaceLikeRequest(liked: liked))
        }) {
        case let .success(next):
            social = next
            return nil
        case let .failure(problem):
            social = before
            return problem
        }
    }

    func apply(_ result: Result<SpaceSocialResponse, SpaceProblem>) -> SpaceProblem? {
        switch result {
        case let .success(next):
            social = next
            return nil
        case let .failure(problem): return problem
        }
    }
}

/// The text of a refused like or comment.
func socialProblemText(_ problem: SpaceProblem, space: String) -> String {
    problem.code == "space_social_limit"
        ? String(localized: "Llegaste al límite de hoy en este espacio. Inténtalo mañana.")
        : problem.text(space: space)
}

/// Like and comments of an item in a shared space, as two pills over the viewer.
struct SpaceSocialBar: View {
    let spaceID: String
    let assetID: String
    let spaceName: String
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var model: SpaceSocialModel
    @State private var showsComments = false

    init(spaceID: String, assetID: String, spaceName: String) {
        self.spaceID = spaceID
        self.assetID = assetID
        self.spaceName = spaceName
        _model = State(initialValue: SpaceSocialModel(spaceID: spaceID, assetID: assetID))
    }

    var body: some View {
        HStack(spacing: BentoSpacing.s2) {
            let likes = model.social?.likes
            Button {
                guard let services else { return }
                Task {
                    if let problem = await model.toggleLike(services) {
                        snackbar.show(socialProblemText(problem, space: spaceName), tone: .danger)
                    }
                }
            } label: {
                Label {
                    Text(verbatim: likes.map { CollectionsFormat.count($0.count) } ?? "–").monospacedDigit()
                        .contentTransition(.numericText())
                } icon: {
                    (likes?.likedByMe == true ? CollectionsSymbol.liked : CollectionsSymbol.like).image
                        .symbolEffect(.bounce, value: likes?.likedByMe == true)
                }
            }
            .accessibilityLabel(Text(likes?.likedByMe == true ? "Ya no me gusta" : "Me gusta"))
            .accessibilityValue(Text(verbatim: String(localized: "\(likes?.count ?? 0) me gusta")))
            Button { showsComments = true } label: {
                Label {
                    Text(verbatim: model.social.map { CollectionsFormat.count(visibleComments($0).count) } ?? "–")
                        .monospacedDigit()
                } icon: { CollectionsSymbol.comment.image }
            }
            .accessibilityLabel(Text("Comentarios"))
        }
        .buttonStyle(SocialPillStyle())
        .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: model.social?.likes.count)
        .bentoHaptic(.segmentTick, trigger: model.social?.likes.likedByMe)
        .task(id: assetID) {
            guard let services else { return }
            await model.load(services)
        }
        .sheet(isPresented: $showsComments) {
            SpaceCommentsSheet(model: model, spaceName: spaceName).environment(\.collections, services)
        }
    }
}

private struct SocialPillStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .bentoFont(.labelStrong)
            .foregroundStyle(.white)
            .padding(.horizontal, BentoSpacing.s3)
            .frame(minHeight: 40)
            .background(.ultraThinMaterial.opacity(0.9), in: Capsule())
            .environment(\.colorScheme, .dark)
            .scaleEffect(configuration.isPressed ? 0.94 : 1)
    }
}

/// The comments of an item: newest at the bottom, with a field to write; own comments can be edited or deleted.
struct SpaceCommentsSheet: View {
    let model: SpaceSocialModel
    let spaceName: String
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var text = ""
    @State private var editing: SpaceCommentResponse?
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: BentoSpacing.s3) {
                        if let social = model.social {
                            let comments = visibleComments(social)
                            if comments.isEmpty {
                                BentoEmptyState("Sin comentarios", message: "Sé la primera persona en comentar.",
                                                icon: .inbox, compact: true) {}
                            }
                            ForEach(comments) { comment in
                                bubble(comment, mine: comment.authorUserId == social.meUserId)
                                    .id(comment.id)
                                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                            }
                        } else if model.failed {
                            BentoErrorState("No se pudieron cargar los comentarios.") { reload() }
                        } else {
                            BentoLoadingState().frame(maxWidth: .infinity, minHeight: 160)
                        }
                    }
                    .padding(BentoSpacing.s4)
                    .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: model.social?.comments)
                }
                .onChange(of: model.social?.comments.count) {
                    if let last = model.social.map(visibleComments)?.last {
                        withAnimation(BentoMotion.layer.animation(reduceMotion: reduceMotion)) {
                            proxy.scrollTo(last.id, anchor: .bottom)
                        }
                    }
                }
            }
            .safeAreaInset(edge: .bottom) { composer }
            .background(BentoColor.surface)
            .navigationTitle("Comentarios")
            .navigationBarTitleDisplayMode(.inline)
        }
        .bentoSheetStyle()
    }

    private func bubble(_ comment: SpaceCommentResponse, mine: Bool) -> some View {
        VStack(alignment: mine ? .trailing : .leading, spacing: 2) {
            if comment.deleted {
                Text("Comentario eliminado").italic().bentoFont(.metadata).foregroundStyle(BentoColor.inkSubtle)
            } else {
                Text(verbatim: comment.text ?? "")
                    .bentoFont(.body)
                    .foregroundStyle(mine ? BentoColor.onAccent : BentoColor.ink)
                    .padding(.horizontal, BentoSpacing.s3)
                    .padding(.vertical, BentoSpacing.s2)
                    .background(mine ? BentoColor.accent : BentoColor.subtle,
                                in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .contextMenu {
                        if let text = comment.text {
                            Button("Copiar", systemImage: "doc.on.doc") { UIPasteboard.general.string = text }
                        }
                        if comment.canEdit {
                            Button("Editar", systemImage: "pencil") {
                                editing = comment
                                text = comment.text ?? ""
                                focused = true
                            }
                        }
                        if comment.canDelete {
                            Button("Eliminar", systemImage: "trash", role: .destructive) { delete(comment) }
                        }
                    }
            }
            HStack(spacing: BentoSpacing.s1) {
                if let date = CollectionsFormat.date(comment.createdAt) {
                    Text(date, format: .relative(presentation: .named))
                }
                if comment.edited { Text("· editado") }
                if comment.pending { Image(systemName: "clock").accessibilityLabel(Text("Enviando")) }
            }
            .bentoFont(.caption)
            .foregroundStyle(BentoColor.inkSubtle)
        }
        .frame(maxWidth: .infinity, alignment: mine ? .trailing : .leading)
        .accessibilityElement(children: .combine)
    }

    private var composer: some View {
        VStack(spacing: 0) {
            if editing != nil {
                HStack {
                    Text("Editando comentario").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                    Spacer()
                    Button("Cancelar") {
                        editing = nil
                        text = ""
                    }
                    .bentoFont(.metadata)
                }
                .padding(.horizontal, BentoSpacing.s4)
                .padding(.top, BentoSpacing.s2)
            }
            HStack(alignment: .bottom, spacing: BentoSpacing.s2) {
                TextField("Escribe un comentario", text: $text, axis: .vertical)
                    .lineLimit(1...5)
                    .focused($focused)
                    .padding(.horizontal, BentoSpacing.s3)
                    .padding(.vertical, BentoSpacing.s2)
                    .background(BentoColor.subtle, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                Button(action: send) {
                    CollectionsSymbol.send.image
                        .font(.body.weight(.semibold))
                        .foregroundStyle(BentoColor.onAccent)
                        .frame(width: 40, height: 40)
                        .background(BentoColor.accent, in: Circle())
                }
                .accessibilityLabel(Text("Enviar"))
                .bentoDisabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.sending)
            }
            .padding(BentoSpacing.s3)
        }
        .background(.bar)
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services) }
    }

    private func send() {
        guard let services else { return }
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        model.sending = true
        let body = SpaceCommentRequest(text: clean)
        let edited = editing
        Task {
            let spaceID = model.spaceID
            let assetID = model.assetID
            let result = await trySpace { () async throws -> SpaceSocialResponse in
                if let edited {
                    return try await services.api.editComment(spaceId: spaceID, commentId: edited.id, body: body)
                }
                return try await services.api.addComment(spaceId: spaceID, assetId: assetID, body: body)
            }
            if let problem = model.apply(result) {
                snackbar.show(socialProblemText(problem, space: spaceName), tone: .danger)
            } else {
                text = ""
                editing = nil
            }
            model.sending = false
        }
    }

    private func delete(_ comment: SpaceCommentResponse) {
        guard let services else { return }
        Task {
            let spaceID = model.spaceID
            let result = await trySpace {
                try await services.api.deleteComment(spaceId: spaceID, commentId: comment.id)
            }
            if let problem = model.apply(result) {
                snackbar.show(socialProblemText(problem, space: spaceName), tone: .danger)
            }
        }
    }
}
