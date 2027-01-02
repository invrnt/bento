import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// The space chip under the top bar of every tab (Android's `SpaceSwitcher`): the current space with an attention
/// dot, and below it what the person must know about it (downloading, not ready yet). Hidden while shared spaces
/// are off.
struct SpaceSwitcherBar: View {
    @Environment(\.collections) private var services

    var body: some View {
        if let services, services.spaces.visible {
            SpaceSwitcherContent(services: services)
        }
    }
}

private struct SpaceSwitcherContent: View {
    let services: CollectionsServices
    @State private var showsSheet = false
    @State private var peopleOf: String?
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var store: SpacesStore { services.spaces }
    private var current: SpaceRef { services.currentSpace.value }

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            chip
            if let space = store.currentSpace, space.isBootstrapping {
                bootstrap(space)
                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
            }
            if case let .notReady(name) = store.notice {
                BentoCallout(tone: .warning, message: LocalizedStringKey(notReadyText(name)), icon: .sync) {
                    BentoTextAction("Reintentar") { store.retryCurrent() }
                }
                .transition(.bentoSlideUp(reduceMotion: reduceMotion))
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.bottom, BentoSpacing.s2)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(BentoColor.tray)
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: store.notice)
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: store.currentSpace?.bootstrap)
        .task { services.start() }
        .onChange(of: store.notice) { _, notice in announce(notice) }
        .sheet(isPresented: $showsSheet) {
            SpaceSwitcherSheet(onPeople: { id in
                showsSheet = false
                peopleOf = id
            })
            .environment(\.collections, services)
        }
        .navigationDestination(item: $peopleOf) { id in
            SpacePeopleScreen(spaceID: id)
        }
    }

    private var chip: some View {
        Button {
            showsSheet = true
        } label: {
            HStack(spacing: BentoSpacing.s2) {
                SpaceTile(current.isPersonal ? nil : current, size: 24)
                Text(verbatim: current.isPersonal ? String(localized: "Mi espacio") : spaceName(current.name))
                    .bentoFont(.labelStrong)
                    .foregroundStyle(BentoColor.ink)
                    .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(BentoColor.inkMuted)
                if store.snapshot?.attention == true {
                    BentoStatusDot(tone: .shu, pulse: !reduceMotion)
                }
            }
            .padding(.leading, BentoSpacing.s1)
            .padding(.trailing, BentoSpacing.s3)
            .padding(.vertical, BentoSpacing.s1)
            .background(BentoColor.raised, in: Capsule())
            .overlay(Capsule().strokeBorder(BentoColor.line))
            .contentShape(Capsule())
        }
        .buttonStyle(BentoPressStyle())
        .accessibilityLabel(Text(chipLabel))
        .accessibilityIdentifier("space-switcher")
    }

    private var chipLabel: String {
        let name = current.isPersonal ? String(localized: "Mi espacio") : spaceName(current.name)
        let label = String(localized: "Espacio actual: \(name). Cambiar de espacio")
        return store.snapshot?.attention == true ? String(localized: "\(label). Necesita tu atención") : label
    }

    private func bootstrap(_ space: SpaceResponse) -> some View {
        let progress = space.bootstrap.flatMap { $0.total > 0 ? Double($0.done) / Double($0.total) : nil }
        return VStack(alignment: .leading, spacing: BentoSpacing.s1) {
            Text(verbatim: space.bootstrapText)
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
            BentoProgressBar(progress: progress, height: 4)
        }
        .accessibilityElement(children: .combine)
    }

    private func notReadyText(_ name: String?) -> String {
        String(localized: "\(spaceName(name)) todavía no está listo en este teléfono.")
    }

    private func announce(_ notice: SpaceNotice?) {
        switch notice {
        case let .unavailable(name):
            snackbar.show(String(localized: "Ya no tienes acceso a \(spaceName(name)). Volviste a Mi espacio."))
            store.noticeShown()
        case let .cannotOpen(name):
            snackbar.show(String(localized: "No se pudo abrir \(spaceName(name)) en este teléfono."), tone: .danger)
            store.noticeShown()
        case .notReady, nil:
            break
        }
    }
}

// MARK: - Sheet

/// "Tus espacios": Mi espacio, the shared spaces, requests still under way and spaces that ended, then the ways to
/// get a new one.
struct SpaceSwitcherSheet: View {
    let onPeople: (String) -> Void
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var showsCreate = false
    @State private var join: SpaceJoinStart?
    @State private var dismissing: Set<String> = []
    @State private var selection = 0

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    if let services, let snapshot = services.spaces.snapshot {
                        content(services, snapshot)
                    } else {
                        BentoLoadingState()
                            .frame(maxWidth: .infinity, minHeight: 200)
                    }
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s4)
            }
            .background(BentoColor.surface)
            .navigationTitle("Tus espacios")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cerrar") { dismiss() }
                }
            }
            .refreshable { await services?.spaces.refresh() }
        }
        .bentoSheetStyle()
        .bentoHaptic(.segmentTick, trigger: selection)
        .sheet(isPresented: $showsCreate) {
            SpaceCreateSheet { created in
                showsCreate = false
                if let created, services?.spaces.select(created.id) == true { dismiss() }
            }
            .environment(\.collections, services)
        }
        .sheet(item: $join) { start in
            SpaceJoinSheet(start: start).environment(\.collections, services)
        }
    }

    @ViewBuilder
    private func content(_ services: CollectionsServices, _ snapshot: SpacesSnapshot) -> some View {
        let current = services.currentSpace.value
        let open = snapshot.shared.filter { !$0.hasEnded }
        let ended = snapshot.shared.filter(\.hasEnded)
        BentoSection {
            row(nil, title: String(localized: "Mi espacio"), supporting: String(localized: "Solo tuyo"),
                selected: current.isPersonal, attention: false) { choose(SpaceRef.personalID) }
            ForEach(open, id: \.id) { space in
                BentoRowDivider(inset: 66)
                row(space.ref, title: space.displayName, supporting: space.supportingText,
                    selected: space.id == current.id, attention: space.needsAttention) { choose(space.id) }
            }
            ForEach(snapshot.pendingJoins, id: \.id) { pending in
                BentoRowDivider(inset: 66)
                let name = spaceName(pending.space.name)
                Button { join = .join(pending) } label: {
                    HStack(spacing: 14) {
                        SpaceTile(name: pending.space.name, color: pending.space.color).opacity(0.55)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: String(localized: "\(name) · pendiente")).bentoFont(.body)
                                .foregroundStyle(BentoColor.ink)
                            Text(verbatim: pending.stateText).bentoFont(.metadata)
                                .foregroundStyle(BentoColor.inkMuted)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right").foregroundStyle(BentoColor.inkSubtle)
                    }
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.vertical, BentoSpacing.s3)
                    .contentShape(Rectangle())
                }
                .buttonStyle(CollectionsRowStyle())
            }
        }
        if !ended.isEmpty {
            BentoSection("Espacios que ya no tienes") {
                ForEach(Array(ended.enumerated()), id: \.element.id) { index, space in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    HStack(spacing: 14) {
                        SpaceTile(space.ref).saturation(0).opacity(0.6)
                        Text(verbatim: space.endedText)
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.inkMuted)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        BentoButton("Entendido", size: .small, isLoading: dismissing.contains(space.id)) {
                            dismissEnded(space.id)
                        }
                    }
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.vertical, BentoSpacing.s3)
                }
            }
        }
        VStack(spacing: 0) {
            if !current.isPersonal, open.contains(where: { $0.id == current.id }) {
                BentoSettingsRow("Personas y ajustes", icon: .people) { onPeople(current.id) }
                BentoRowDivider(inset: 56)
            }
            let full = snapshot.used >= snapshot.limit
            BentoSettingsRow("Crear un espacio compartido…", summary: full ? LocalizedStringKey(limitText(snapshot))
                : nil, icon: .add, showsChevron: false) { showsCreate = true }
                .bentoDisabled(!snapshot.canCreate || full)
            BentoRowDivider(inset: 56)
            BentoSettingsRow("Entrar con una invitación", icon: .link, showsChevron: false) { join = .paste }
        }
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay(BentoShape.card.strokeBorder(BentoColor.line))
    }

    private func row(_ ref: SpaceRef?, title: String, supporting: String, selected: Bool, attention: Bool,
                     action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 14) {
                SpaceTile(ref)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: title).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(2)
                    Text(verbatim: supporting).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
                Spacer(minLength: 0)
                if attention { BentoStatusDot(tone: .shu) }
                if selected {
                    Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(BentoColor.accent)
                        .transition(.scale.combined(with: .opacity))
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s3)
            .contentShape(Rectangle())
        }
        .buttonStyle(CollectionsRowStyle())
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityLabel(Text(verbatim: attention
                ? String(localized: "\(title). Necesita tu atención") : CollectionsFormat.pair(title, supporting)))
    }

    private func limitText(_ snapshot: SpacesSnapshot) -> String {
        String(localized: "Puedes tener hasta \(snapshot.limit) espacios compartidos, contando tus solicitudes.")
    }

    private func choose(_ id: String) {
        guard let services else { return }
        selection += 1
        if services.spaces.select(id) { dismiss() }
    }

    private func dismissEnded(_ id: String) {
        guard let services else { return }
        dismissing.insert(id)
        Task {
            switch await trySpace({ try await services.api.dismissSpace(spaceId: id) }) {
            case .success: await services.spaces.refresh()
            case .failure: snackbar.show(String(localized: "No se pudo quitar de la lista. Inténtalo de nuevo en un momento."))
            }
            dismissing.remove(id)
        }
    }
}

#Preview("Switcher chip") {
    SpaceTile(SpaceRef(id: "a", name: "Familia", color: "green"), size: 24)
        .padding()
}
