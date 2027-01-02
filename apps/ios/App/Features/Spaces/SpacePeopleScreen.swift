import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// A request to let in, with the invitation it came through and, for readmissions, the keys to compare.
struct SpaceJoinRequest: Identifiable, Hashable {
    let invite: SpaceInviteResponse
    let request: SpaceInviteRequestResponse
    let keys: SpaceRequestKeysResponse?
    let readmission: Bool

    var id: String { "\(invite.id):\(request.userId)" }
}

/// Pure sorting of what `/invites` says into what the screen shows.
enum SpaceInvitesDigest {
    static func requests(_ invites: [SpaceInviteResponse]) -> [SpaceJoinRequest] {
        invites.flatMap { invite in
            invite.requests.filter { $0.state == "pending" }.map { request in
                let readmission = invite.readmissions.first { $0.userId == request.userId }
                let introduced = invite.introduced.first { $0.userId == request.userId }
                return SpaceJoinRequest(invite: invite, request: request, keys: readmission ?? introduced,
                                        readmission: readmission != nil)
            }
        }
    }

    static func open(_ invites: [SpaceInviteResponse]) -> [SpaceInviteResponse] {
        invites.filter { $0.state == "open" && !$0.requests.contains { $0.state == "pending" } }
    }
}

@MainActor
@Observable
final class SpacePeopleModel {
    let spaceID: String
    private(set) var members: Loadable<[SpaceMemberResponse]> = .loading
    private(set) var invites: [SpaceInviteResponse] = []
    var busy: Set<String> = []

    init(spaceID: String) {
        self.spaceID = spaceID
    }

    func load(_ services: CollectionsServices) async {
        let id = spaceID
        switch await trySpace({ try await services.api.listSpaceMembers(spaceId: id).items }) {
        case let .success(items): members = .ready(items)
        case let .failure(problem): if members.value == nil { members = .failed(APIProblem(code: problem.code)) }
        }
        if case let .success(items) = await trySpace({ try await services.api.listSpaceInvites(spaceId: id).items }) {
            invites = items
        }
    }
}

/// Personas of a shared space (Android's `SpacePeopleScreen`): who is in it, requests to let in, open invitations
/// and the space's settings (notices, name and color, repair, leave or delete).
struct SpacePeopleScreen: View {
    let spaceID: String
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var model: SpacePeopleModel
    @State private var inviting: SpaceInviteResponse?
    @State private var showsInvite = false
    @State private var editing = false
    @State private var verifying: SpaceMemberResponse?
    @State private var removing: SpaceMemberResponse?
    @State private var comparing: SpaceJoinRequest?
    @State private var cancelling: SpaceInviteResponse?
    @State private var confirmsRepair = false
    @State private var confirmsLeave = false
    @State private var pendingLeave: SpaceProblem?
    @State private var confirmsDelete = false
    @State private var done = 0

    init(spaceID: String) {
        self.spaceID = spaceID
        _model = State(initialValue: SpacePeopleModel(spaceID: spaceID))
    }

    var body: some View {
        Group {
            if let services, let space = services.spaces.snapshot?.find(spaceID) {
                page(services, space)
            } else if services?.spaces.snapshot == nil {
                BentoLoadingState("Cargando las personas…").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                BentoEmptyState("Ya no tienes este espacio", message: "Se eliminó o saliste de él.", icon: .spaces) {
                    BentoButton("Volver") { dismiss() }
                }
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle("Personas")
        .navigationBarTitleDisplayMode(.inline)
        .bentoHaptic(.confirm, trigger: done)
    }

    private func page(_ services: CollectionsServices, _ space: SpaceResponse) -> some View {
        let requests = SpaceInvitesDigest.requests(model.invites)
        let openInvites = SpaceInvitesDigest.open(model.invites)
        return ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                header(space).bentoAppear(order: 0)
                if space.error.map({ SpaceProblem(code: $0.code, reason: $0.details["reason"]?.stringValue).needsRepair }) == true {
                    BentoCallout(tone: .warning,
                                 title: LocalizedStringKey(String(localized: "Hay que reparar el acceso a \(space.displayName)")),
                                 message: space.isOwner ? nil : LocalizedStringKey(String(localized: "Pídele a \(space.owner?.name ?? String(localized: "quien organiza el espacio")) que abra Personas y elija «Reparar acceso».")),
                                 icon: .warning) {
                        if space.isOwner { BentoTextAction("Reparar acceso") { confirmsRepair = true } }
                    }
                }
                if space.isOwner && !requests.isEmpty {
                    BentoSection("Solicitudes", footer: "Admite solo a quien conozcas.") {
                        ForEach(Array(requests.enumerated()), id: \.element.id) { index, request in
                            if index > 0 { BentoRowDivider() }
                            requestRow(services, space, request)
                        }
                    }
                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                }
                membersSection(services, space).bentoAppear(order: 1)
                if space.isOwner && !openInvites.isEmpty {
                    BentoSection("Invitaciones", footer: "Cada una sirve para una persona.") {
                        ForEach(Array(openInvites.enumerated()), id: \.element.id) { index, invite in
                            if index > 0 { BentoRowDivider(inset: 66) }
                            inviteRow(invite)
                        }
                    }
                }
                settings(services, space).bentoAppear(order: 2)
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s4)
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: model.invites)
        }
        .refreshable {
            await model.load(services)
            await services.spaces.refresh()
        }
        .task { await model.load(services) }
        .task(id: services.live.version(.spaces)) { await model.load(services) }
        .sheet(isPresented: $showsInvite, onDismiss: { Task { await model.load(services) } }) {
            SpaceInviteSheet(space: space, existing: inviting).environment(\.collections, services)
        }
        .sheet(isPresented: $editing) {
            SpaceEditSheet(space: space).environment(\.collections, services)
        }
        .sheet(item: $verifying) { member in
            SafetyCompareSheet(title: String(localized: "Verificar a \(member.name)"),
                               message: String(localized: "Comprueba con \(member.name), en persona o por llamada, que ve los mismos emojis en su Bento. Así sabes que nadie se metió en medio."),
                               emojis: member.safetyEmojis ?? []) { same in
                verifying = nil
                if same { verify(services, space, member, verified: true) } else { mismatch(space, member.name) }
            }
        }
        .sheet(item: $comparing) { request in
            SafetyCompareSheet(title: String(localized: "Comparar con \(request.request.name)"),
                               message: String(localized: "Para asegurarte, llama a \(request.request.name) y comprueben que ven los mismos."),
                               emojis: request.keys?.safetyEmojis ?? []) { same in
                comparing = nil
                if same {
                    admit(services, space, request, matched: true)
                } else {
                    mismatch(space, request.request.name)
                }
            }
        }
        .confirmationDialog(removing.map { String(localized: "¿Quitar a \($0.name) de \(space.displayName)?") } ?? "",
                            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
                            titleVisibility: .visible, presenting: removing) { member in
            Button("Quitar", role: .destructive) { remove(services, space, member) }
        } message: { _ in
            Text(verbatim: String(localized: "Dejará de ver el espacio en todos sus dispositivos. No podrá volver a este espacio con esa cuenta de Telegram."))
        }
        .confirmationDialog("¿Cancelar esta invitación?",
                            isPresented: Binding(get: { cancelling != nil }, set: { if !$0 { cancelling = nil } }),
                            titleVisibility: .visible, presenting: cancelling) { invite in
            Button("Cancelar invitación", role: .destructive) { revoke(services, space, invite) }
        } message: { _ in
            Text("El enlace y el código dejarán de funcionar. Puedes crear otra invitación cuando quieras.")
        }
        .confirmationDialog(String(localized: "¿Reparar el acceso a \(space.displayName)?"), isPresented: $confirmsRepair,
                            titleVisibility: .visible) {
            Button("Reparar") { repair(services, space) }
        } message: {
            Text(verbatim: String(localized: "Bento renovará el acceso de las personas que están ahora en \(space.displayName). Nadie sale y no se pierde nada."))
        }
        .confirmationDialog(String(localized: "¿Salir de \(space.displayName)?"), isPresented: $confirmsLeave,
                            titleVisibility: .visible) {
            Button("Salir", role: .destructive) { leave(services, space, discard: false) }
        } message: {
            Text(verbatim: String(localized: "Dejarás de ver \(space.displayName) en todos tus dispositivos. Lo que añadiste se queda para los demás. Si quieres conservar algo, guárdalo antes en tu espacio."))
        }
        .confirmationDialog(String(localized: "Hay cosas sin enviar a \(space.displayName)"),
                            isPresented: Binding(get: { pendingLeave != nil }, set: { if !$0 { pendingLeave = nil } }),
                            titleVisibility: .visible) {
            Button("Salir y descartarlo", role: .destructive) { leave(services, space, discard: true) }
            Button("Esperar a que se envíen", role: .cancel) {}
        } message: {
            Text(verbatim: (pendingLeave?.uploads ?? 0) > 0
                ? String(localized: "\(pendingLeave?.uploads ?? 0) archivos que añadiste solo están en este teléfono. Si sales ahora, se perderán.")
                : String(localized: "Hiciste cambios que los demás todavía no han recibido. Si sales ahora, no les llegarán."))
        }
        .sheet(isPresented: $confirmsDelete) {
            SpaceDeleteSheet(space: space) {
                confirmsDelete = false
                dismiss()
            }
            .environment(\.collections, services)
        }
    }

    // MARK: Sections

    private func header(_ space: SpaceResponse) -> some View {
        HStack(spacing: BentoSpacing.s4) {
            SpaceTile(space.ref, size: 64)
            VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                Text(verbatim: space.displayName).bentoFont(.pageTitle).lineLimit(2)
                Text(verbatim: CollectionsFormat.pair(space.roleText,
                                                      String(localized: "\(space.usage.files) archivos · \(CollectionsFormat.bytes(space.usage.bytes))")))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            Spacer(minLength: 0)
            if space.isOwner {
                BentoIconButton(.edit, label: "Cambiar nombre y color") { editing = true }
            }
        }
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private func membersSection(_ services: CollectionsServices, _ space: SpaceResponse) -> some View {
        switch model.members {
        case .loading:
            BentoLoadingState("Cargando las personas…").frame(maxWidth: .infinity, minHeight: 160)
        case let .failed(problem):
            BentoErrorState(LocalizedStringKey(problem.message)) { Task { await model.load(services) } }
        case let .ready(members):
            BentoSection(LocalizedStringKey(String(localized: "\(members.count) personas"))) {
                ForEach(Array(members.enumerated()), id: \.element.userId) { index, member in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    memberRow(services, space, member)
                }
            }
            if members.count <= 1 {
                Text("Por ahora solo estás tú. Invita a alguien para empezar a compartir.")
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            if space.isOwner {
                BentoButton("Invitar", icon: .add, variant: .primary, fullWidth: true) {
                    inviting = nil
                    showsInvite = true
                }
                .accessibilityIdentifier("space-invite")
            }
        }
    }

    private func memberRow(_ services: CollectionsServices, _ space: SpaceResponse,
                           _ member: SpaceMemberResponse) -> some View {
        let name = member.me ? String(localized: "\(member.name) (tú)") : member.name
        let role = member.role == SpaceValues.owner ? String(localized: "Organizador/a") : String(localized: "Miembro")
        let removingNow = model.busy.contains("member:\(member.userId)")
        return HStack(spacing: 14) {
            SpaceMemberAvatar(spaceID: space.id, userID: member.userId, name: member.name)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: BentoSpacing.s1) {
                    Text(verbatim: name).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(1)
                    if member.verified && !member.keyChanged {
                        CollectionsSymbol.verified.image.foregroundStyle(BentoColor.accent)
                            .accessibilityLabel(Text("Verificado"))
                    }
                }
                if member.keyChanged {
                    Text(verbatim: String(localized: "La seguridad de \(member.name) cambió. Vuelve a verificar."))
                        .bentoFont(.metadata).foregroundStyle(BentoColor.warningInk)
                } else {
                    Text(verbatim: removingNow ? String(localized: "Quitando…")
                        : CollectionsFormat.pair(role, member.username.map { "@\($0)" }))
                        .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
            }
            Spacer(minLength: 0)
            if !member.me {
                Menu {
                    if member.verified && !member.keyChanged {
                        Button("Quitar la marca de verificado", systemImage: "xmark.seal") {
                            verify(services, space, member, verified: false)
                        }
                    } else if member.safetyEmojis?.isEmpty == false {
                        Button("Verificar…", systemImage: CollectionsSymbol.shieldCheck.rawValue) { verifying = member }
                    }
                    if space.isOwner && member.role != SpaceValues.owner {
                        Button(String(localized: "Quitar de \(space.displayName)…"), systemImage: "person.badge.minus",
                               role: .destructive) { removing = member }
                    }
                } label: {
                    BentoSymbol(.more, label: LocalizedStringKey(String(localized: "Opciones de \(member.name)")))
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
        .opacity(removingNow ? 0.5 : 1)
    }

    private func requestRow(_ services: CollectionsServices, _ space: SpaceResponse,
                            _ item: SpaceJoinRequest) -> some View {
        let name = item.request.name
        let busy = model.busy.contains(item.id)
        return VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            HStack(spacing: 14) {
                BentoAvatar(name: name, size: 40)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: item.readmission ? String(localized: "\(name) pide recuperar el acceso")
                        : String(localized: "\(name) quiere entrar en \(space.displayName)"))
                        .bentoFont(.bodyStrong)
                    Text(verbatim: item.readmission
                        ? String(localized: "Ya está en \(space.displayName), pero su Bento perdió el acceso. Antes de devolvérselo, compara los emojis en persona o por llamada.")
                        : item.request.isContact == true ? String(localized: "Está en tus contactos de Telegram")
                        : String(localized: "No está en tus contactos de Telegram. Admite la solicitud solo si sabes quién es."))
                        .bentoFont(.metadata)
                        .foregroundStyle(item.request.isContact == false ? BentoColor.warningInk : BentoColor.inkMuted)
                }
            }
            HStack(spacing: BentoSpacing.s2) {
                if item.readmission {
                    BentoButton("Comparar emojis", variant: .primary, isLoading: busy) { comparing = item }
                    BentoButton("No devolver", variant: .ghost) { reject(services, space, item) }
                } else {
                    BentoButton("Admitir", variant: .primary, isLoading: busy) {
                        admit(services, space, item, matched: false)
                    }
                    if item.keys != nil {
                        BentoButton("Comparar emojis", variant: .ghost) { comparing = item }
                    }
                    Spacer(minLength: 0)
                    BentoButton("No conozco a esta persona", variant: .dangerGhost, size: .small) {
                        reject(services, space, item)
                    }
                }
            }
        }
        .padding(BentoSpacing.s4)
    }

    private func inviteRow(_ invite: SpaceInviteResponse) -> some View {
        let created = CollectionsFormat.longDate(invite.createdAt) ?? ""
        return HStack(spacing: 14) {
            BentoRowIcon(.link)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: String(localized: "Creada el \(created)")).bentoFont(.body)
                if let until = CollectionsFormat.longDate(invite.expiresAt) {
                    Text(verbatim: String(localized: "Válida hasta el \(until)")).bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                }
            }
            Spacer(minLength: 0)
            Menu {
                Button("Ver código", systemImage: "qrcode") {
                    inviting = invite
                    showsInvite = true
                }
                Button("Cancelar invitación", systemImage: "xmark.circle", role: .destructive) { cancelling = invite }
            } label: {
                BentoSymbol(.more, label: LocalizedStringKey(String(localized: "Opciones de la invitación creada el \(created)")))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
    }

    @ViewBuilder
    private func settings(_ services: CollectionsServices, _ space: SpaceResponse) -> some View {
        BentoSection("Ajustes del espacio") {
            BentoSwitchRow("Avisarme de novedades",
                           summary: "Un aviso al día como máximo por persona cuando añada algo. Solo en este teléfono.",
                           icon: .bell, isOn: Binding(get: { space.notify }, set: { setNotify(services, space, $0) }))
            if space.isOwner {
                BentoRowDivider(inset: 56)
                BentoSettingsRow("Reparar acceso",
                                 summary: LocalizedStringKey(String(localized: "Úsalo si alguien no puede ver lo nuevo de \(space.displayName).")),
                                 icon: .key, showsChevron: false) { confirmsRepair = true }
                    .bentoDisabled(space.repairing)
            }
        }
        if space.leaving || space.deleting {
            HStack(spacing: BentoSpacing.s3) {
                BentoLoader(size: 20)
                Text(verbatim: space.deleting ? String(localized: "Eliminando \(space.displayName)…")
                    : String(localized: "Saliendo de \(space.displayName)…"))
                    .bentoFont(.body)
            }
        } else if space.isOwner {
            BentoButton(LocalizedStringKey(String(localized: "Eliminar \(space.displayName)…")), icon: .delete,
                        variant: .dangerGhost, fullWidth: true) { confirmsDelete = true }
            Text("Se borra para todas las personas.").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
        } else {
            BentoButton(LocalizedStringKey(String(localized: "Salir de \(space.displayName)…")), icon: .signOut,
                        variant: .dangerGhost, fullWidth: true) { confirmsLeave = true }
            Text("Lo que añadiste se queda para los demás.").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
        }
    }

    // MARK: Actions

    private func run<T: Sendable>(_ key: String, _ space: SpaceResponse, _ body: @escaping () async throws -> T,
                                  success: @escaping (T) -> Void) {
        guard let services else { return }
        model.busy.insert(key)
        Task {
            switch await trySpace(body) {
            case let .success(value):
                success(value)
                await model.load(services)
                services.spaces.reload()
            case let .failure(problem):
                snackbar.show(problem.code == SpaceProblem.requestChanged
                    ? String(localized: "Algo cambió mientras decidías, así que no se hizo nada. Mira cómo está ahora.")
                    : problem.text(space: space.displayName), tone: .danger)
                await model.load(services)
            }
            model.busy.remove(key)
        }
    }

    private func admit(_ services: CollectionsServices, _ space: SpaceResponse, _ item: SpaceJoinRequest,
                       matched: Bool) {
        let body = SpaceApproveRequest(emojisMatch: matched, signPub: matched ? item.keys?.signPub : nil,
                                       userId: item.request.userId)
        run(item.id, space, {
            try await services.api.approveSpaceRequest(spaceId: space.id, inviteId: item.invite.id, body: body)
        }) { _ in
            done += 1
            snackbar.show(String(localized: "Dando acceso a \(item.request.name)…"), tone: .success)
        }
    }

    private func reject(_ services: CollectionsServices, _ space: SpaceResponse, _ item: SpaceJoinRequest) {
        run(item.id, space, {
            try await services.api.rejectSpaceRequest(spaceId: space.id, inviteId: item.invite.id,
                                                      body: SpaceRejectRequest(userId: item.request.userId))
        }) { _ in snackbar.show(String(localized: "No se admitió a \(item.request.name)")) }
    }

    private func verify(_ services: CollectionsServices, _ space: SpaceResponse, _ member: SpaceMemberResponse,
                        verified: Bool) {
        let body = SpaceVerifyRequest(safetyEmojis: verified ? member.safetyEmojis : nil, verified: verified)
        run("member:\(member.userId)", space, {
            try await services.api.verifySpaceMember(spaceId: space.id, userId: String(member.userId), body: body)
        }) { _ in
            if verified { done += 1 }
            snackbar.show(verified ? String(localized: "Verificaste a \(member.name)")
                : String(localized: "Quitaste la marca de verificado de \(member.name)"))
        }
    }

    private func remove(_ services: CollectionsServices, _ space: SpaceResponse, _ member: SpaceMemberResponse) {
        run("member:\(member.userId)", space, {
            try await services.api.removeSpaceMember(spaceId: space.id, userId: String(member.userId))
        }) { _ in snackbar.show(String(localized: "\(member.name) ya no está en \(space.displayName)")) }
    }

    private func revoke(_ services: CollectionsServices, _ space: SpaceResponse, _ invite: SpaceInviteResponse) {
        run("invite:\(invite.id)", space, {
            try await services.api.revokeSpaceInvite(spaceId: space.id, inviteId: invite.id)
        }) { _ in snackbar.show(String(localized: "Invitación cancelada")) }
    }

    private func repair(_ services: CollectionsServices, _ space: SpaceResponse) {
        run("repair", space, { try await services.api.repairSpace(spaceId: space.id) }) { _ in
            snackbar.show(String(localized: "Reparando el acceso…"))
        }
    }

    private func setNotify(_ services: CollectionsServices, _ space: SpaceResponse, _ on: Bool) {
        Task {
            let body = SpaceUpdateRequest(notify: on)
            if case .failure = await trySpace({ try await services.api.updateSpace(spaceId: space.id, body: body) }) {
                snackbar.show(String(localized: "No se pudo cambiar el aviso. Inténtalo de nuevo."), tone: .danger)
            }
            await services.spaces.refresh()
        }
    }

    private func leave(_ services: CollectionsServices, _ space: SpaceResponse, discard: Bool) {
        Task {
            let body = SpaceLeaveRequest(discardPending: discard)
            switch await trySpace({ try await services.api.leaveSpace(spaceId: space.id, body: body) }) {
            case .success:
                await services.spaces.ended(space.id)
                snackbar.show(String(localized: "Saliste de \(space.displayName)"))
                dismiss()
            case let .failure(problem):
                if problem.code == SpaceProblem.uploadsPending || problem.code == SpaceProblem.syncPending,
                   !problem.needsRepair, !discard {
                    pendingLeave = problem
                } else {
                    snackbar.show(problem.text(space: space.displayName), tone: .danger)
                }
            }
        }
    }

    private func mismatch(_ space: SpaceResponse, _ name: String) {
        snackbar.show(String(localized: "Los emojis no coinciden. No admitas ni verifiques a \(name) y habla con quien organiza \(space.displayName) por otro medio."),
                      tone: .danger, duration: .seconds(8))
    }
}

// MARK: - Sheets

/// Compare the safety emojis with someone: "Coinciden" / "No coinciden".
struct SafetyCompareSheet: View {
    let title: String
    let message: String
    let emojis: [String]
    let onAnswer: (Bool) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            Text(verbatim: title).bentoFont(.sectionTitle)
            Text(verbatim: message).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            SafetyEmojisView(emojis: emojis)
            HStack(spacing: BentoSpacing.s2) {
                BentoButton("No coinciden", variant: .dangerGhost, fullWidth: true) { onAnswer(false) }
                BentoButton("Coinciden", icon: .check, variant: .primary, fullWidth: true) { onAnswer(true) }
            }
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.medium, .large])
    }
}

/// "Cambiar nombre y color": seen by everyone in the space.
struct SpaceEditSheet: View {
    let space: SpaceResponse
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var name: String
    @State private var color: SpaceColor
    @State private var saving = false

    init(space: SpaceResponse) {
        self.space = space
        _name = State(initialValue: space.name ?? "")
        _color = State(initialValue: SpaceColor(wire: space.color))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Cambiar nombre y color", subtitle: "Lo verán así todas las personas del espacio.") {
                dismiss()
            }
            HStack(spacing: BentoSpacing.s3) {
                SpaceTile(name: name, color: color.rawValue, size: 48)
                BentoTextField("Nombre", text: $name, error: isSpaceName(name) ? nil
                               : String(localized: "Escribe un nombre de 1 a 40 caracteres."), autofocus: true)
            }
            Picker("Color", selection: $color) {
                ForEach(SpaceColor.allCases) { Text($0.name).tag($0) }
            }
            .pickerStyle(.segmented)
            BentoButton("Guardar", variant: .primary, fullWidth: true, isLoading: saving, action: save)
                .bentoDisabled(!isSpaceName(name))
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.medium])
    }

    private func save() {
        guard let services else { return }
        saving = true
        let body = SpaceUpdateRequest(color: color.rawValue, name: name.trimmingCharacters(in: .whitespacesAndNewlines))
        Task {
            switch await trySpace({ try await services.api.updateSpace(spaceId: space.id, body: body) }) {
            case .success:
                await services.spaces.refresh()
                dismiss()
            case let .failure(problem): snackbar.show(problem.text(space: space.displayName), tone: .danger)
            }
            saving = false
        }
    }
}

/// "Eliminar X para todos": the name typed as it appears confirms it.
struct SpaceDeleteSheet: View {
    let space: SpaceResponse
    let onDeleted: () -> Void
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var typed = ""
    @State private var deleting = false

    var body: some View {
        let others = max(space.membersCount - 1, 0)
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader(LocalizedStringKey(String(localized: "Eliminar \(space.displayName) para todos"))) {
                dismiss()
            }
            Text(verbatim: others == 0 ? String(localized: "Los archivos se borrarán de Telegram. No se puede deshacer.")
                : String(localized: "\(others) personas perderán el acceso y los archivos se borrarán de Telegram. No se puede deshacer."))
                .bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            BentoTextField(LocalizedStringKey(String(localized: "Escribe \(space.displayName) para confirmar")),
                           text: $typed, autofocus: true)
            BentoButton("Eliminar para todos", icon: .delete, variant: .danger, fullWidth: true, isLoading: deleting,
                        action: delete)
                .bentoDisabled(typed.trimmingCharacters(in: .whitespaces) != (space.name ?? "").trimmingCharacters(in: .whitespaces))
        }
        .padding(BentoSpacing.s5)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.medium])
        .interactiveDismissDisabled(deleting)
    }

    private func delete() {
        guard let services else { return }
        deleting = true
        let body = SpaceDeleteRequest(confirmName: typed.trimmingCharacters(in: .whitespaces))
        Task {
            switch await trySpace({ try await services.api.deleteSpace(spaceId: space.id, body: body) }) {
            case .success:
                await services.spaces.ended(space.id)
                snackbar.show(String(localized: "Eliminaste \(space.displayName)"))
                onDeleted()
            case let .failure(problem):
                snackbar.show(problem.code == "space_confirm_mismatch"
                    ? String(localized: "El nombre no coincide. Escríbelo tal como aparece.")
                    : problem.text(space: space.displayName), tone: .danger)
            }
            deleting = false
        }
    }
}

extension SpaceMemberResponse: @retroactive Identifiable {
    public var id: Int { userId }
}
