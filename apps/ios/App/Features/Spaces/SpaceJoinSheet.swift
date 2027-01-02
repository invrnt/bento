import BentoAPI
import BentoDesign
import SwiftUI

/// How the join sheet opens: an empty field to paste into, a link (deep link, pasted), or a request under way.
enum SpaceJoinStart: Identifiable, Hashable {
    case paste
    case link(String)
    case join(SpaceJoinResponse)

    var id: String {
        switch self {
        case .paste: "paste"
        // The link carries a secret: it never becomes an identifier that could be logged.
        case .link: "link"
        case let .join(join): join.id
        }
    }
}

enum SpaceInviteLink {
    private static let pattern = #"(?:bento://invite/?\?|https://[^\s/#?]+/(?:en/)?invite/?#)v=1&d=[A-Za-z0-9_-]{16,8000}"#

    /// The first complete invitation link in a pasted message, or nil.
    static func find(in text: String) -> String? {
        guard let range = text.range(of: pattern, options: .regularExpression) else { return nil }
        return String(text[range])
    }

    /// Whether an opened URL is an invitation (custom scheme or the site's `/invite#` page).
    static func matches(_ url: URL) -> Bool {
        find(in: url.absoluteString) != nil
    }
}

private enum JoinStage: Equatable {
    case input
    case loading
    case preview(SpaceJoinPreviewResponse)
    case request(SpaceJoinResponse)
    case failed(String)
}

/// Joining a shared space from an invitation (Android's `SpaceJoinScreen`): preview, "Pedir entrar", waiting to be
/// let in with the safety emojis, and every way it can end.
struct SpaceJoinSheet: View {
    let start: SpaceJoinStart
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var stage = JoinStage.input
    @State private var pasted = ""
    @State private var pasteError: String?
    @State private var link: String?
    @State private var asking = false
    @State private var confirmsCancel = false
    @State private var cancelling = false
    @State private var admitted = 0

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    content
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s5)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: stage)
            }
            .background(BentoColor.surface)
            .navigationTitle("Invitación")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cerrar") { dismiss() }
                }
            }
        }
        .bentoSheetStyle(detents: [.large])
        .bentoHaptic(.confirm, trigger: admitted)
        .task { begin() }
        .task(id: followKey) { await follow() }
        .confirmationDialog("¿Cancelar tu solicitud?", isPresented: $confirmsCancel, titleVisibility: .visible) {
            Button("Cancelar solicitud", role: .destructive) { cancel() }
            Button("Seguir esperando", role: .cancel) {}
        } message: {
            if case let .request(join) = stage {
                Text(verbatim: String(localized: "Dejarás de pedir entrar en \(spaceName(join.space.name)). Mientras la invitación siga abierta, puedes volver a pedirlo con el mismo enlace."))
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        switch stage {
        case .input: input
        case .loading: BentoLoadingState("Abriendo la invitación…").frame(maxWidth: .infinity, minHeight: 240)
        case let .preview(preview): previewView(preview)
        case let .request(join): requestView(join)
        case let .failed(message):
            BentoErrorState(LocalizedStringKey(message), onRetry: link == nil ? nil : { Task { await loadPreview() } })
            BentoButton("Pegar otro enlace", fullWidth: true) { stage = .input }
        }
    }

    // MARK: Input

    private var input: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            Text("Entra en un espacio compartido").bentoFont(.pageTitle)
            Text("Pega el enlace que te enviaron. Puedes pegar el mensaje entero.")
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoTextField("Enlace o mensaje de la invitación", text: $pasted, error: pasteError,
                           icon: .link, keyboard: .URL, submitLabel: .go, autofocus: true, onSubmit: submitPasted)
            HStack {
                PasteButton(payloadType: String.self) { strings in
                    Task { @MainActor in
                        pasted = strings.first ?? ""
                        submitPasted()
                    }
                }
                .labelStyle(.titleAndIcon)
                .buttonBorderShape(.capsule)
                Spacer()
                BentoButton("Ver invitación", variant: .primary, action: submitPasted)
                    .bentoDisabled(pasted.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
    }

    private func submitPasted() {
        guard let found = SpaceInviteLink.find(in: pasted) else {
            pasteError = String(localized: "Ahí no hay ningún enlace de invitación completo.")
            return
        }
        pasteError = nil
        link = found
        Task { await loadPreview() }
    }

    // MARK: Preview

    @ViewBuilder
    private func previewView(_ preview: SpaceJoinPreviewResponse) -> some View {
        let space = spaceName(preview.space.name)
        let inviter = preview.owner.name?.trimmingCharacters(in: .whitespaces)
        let who = inviter?.isEmpty == false ? inviter! : String(localized: "quien te invitó")
        VStack(spacing: BentoSpacing.s4) {
            SpaceTile(name: preview.space.name, color: preview.space.color, size: 72)
                .bentoShadow(.md, in: BentoShape.rounded(BentoRadius.md), fill: .clear)
                .transition(.bentoPop(reduceMotion: reduceMotion))
            Text(verbatim: inviter?.isEmpty == false
                ? String(localized: "\(who) te invita a \(space)") : String(localized: "Te invitaron a \(space)"))
                .bentoFont(.pageTitle)
                .multilineTextAlignment(.center)
            Text("Un espacio compartido de Bento. Verás lo que hay y podrás añadir fotos y archivos.")
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted).multilineTextAlignment(.center)
            if let until = CollectionsFormat.longDate(preview.expiresAt) {
                Text(verbatim: String(localized: "Válida hasta el \(until)"))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkSubtle)
            }
        }
        .frame(maxWidth: .infinity)
        if preview.alreadyMember {
            BentoCallout(tone: .success, message: "Ya estás en este espacio.", icon: .checkCircle) { EmptyView() }
            BentoButton(LocalizedStringKey(String(localized: "Abrir \(space)")), variant: .primary, size: .large,
                        fullWidth: true) { open(preview.spaceId) }
        } else if preview.canJoin {
            Text("Tu espacio personal sigue siendo solo tuyo. Los espacios compartidos están en beta: guarda también en otro lugar lo que no quieras perder.")
                .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            BentoButton("Pedir entrar", variant: .primary, size: .large, fullWidth: true, isLoading: asking, action: ask)
        } else {
            BentoCallout(tone: .warning, message: LocalizedStringKey(refusal(preview, who: who, space: space)),
                         icon: .info) { EmptyView() }
            BentoButton("Ahora no", fullWidth: true) { dismiss() }
        }
    }

    private func refusal(_ preview: SpaceJoinPreviewResponse, who: String, space: String) -> String {
        switch preview.reason {
        case "limit":
            String(localized: "Entre tus espacios y tus solicitudes ya llegas al máximo. Para entrar en este, cancela una solicitud o sal de un espacio.")
        case "expired": String(localized: "Esta invitación caducó. Pídele a \(who) una nueva.")
        case "vault_not_ready":
            String(localized: "Tu Bento todavía se está preparando. En un momento podrás pedir entrar.")
        case "own_space": String(localized: "Esta invitación es tuya. Envíasela a quien quieras invitar.")
        case "former_member":
            String(localized: "Tu cuenta de Telegram ya estuvo en este espacio y no puede volver a entrar. Pídele a \(who) que cree un espacio nuevo o que invite a otra cuenta tuya.")
        default: String(localized: "Esta invitación ya se usó o se canceló. Pídele a \(who) una nueva.")
        }
    }

    // MARK: Request

    @ViewBuilder
    private func requestView(_ join: SpaceJoinResponse) -> some View {
        let space = spaceName(join.space.name)
        let owner = join.owner.name?.trimmingCharacters(in: .whitespaces)
        let who = owner?.isEmpty == false ? owner! : String(localized: "quien te invitó")
        VStack(spacing: BentoSpacing.s3) {
            ZStack {
                SpaceTile(name: join.space.name, color: join.space.color, size: 64)
                if join.isPending {
                    Circle().stroke(BentoColor.accent.opacity(0.3), lineWidth: 2)
                        .frame(width: 92, height: 92)
                        .modifier(PulseModifier(active: !reduceMotion))
                }
            }
            .frame(height: 96)
            Text(verbatim: requestTitle(join, who: who, space: space))
                .bentoFont(.sectionTitle)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
        switch join.state {
        case "waiting_approval":
            Text(verbatim: String(localized: "Avisamos a \(who). Puedes cerrar esta pantalla: te avisaremos cuando te admita."))
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            Text(verbatim: join.readmission
                ? String(localized: "Tu cuenta ya estaba en \(space). Compara estos emojis con \(who), en persona o por llamada: si ven los mismos y en el mismo orden, te devolverá el acceso.")
                : String(localized: "Cuando entres, tú y \(who) podrán comparar estos emojis en Personas › Verificar, para comprobar que nadie se metió en medio:"))
                .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            SafetyEmojisView(emojis: join.safetyEmojis)
            if let until = CollectionsFormat.longDate(join.expiresAt) {
                Text(verbatim: String(localized: "Si nadie responde antes del \(until), la solicitud caduca."))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkSubtle)
            }
            BentoButton("Cancelar solicitud", variant: .dangerGhost, fullWidth: true, isLoading: cancelling) {
                confirmsCancel = true
            }
        case "joining":
            Text(verbatim: String(localized: "Estamos preparando tu acceso. Puede tardar un poco si \(who) no tiene Bento abierto. Puedes cerrar esta pantalla."))
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoProgressBar(progress: nil)
        case "bootstrapping", "completed":
            Text("Ya puedes entrar: lo que hay irá apareciendo.")
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoButton(LocalizedStringKey(String(localized: "Abrir \(space)")), variant: .primary, size: .large,
                        fullWidth: true) { open(join.spaceId) }
        default:
            Text(verbatim: endedText(join, who: who, space: space))
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoButton("Volver a Bento", fullWidth: true) { dismiss() }
        }
    }

    private func requestTitle(_ join: SpaceJoinResponse, who: String, space: String) -> String {
        switch join.state {
        case "waiting_approval":
            join.readmission ? String(localized: "Esperando a que \(who) te devuelva el acceso")
                : String(localized: "Esperando a que te admitan en \(space)")
        case "joining": String(localized: "Ya te admitieron en \(space)")
        case "bootstrapping", "completed": String(localized: "Ya estás en \(space)")
        default: String(localized: "No pudiste entrar en \(space)")
        }
    }

    private func endedText(_ join: SpaceJoinResponse, who: String, space: String) -> String {
        switch join.state {
        case "rejected":
            String(localized: "No te admitieron o la invitación se cerró. Si crees que es un error, pídele otra a \(who).")
        case "expired": String(localized: "La invitación caducó antes de que entraras. Pídele a \(who) una nueva.")
        case "cancelled": String(localized: "Cancelaste tu solicitud.")
        default: String(localized: "Algo falló al entrar. Pídele a \(who) una invitación nueva.")
        }
    }

    // MARK: Actions

    private func begin() {
        guard stage == .input else { return }
        switch start {
        case .paste: break
        case let .link(value):
            link = value
            Task { await loadPreview() }
        case let .join(join): stage = .request(join)
        }
    }

    private func loadPreview() async {
        guard let services, let link else { return }
        stage = .loading
        switch await trySpace({ try await services.api.previewSpaceJoin(body: SpaceLinkRequest(link: link)) }) {
        case let .success(preview): stage = .preview(preview)
        case let .failure(problem):
            stage = .failed(problem.code == SpaceProblem.invalid || problem.code == SpaceProblem.inviteInvalid
                ? String(localized: "El enlace está incompleto o no es de una invitación. Pide que te lo envíen otra vez, o pégalo aquí.")
                : problem.text(space: String(localized: "el espacio")))
        }
    }

    private func ask() {
        guard let services, let link, !asking else { return }
        asking = true
        Task {
            switch await trySpace({ try await services.api.startSpaceJoin(body: SpaceLinkRequest(link: link)) }) {
            case let .success(join):
                stage = .request(join)
                services.spaces.reload()
            case let .failure(problem):
                snackbar.show(problem.text(space: String(localized: "el espacio")), tone: .danger)
            }
            asking = false
        }
    }

    private var followKey: String? {
        if case let .request(join) = stage, join.isPending || join.state == "bootstrapping" { join.id } else { nil }
    }

    /// Reads the request every few seconds while it is under way.
    private func follow() async {
        guard let services, case let .request(join) = stage, followKey != nil else { return }
        var last = join.state
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            guard let next = try? await services.api.spaceJoinDetail(joinId: join.id) else { continue }
            if next.state != last {
                if next.state == "joining" || next.state == "bootstrapping" { admitted += 1 }
                last = next.state
                services.spaces.reload()
            }
            stage = .request(next)
            if !next.isPending && next.state != "bootstrapping" { return }
        }
    }

    private func cancel() {
        guard let services, case let .request(join) = stage else { return }
        cancelling = true
        Task {
            switch await trySpace({ try await services.api.cancelSpaceJoin(joinId: join.id) }) {
            case let .success(next):
                stage = .request(next)
                if next.state == "cancelled" { snackbar.show(String(localized: "Cancelaste tu solicitud.")) }
                services.spaces.reload()
            case let .failure(problem):
                snackbar.show(problem.code == SpaceProblem.requestChanged
                    ? String(localized: "Ya te admitieron: \(spaceName(join.space.name)) está a punto de aparecer. Si no lo quieres, podrás salir desde Personas.")
                    : problem.text(space: spaceName(join.space.name)))
            }
            cancelling = false
        }
    }

    private func open(_ id: String) {
        guard let services else { return }
        Task {
            await services.spaces.refresh()
            if services.spaces.select(id) { dismiss() }
        }
    }
}

/// A slow breathing ring around a request that is waiting.
private struct PulseModifier: ViewModifier {
    let active: Bool
    @State private var on = false

    func body(content: Content) -> some View {
        content
            .scaleEffect(on ? 1.12 : 0.9)
            .opacity(on ? 0 : 1)
            .onAppear {
                guard active else { return }
                withAnimation(.easeOut(duration: 1.6).repeatForever(autoreverses: false)) { on = true }
            }
    }
}

#Preview {
    Color.clear.sheet(isPresented: .constant(true)) { SpaceJoinSheet(start: .paste) }
        .environment(BentoSnackbarCenter())
}
