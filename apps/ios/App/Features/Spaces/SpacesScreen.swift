import BentoAPI
import BentoDesign
import SwiftUI

/// "Espacios" (Android's `SpacesSettingsScreen`): every shared space with who is in it, requests to join under way,
/// spaces that ended, and the ways to create or join one.
struct SpacesScreen: View {
    @Environment(\.collections) private var services
    @State private var showsCreate = false
    @State private var join: SpaceJoinStart?

    var body: some View {
        Group {
            if let services {
                content(services)
            } else {
                CollectionsUnavailable().frame(maxHeight: .infinity)
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle("Espacios")
        .sheet(isPresented: $showsCreate) {
            SpaceCreateSheet { created in
                showsCreate = false
                if let created { _ = services?.spaces.select(created.id) }
            }
            .environment(\.collections, services)
        }
        .sheet(item: $join) { SpaceJoinSheet(start: $0).environment(\.collections, services) }
    }

    @ViewBuilder
    private func content(_ services: CollectionsServices) -> some View {
        switch services.spaces.state {
        case .unknown:
            BentoLoadingState().frame(maxWidth: .infinity, maxHeight: .infinity)
                .task { services.start() }
        case .disabled:
            BentoEmptyState("Los espacios compartidos no están activados",
                            message: "Tus fotos y archivos siguen en tu espacio, como siempre.", icon: .spaces) {}
                .frame(maxHeight: .infinity)
        case let .ready(snapshot):
            list(services, snapshot)
        }
    }

    private func list(_ services: CollectionsServices, _ snapshot: SpacesSnapshot) -> some View {
        let open = snapshot.shared.filter { !$0.hasEnded }
        return CollectionsPage {
            VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                if open.isEmpty {
                    BentoEmptyState("Todavía no compartes ningún espacio",
                                    message: "Crea uno para tu familia o un viaje: todos ven y añaden fotos y archivos en el mismo sitio.",
                                    icon: .spaces) {
                        BentoButton("Crear espacio", icon: .add, variant: .primary) { showsCreate = true }
                    }
                } else {
                    BentoSection("Tus espacios compartidos") {
                        ForEach(Array(open.enumerated()), id: \.element.id) { index, space in
                            if index > 0 { BentoRowDivider(inset: 66) }
                            NavigationLink(value: AppRoute.collections(.spacePeople(space.id))) {
                                HStack(spacing: 14) {
                                    SpaceTile(space.ref)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(verbatim: space.displayName).bentoFont(.body)
                                            .foregroundStyle(BentoColor.ink)
                                        Text(verbatim: space.supportingText).bentoFont(.metadata)
                                            .foregroundStyle(BentoColor.inkMuted)
                                    }
                                    Spacer(minLength: 0)
                                    if space.needsAttention { BentoStatusDot(tone: .shu) }
                                    Image(systemName: "chevron.right").foregroundStyle(BentoColor.inkSubtle)
                                }
                                .padding(.horizontal, BentoSpacing.s4)
                                .padding(.vertical, BentoSpacing.s3)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(CollectionsRowStyle())
                        }
                    }
                }
                if !snapshot.pendingJoins.isEmpty {
                    BentoSection("Solicitudes para entrar") {
                        ForEach(Array(snapshot.pendingJoins.enumerated()), id: \.element.id) { index, pending in
                            if index > 0 { BentoRowDivider(inset: 66) }
                            BentoListRow(LocalizedStringKey(spaceName(pending.space.name)),
                                         supporting: LocalizedStringKey(pending.stateText),
                                         action: { join = .join(pending) }) {
                                SpaceTile(name: pending.space.name, color: pending.space.color).opacity(0.55)
                            } trailing: {
                                Image(systemName: "chevron.right").foregroundStyle(BentoColor.inkSubtle)
                            }
                        }
                    }
                }
                VStack(spacing: 0) {
                    BentoSettingsRow("Crear un espacio compartido…", icon: .add, showsChevron: false) {
                        showsCreate = true
                    }
                    .bentoDisabled(!snapshot.canCreate || snapshot.used >= snapshot.limit)
                    BentoRowDivider(inset: 56)
                    BentoSettingsRow("Entrar con una invitación", icon: .link, showsChevron: false) { join = .paste }
                }
                .background(BentoColor.raised, in: BentoShape.card)
                .overlay(BentoShape.card.strokeBorder(BentoColor.line))
                Text("Todo sigue cifrado: solo las personas del espacio pueden verlo. Telegram sabe qué cuentas participan y el tamaño de los archivos, no su contenido.")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
            }
            .padding(.top, BentoSpacing.s4)
        }
        .refreshable { await services.spaces.refresh() }
    }
}
