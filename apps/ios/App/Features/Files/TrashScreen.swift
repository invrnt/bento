import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Papelera (Android's TrashRoute): what was deleted, with the days left before it goes for good, restore (with
/// `Deshacer`), delete forever, select several, and `Vaciar papelera` after a confirmation that says how much goes.
/// In a shared space only whoever added an item or the organizer can delete it; the engine keeps the rest and the
/// message says how many stayed.
struct TrashScreen: View {
    let services: FilesServices?

    var body: some View {
        if let services {
            TrashList(services: services)
                .filesEnvironment(services)
                .id(services.space.value.id)
        } else {
            BentoErrorState("No pudimos abrir la papelera.")
        }
    }
}

private struct TrashList: View {
    let services: FilesServices
    @State private var pager: CursorPager<TrashItemResponse>
    @State private var selection: Set<String> = []
    @State private var selecting = false
    @State private var confirmPurge: [TrashItemResponse]?
    @State private var confirmEmpty = false
    @State private var summary: (count: Int, bytes: Int)?
    @State private var liveSeen: Int?
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let space: SpaceRef

    init(services: FilesServices) {
        self.services = services
        let api = services.api
        let wire = services.space.wire()
        space = services.space.value
        _pager = State(initialValue: CursorPager(pageSize: PageSizes.list) { cursor, limit in
            let page = try await api.listTrash(cursor: cursor, limit: limit, space: wire)
            return CursorPage(items: page.items, nextCursor: page.nextCursor)
        })
    }

    var body: some View {
        Group {
            if !pager.loadedOnce, case .failed = pager.phase {
                BentoErrorState("No pudimos abrir la papelera.") { Task { await pager.refresh() } }
            } else if !pager.loadedOnce {
                FilesSkeleton(layout: .list).padding(BentoSpacing.s4)
            } else if pager.items.isEmpty {
                ScrollView {
                    BentoEmptyState("La papelera está vacía",
                                    message: "Lo que elimines se queda aquí 30 días antes de borrarse para siempre.",
                                    icon: .trash)
                        .bentoAppear()
                        .padding(.top, BentoSpacing.s6)
                        .bentoGutters()
                }
                .refreshable { await pager.refresh() }
            } else {
                list
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(Text("Papelera"))
        .navigationBarTitleDisplayMode(.large)
        .toolbar { toolbar }
        .safeAreaInset(edge: .bottom) {
            if selecting { selectionBar.transition(.bentoSlideUp(reduceMotion: reduceMotion)) }
        }
        .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: selecting)
        .task { await pager.loadFirstPage() }
        .task(id: services.live.version(.trash)) {
            let version = services.live.version(.trash)
            if liveSeen != nil, liveSeen != version { await pager.refresh() }
            liveSeen = version
        }
        .confirmationDialog(Text("¿Eliminar para siempre?"), isPresented: Binding(
            get: { confirmPurge != nil }, set: { if !$0 { confirmPurge = nil } }
        ), titleVisibility: .visible, presenting: confirmPurge) { items in
            Button("Eliminar para siempre", role: .destructive) { purge(items) }
            Button("Cancelar", role: .cancel) {}
        } message: { _ in
            Text(space.isPersonal ? "Se borrará de tu nube y de todos tus dispositivos. No se puede deshacer."
                : "Desaparecerá para siempre para todas las personas de \(space.name ?? ""). No se puede deshacer.")
        }
        .confirmationDialog(Text("¿Vaciar la papelera?"), isPresented: $confirmEmpty, titleVisibility: .visible) {
            Button("Vaciar papelera", role: .destructive) { empty() }
                .disabled(summary == nil)
            Button("Cancelar", role: .cancel) {}
        } message: {
            if let summary {
                Text("Se eliminarán para siempre \(summary.count) elementos (\(FileSizes.format(summary.bytes))). No se puede deshacer.")
            } else {
                Text("Contando lo que se eliminará…")
            }
        }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        if !pager.items.isEmpty {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if selecting {
                    Button(selection.count == pager.items.count ? "Ninguno" : "Seleccionar todo") {
                        withBentoAnimation(.state) {
                            selection = selection.count == pager.items.count ? [] : Set(pager.items.map(\.id))
                        }
                    }
                    Button("Listo") { endSelection() }.fontWeight(.semibold)
                } else {
                    Button("Seleccionar") { withBentoAnimation(.state) { selecting = true } }
                    Button("Vaciar papelera", role: .destructive) { askEmpty() }
                        .tint(BentoColor.dangerInk)
                        .accessibilityIdentifier("trash-empty")
                }
            }
        }
    }

    private var list: some View {
        List {
            ForEach(pager.items) { item in
                row(item)
                    .listRowInsets(EdgeInsets(top: 0, leading: BentoSpacing.s4, bottom: 0, trailing: BentoSpacing.s4))
                    .listRowBackground(selection.contains(item.id) ? BentoColor.accentSoft : BentoColor.raised)
                    .swipeActions(edge: .leading, allowsFullSwipe: true) {
                        Button { restore([item]) } label: {
                            Label("Restaurar", systemImage: BentoIcon.undo.systemName)
                        }
                        .tint(BentoColor.accent)
                    }
                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                        Button(role: .destructive) { confirmPurge = [item] } label: {
                            Label("Eliminar para siempre", systemImage: BentoIcon.delete.systemName)
                        }
                    }
                    .contextMenu {
                        Button { restore([item]) } label: {
                            Label("Restaurar", systemImage: BentoIcon.undo.systemName)
                        }
                        Button(role: .destructive) { confirmPurge = [item] } label: {
                            Label("Eliminar para siempre", systemImage: BentoIcon.delete.systemName)
                        }
                    }
                    .onAppear { pager.loadMoreIfNeeded(after: item) }
            }
            if pager.phase == .loadingMore {
                HStack { Spacer(); ProgressView(); Spacer() }.listRowBackground(Color.clear)
            }
        }
        .listStyle(.insetGrouped)
        .scrollContentBackground(.hidden)
        .refreshable { await pager.refresh() }
        .accessibilityIdentifier("trash-list")
    }

    private func row(_ item: TrashItemResponse) -> some View {
        let selected = selection.contains(item.id)
        return Button {
            if selecting {
                withBentoAnimation(.state) {
                    if selected { selection.remove(item.id) } else { selection.insert(item.id) }
                }
            }
        } label: {
            HStack(spacing: 14) {
                if selecting {
                    BentoSelectionCheck(isSelected: selected)
                        .transition(reduceMotion ? .opacity : .scale(scale: 0.6).combined(with: .opacity))
                }
                TrashThumb(item: item)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: item.name).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(2)
                    Text(verbatim: supporting(item)).bentoFont(.metadata)
                        .foregroundStyle((TrashDays.left(item.purgeAt) ?? 30) <= 2 ? BentoColor.warningInk
                            : BentoColor.inkMuted)
                        .lineLimit(2)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if !selecting {
                    Button { restore([item]) } label: {
                        Text("Restaurar").bentoFont(.labelStrong).foregroundStyle(BentoColor.accentInk)
                    }
                    .buttonStyle(.borderless)
                }
            }
            .frame(minHeight: 64)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text("Restaurar")) { restore([item]) }
        .accessibilityAction(named: Text("Eliminar para siempre")) { confirmPurge = [item] }
    }

    private func supporting(_ item: TrashItemResponse) -> String {
        var parts: [String] = []
        if let days = TrashDays.label(item.purgeAt) { parts.append(days) }
        if item.type != "folder" { parts.append(FileSizes.format(item.sizeBytes)) }
        if !space.isPersonal, let who = item.deletedBy?.name { parts.append(who) }
        return parts.joined(separator: " · ")
    }

    private var selectionBar: some View {
        let chosen = pager.items.filter { selection.contains($0.id) }
        return HStack(spacing: BentoSpacing.s2) {
            BentoButton("Restaurar", icon: .undo, variant: .secondary, fullWidth: true) { restore(chosen) }
                .bentoDisabled(chosen.isEmpty)
            BentoButton("Eliminar para siempre", icon: .delete, variant: .danger, fullWidth: true) {
                confirmPurge = chosen
            }
            .bentoDisabled(chosen.isEmpty)
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.raised.shadow(.drop(radius: 8, y: -2)))
    }

    // MARK: Actions

    private func endSelection() {
        withBentoAnimation(.state) {
            selecting = false
            selection = []
        }
    }

    /// Restoring is reversible too: `Deshacer` sends it back to the trash.
    private func restore(_ items: [TrashItemResponse]) {
        guard !items.isEmpty else { return }
        endSelection()
        let ids = Set(items.map(\.id))
        withBentoAnimation(.settle) { pager.remove(ids: ids) }
        let repository = services.repository
        Task {
            do {
                try await repository.restore(items.map(\.id))
                snackbar.showUndo(String(localized: "Se restauró en su lugar")) {
                    Task {
                        for item in items { try? await repository.retrash(id: item.id, type: item.type) }
                    }
                }
            } catch {
                await pager.refresh()
                snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
            }
        }
    }

    private func purge(_ items: [TrashItemResponse]) {
        confirmPurge = nil
        endSelection()
        let ids = Set(items.map(\.id))
        withBentoAnimation(.settle) { pager.remove(ids: ids) }
        Task {
            do {
                let kept = try await services.repository.purge(Array(ids))
                report(kept: kept, done: String(localized: "Se eliminó para siempre"))
            } catch {
                await pager.refresh()
                if APIError.from(error)?.code == "space_purge_not_allowed" {
                    report(kept: items.count, done: "")
                } else {
                    snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."),
                                  tone: .danger)
                }
            }
        }
    }

    private func askEmpty() {
        summary = nil
        confirmEmpty = true
        Task { summary = try? await services.repository.trashSummary(space: space) }
    }

    private func empty() {
        Task {
            do {
                let kept = try await services.repository.emptyTrash(space: space)
                await pager.refresh()
                report(kept: kept, done: String(localized: "La papelera quedó vacía"))
            } catch {
                snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
            }
        }
    }

    private func report(kept: Int, done: String) {
        if kept > 0 {
            Task { await pager.refresh() }
            snackbar.show(String(localized: "\(kept) elementos siguen en la papelera: solo puede eliminarlos quien los añadió o quien organiza el espacio."))
        } else {
            snackbar.show(done, tone: .success)
        }
    }
}

private struct TrashThumb: View {
    let item: TrashItemResponse

    var body: some View {
        let kind: BentoFileKind = item.type == "folder" ? .folder : FileKinds.fileKind(mime: nil, name: item.name)
        if item.thumbnailUrl != nil, item.type != "folder" {
            BentoAsyncImage(.thumbnail(item.id)) { phase in
                if case let .success(image) = phase {
                    BentoThumbnail(image: image)
                } else {
                    BentoThumbnail(image: nil)
                }
            }
            .frame(width: 40, height: 40)
            .clipShape(BentoShape.rounded(BentoRadius.md))
            .saturation(0.6)
        } else {
            BentoKindIcon(kind, size: 40)
        }
    }
}
