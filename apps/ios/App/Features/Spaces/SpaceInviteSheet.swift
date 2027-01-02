import BentoAPI
import BentoDesign
import SwiftUI
import UniformTypeIdentifiers

/// A QR matrix from the API (rows of "0"/"1"), always dark on white so any camera reads it; a reserved centre
/// square (`logoModules`) carries the Bento mark.
struct QrCodeView: View {
    let matrix: QrMatrix
    let label: String
    var quietZone = 4

    var body: some View {
        Canvas { context, size in
            let extent = CGFloat(matrix.size + quietZone * 2)
            let module = min(size.width, size.height) / extent
            context.fill(Path(CGRect(origin: .zero, size: size)), with: .color(.white))
            let logo = logoRange
            for (y, row) in matrix.rows.enumerated() {
                var x = 0
                for char in row {
                    if char == "1", !(logo?.contains(x) == true && logo?.contains(y) == true) {
                        let rect = CGRect(x: CGFloat(x + quietZone) * module, y: CGFloat(y + quietZone) * module,
                                          width: module + 0.5, height: module + 0.5)
                        context.fill(Path(rect), with: .color(.black))
                    }
                    x += 1
                }
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .overlay {
            if logoRange != nil {
                GeometryReader { proxy in
                    let module = proxy.size.width / CGFloat(matrix.size + quietZone * 2)
                    BrandMark(size: CGFloat(matrix.logoModules - 2) * module)
                        .environment(\.colorScheme, .light)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .clipShape(BentoShape.rounded(BentoRadius.md))
        .accessibilityElement()
        .accessibilityLabel(Text(verbatim: label))
        .accessibilityAddTraits(.isImage)
    }

    private var logoRange: Range<Int>? {
        let side = matrix.logoModules
        guard side > 0, side < matrix.size else { return nil }
        let start = (matrix.size - side) / 2
        return start..<(start + side)
    }
}

/// "Invita a alguien a X" (Android's `SpaceInviteSheet`): creates one invitation (waiting while the space gets
/// ready), shows its code and link, and follows it until someone asks to join or it ends.
struct SpaceInviteSheet: View {
    let space: SpaceResponse
    /// An open invitation to show again instead of creating one.
    var existing: SpaceInviteResponse?
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var invite: SpaceInviteResponse?
    @State private var error: SpaceProblem?
    @State private var attempt = 0
    @State private var copied = 0

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    if let invite {
                        if invite.state == "open" { open(invite) } else { finished(invite) }
                    } else if let error {
                        BentoErrorState(LocalizedStringKey(error.text(space: space.displayName))) { attempt += 1 }
                    } else {
                        BentoLoadingState("Preparando la invitación…").frame(maxWidth: .infinity, minHeight: 320)
                    }
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s4)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: invite?.state)
            }
            .background(BentoColor.surface)
            .navigationTitle(Text(verbatim: String(localized: "Invita a alguien a \(space.displayName)")))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Listo") { dismiss() }
                }
            }
        }
        .bentoSheetStyle(detents: [.large])
        .bentoHaptic(.confirm, trigger: copied)
        .task(id: attempt) { await prepare() }
        .task(id: invite?.id) { await follow() }
    }

    @ViewBuilder
    private func open(_ invite: SpaceInviteResponse) -> some View {
        if let qr = invite.qr {
            QrCodeView(matrix: qr, label: String(localized: "Código para entrar en \(space.displayName)"))
                .frame(maxWidth: 280)
                .padding(BentoSpacing.s3)
                .background(Color.white, in: BentoShape.card)
                .bentoShadow(.sm, in: BentoShape.card, fill: .white)
                .frame(maxWidth: .infinity)
                .transition(.bentoPop(reduceMotion: reduceMotion))
        }
        if let until = CollectionsFormat.longDate(invite.expiresAt) {
            Text(verbatim: String(localized: "Válida hasta el \(until) · sirve para una persona"))
                .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                .frame(maxWidth: .infinity)
        }
        if let link = invite.webLink ?? invite.link {
            HStack(spacing: BentoSpacing.s2) {
                BentoButton("Copiar enlace", icon: .copy, fullWidth: true) { copy(link) }
                ShareLink(item: String(localized: "Te invito a \(space.displayName), un espacio compartido de Bento: \(link)")) {
                    Label("Compartir…", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity)
                }
                .buttonStyle(BentoButtonStyle(variant: .primary, fullWidth: true))
            }
        }
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            Text("1. Envíale el enlace o muéstrale el código.")
            Text("2. Te avisaremos cuando pida entrar.")
            Text("3. Tú decides si entra.")
        }
        .bentoFont(.body)
        .foregroundStyle(BentoColor.ink)
        Text(verbatim: String(localized: "Verá todo lo que ya hay en \(space.displayName)."))
            .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
        ForEach(invite.requests.filter { $0.state == "pending" }, id: \.userId) { request in
            BentoCallout(tone: .accent, title: LocalizedStringKey(String(localized: "\(request.name) quiere entrar en \(space.displayName)")),
                         message: "Revísalo en Personas › Solicitudes.", icon: .bell) { EmptyView() }
                .transition(.bentoSlideUp(reduceMotion: reduceMotion))
        }
    }

    @ViewBuilder
    private func finished(_ invite: SpaceInviteResponse) -> some View {
        let name = invite.approved?.name ?? invite.requests.first?.name ?? String(localized: "Esta persona")
        let space = space.displayName
        let (title, detail): (String, String?) = switch invite.outcome?.result {
        case "granted":
            (invite.outcome?.readmission == true ? String(localized: "\(name) ya puede abrir \(space) otra vez")
                : String(localized: "\(name) ya está en \(space)"), nil)
        case "keys_changed":
            (String(localized: "Esta invitación ya no está abierta"),
             String(localized: "Tu acceso cambió después de enviar el enlace y, por seguridad, ese enlace ya no sirve. Crea otra invitación."))
        case "keys_in_use": (String(localized: "\(name) no la necesitaba: su Bento todavía puede abrir \(space)."), nil)
        case "member_gone": (String(localized: "\(name) ya no está en \(space). Esa cuenta de Telegram no puede volver."), nil)
        case "cancelled" where invite.approved != nil, "expired" where invite.approved != nil:
            (String(localized: "\(name) no llegó a entrar"), nil)
        default:
            (String(localized: "Esta invitación ya no está abierta"),
             String(localized: "Se usó, se canceló o caducó. Puedes crear otra."))
        }
        let granted = invite.outcome?.result == "granted"
        VStack(spacing: BentoSpacing.s3) {
            Image(systemName: granted ? "checkmark.circle.fill" : "clock.badge.xmark")
                .font(.system(size: 48))
                .foregroundStyle(granted ? BentoColor.success : BentoColor.inkMuted)
                .symbolEffectBounce(trigger: granted)
            Text(verbatim: title).bentoFont(.sectionTitle).multilineTextAlignment(.center)
            if let detail {
                Text(verbatim: detail).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                    .multilineTextAlignment(.center)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, BentoSpacing.s6)
        .accessibilityElement(children: .combine)
        BentoButton("Invitar a otra persona", icon: .add, variant: .primary, fullWidth: true) {
            self.invite = nil
            attempt += 1
        }
    }

    /// Creates the invitation; while the space is still getting ready (`soon`) it tries again every second for a
    /// minute.
    private func prepare() async {
        guard let services, invite == nil else { return }
        if let existing, attempt == 0 {
            invite = existing
            return
        }
        error = nil
        for _ in 0..<60 {
            switch await trySpace({ try await services.api.createSpaceInvite(spaceId: space.id) }) {
            case let .success(created):
                invite = created
                return
            case let .failure(problem):
                guard problem.soon, !Task.isCancelled else {
                    if !Task.isCancelled { error = problem }
                    return
                }
                try? await Task.sleep(for: .seconds(1))
            }
        }
        error = SpaceProblem(code: SpaceProblem.notReady)
    }

    /// Reads the invitation every five seconds while it is open.
    private func follow() async {
        guard let services, let current = invite, current.state == "open" else { return }
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(5))
            guard !Task.isCancelled else { return }
            if let next = try? await services.api.getSpaceInvite(spaceId: space.id, inviteId: current.id) {
                if next.requests.count != invite?.requests.count { services.spaces.reload() }
                invite = next
                if next.state != "open" { return }
            }
        }
    }

    /// Copies the link as private, gone from the clipboard after five minutes.
    private func copy(_ link: String) {
        let expiry = Date().addingTimeInterval(5 * 60)
        UIPasteboard.general.setItems([[UTType.utf8PlainText.identifier: link]],
                                      options: [.expirationDate: expiry, .localOnly: true])
        copied += 1
        snackbar.show(String(localized: "Enlace copiado. Se borrará del portapapeles en 5 minutos."), tone: .success)
    }
}

extension View {
    /// A bounce on the symbol when `trigger` changes (iOS 17 symbol effects).
    func symbolEffectBounce<T: Equatable>(trigger: T) -> some View {
        symbolEffect(.bounce, value: trigger)
    }
}

#Preview("QR") {
    QrCodeView(matrix: QrMatrix(logoModules: 0, rows: (0..<21).map { y in
        String((0..<21).map { x in (x * y + x) % 3 == 0 ? "1" : "0" })
    }, size: 21), label: "QR")
    .frame(width: 240)
    .padding()
}
