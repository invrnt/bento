import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

extension PersonResponse {
    var displayName: String { named ? (name ?? "") : String(localized: "Persona sin nombre") }
}

/// The face of a person cut from its cover photo, with some room around it (Android's face crop, margin 1.6).
struct FaceAvatar: View {
    let box: FaceBoxResponse?
    var size: CGFloat = 96
    @Environment(\.bentoImageLoader) private var loader
    @State private var image: UIImage?

    var body: some View {
        ZStack {
            BentoColor.sunken
            if let image, let box, box.box.count == 4 {
                crop(image, box: box.box).transition(.opacity)
            } else if box == nil {
                Image(systemName: "person.fill").font(.system(size: size * 0.4)).foregroundStyle(BentoColor.inkSubtle)
            }
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .accessibilityHidden(true)
        .task(id: box?.assetId) {
            guard let loader, let box else { return }
            let decoded = try? await loader.load(.thumbnail(box.assetId, size: .medium))
            withAnimation(.easeOut(duration: BentoDuration.fast)) { image = decoded?.uiImage }
        }
    }

    /// Scales the photo so the face box (fractions of the photo) times 1.6 fills the circle, centred on the face.
    private func crop(_ image: UIImage, box: [Double]) -> some View {
        let width = image.size.width
        let height = image.size.height
        let face = max(box[2] * width, box[3] * height) * 1.6
        let scale = size / max(face, 1)
        let centreX = (box[0] + box[2] / 2) * width * scale
        let centreY = (box[1] + box[3] / 2) * height * scale
        return Image(uiImage: image).resizable()
            .frame(width: width * scale, height: height * scale)
            .offset(x: size / 2 - centreX, y: size / 2 - centreY)
            .frame(width: size, height: size, alignment: .topLeading)
    }
}

@MainActor
@Observable
final class PeopleModel {
    private(set) var state: Loadable<PeopleListResponse> = .loading
    var showsHidden = false

    func load(_ api: BentoEndpoints) async {
        do {
            state = .ready(try await api.listPeople(hidden: showsHidden ? true : nil))
        } catch is CancellationError {
        } catch {
            if state.value == nil { state = .failed(APIProblem(error)) }
        }
    }
}

/// "Personas": the faces the desktop found, as a grid of circles (personal space only).
struct PeopleScreen: View {
    @Environment(\.collections) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var model = PeopleModel()

    var body: some View {
        CollectionsPage {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                switch model.state {
                case .loading:
                    grid {
                        ForEach(0..<9, id: \.self) { _ in
                            Circle().fill(BentoColor.sunken).frame(width: 96, height: 96)
                        }
                    }
                case .failed:
                    BentoErrorState("No se pudieron cargar las personas.") { reload() }
                case let .ready(list):
                    status(list.status)
                    if list.items.isEmpty && list.status.enabled {
                        BentoEmptyState("Todavía no hay personas",
                                        message: "Las personas las encuentra Bento en el escritorio. Aparecerán aquí cuando tu computador revise tus fotos.",
                                        icon: .people) {}
                    } else {
                        grid {
                            ForEach(list.items) { person in
                                NavigationLink(value: AppRoute.collections(.person(person.id))) {
                                    VStack(spacing: BentoSpacing.s2) {
                                        FaceAvatar(box: person.cover)
                                            .opacity(person.hidden ? 0.45 : 1)
                                        Text(verbatim: person.named ? person.displayName : String(localized: "Añadir nombre"))
                                            .bentoFont(person.named ? .labelStrong : .label)
                                            .foregroundStyle(person.named ? BentoColor.ink : BentoColor.accent)
                                            .lineLimit(1)
                                        Text(verbatim: String(localized: "\(person.photoCount) fotos"))
                                            .bentoFont(.caption).foregroundStyle(BentoColor.inkMuted)
                                    }
                                    .accessibilityElement(children: .combine)
                                    .accessibilityLabel(Text(verbatim: person.named
                                        ? String(localized: "Ver las fotos de \(person.displayName)")
                                        : String(localized: "Persona sin nombre, \(person.photoCount) fotos")))
                                }
                                .buttonStyle(BentoPressStyle())
                                .transition(.bentoPop(reduceMotion: reduceMotion))
                            }
                        }
                    }
                }
            }
            .padding(.top, BentoSpacing.s4)
        }
        .navigationTitle("Personas")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Toggle("Mostrar personas ocultas", isOn: Binding(get: { model.showsHidden }, set: {
                        model.showsHidden = $0
                        reload()
                    }))
                } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel(Text("Más acciones"))
            }
        }
        .refreshable { if let services { await model.load(services.api) } }
        .task(id: services?.live.version(.people)) { reload() }
    }

    @ViewBuilder
    private func status(_ status: PeopleStatusResponse) -> some View {
        if !status.enabled {
            BentoCallout(tone: .neutral, title: "Personas está apagado",
                         message: "Puedes encenderlo en Ajustes de Bento en tu computador.", icon: .info) { EmptyView() }
        } else if status.photos > 0 && status.analyzed < status.photos {
            VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                Text(verbatim: String(localized: "Revisando tus fotos · \(CollectionsFormat.count(status.analyzed)) de \(CollectionsFormat.count(status.photos))"))
                    .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                BentoProgressBar(progress: Double(status.analyzed) / Double(status.photos), height: 4)
            }
        }
    }

    private func grid<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 100), spacing: BentoSpacing.s4)], spacing: BentoSpacing.s5,
                  content: content)
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services.api) }
    }
}

/// A person: their photos, name, merge, hide and "No es X" on selected photos (Android's `PersonScreen`).
struct PersonScreen: View {
    let personID: String
    @Environment(\.collections) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var person: Loadable<PersonResponse> = .loading
    @State private var gone = false
    @State private var pager: CursorPager<GridAsset>?
    @State private var actions: CollectionMediaActions?
    @State private var selection = GridSelection()
    @State private var naming = false
    @State private var merging = false

    var body: some View {
        Group {
            if gone {
                BentoEmptyState("Esta persona ya no está",
                                message: "Puede que se haya unido con otra o que sus fotos se hayan borrado.",
                                icon: .people) {}
                    .frame(maxHeight: .infinity)
            } else if let pager, let actions, let value = person.value {
                MediaGridView(pager: pager, selection: selection, actions: actions, context: .person(personID)) {
                    header(value)
                } empty: {
                    BentoEmptyState("Sin fotos", message: "Ya no hay fotos de esta persona.", icon: .photos) {}
                }
                .mediaActionsHost(actions)
                .safeAreaInset(edge: .top) {
                    if selection.active && !selection.ids.isEmpty {
                        BentoButton(LocalizedStringKey(value.named ? String(localized: "No es \(value.displayName)")
                                        : String(localized: "No es esta persona")),
                                    icon: .remove, variant: .secondary) { notThisPerson(value) }
                            .padding(.vertical, BentoSpacing.s2)
                    }
                }
            } else if case let .failed(problem) = person {
                BentoErrorState(LocalizedStringKey(problem.message)) { Task { await load() } }
                    .frame(maxHeight: .infinity)
            } else {
                BentoLoadingState().frame(maxHeight: .infinity)
            }
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(Text(verbatim: person.value?.displayName ?? ""))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { toolbar }
        .task { await setUp() }
        .task(id: services?.live.version(.people)) { await load() }
        .sheet(isPresented: $naming) {
            AlbumNameSheet(title: "Cambiar nombre", action: "Guardar", initial: person.value?.name ?? "",
                           field: "Nombre") { name in
                guard await patch(PersonPatchRequest(name: name)) != nil else {
                    return String(localized: "No se pudo cambiar el nombre. Inténtalo otra vez.")
                }
                snackbar.show(String(localized: "Ahora es \(name)"))
                return nil
            }
        }
        .sheet(isPresented: $merging) {
            MergePersonSheet(personID: personID) { target in
                merging = false
                merge(into: target)
            }
        }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .topBarTrailing) {
            if selection.active {
                Button("Listo") { selection.end() }
            } else if let value = person.value {
                Menu {
                    Button("Seleccionar", systemImage: "checkmark.circle") { selection.begin() }
                    Button(value.named ? "Cambiar nombre" : "Añadir nombre", systemImage: "pencil") { naming = true }
                    Button("Unir con…", systemImage: CollectionsSymbol.merge.rawValue) { merging = true }
                    Button(value.hidden ? "Mostrar" : "Ocultar", systemImage: value.hidden ? "eye" : "eye.slash") {
                        toggleHidden(value)
                    }
                } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel(Text("Más acciones"))
            }
        }
    }

    private func header(_ value: PersonResponse) -> some View {
        HStack(spacing: BentoSpacing.s4) {
            FaceAvatar(box: value.cover, size: 72)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: value.displayName).bentoFont(.pageTitle)
                Text(verbatim: String(localized: "\(value.photoCount) fotos")).bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
            }
            Spacer()
        }
        .bentoGutters()
        .padding(.vertical, BentoSpacing.s3)
    }

    private func setUp() async {
        guard let services, pager == nil else { return }
        let next = MediaFeeds.pager(MediaFeeds.timeline(services.api, filter: "person:\(personID)", space: nil))
        let made = CollectionMediaActions(services: services, snackbar: snackbar)
        made.pager = next
        pager = next
        actions = made
        await load()
    }

    private func load() async {
        guard let services else { return }
        do {
            person = .ready(try await services.api.personDetail(id: personID))
        } catch is CancellationError {
        } catch {
            if APIError.from(error)?.problem?.status == 404 { gone = true } else if person.value == nil {
                person = .failed(APIProblem(error))
            }
        }
    }

    private func patch(_ body: PersonPatchRequest) async -> PersonResponse? {
        guard let services else { return nil }
        guard let next = try? await services.api.updatePerson(id: personID, body: body) else { return nil }
        person = .ready(next)
        services.invalidations.invalidate(.people)
        return next
    }

    private func toggleHidden(_ value: PersonResponse) {
        Task {
            guard await patch(PersonPatchRequest(hidden: !value.hidden)) != nil else { return }
            if !value.hidden {
                snackbar.showUndo(value.named ? String(localized: "\(value.displayName) ya no se muestra")
                    : String(localized: "Persona oculta")) {
                    Task { _ = await patch(PersonPatchRequest(hidden: false)) }
                }
            }
        }
    }

    private func merge(into target: PersonResponse) {
        guard let services else { return }
        Task {
            do {
                _ = try await services.api.mergePerson(id: personID, body: PersonMergeRequest(into: target.id))
                services.invalidations.invalidate(.people, .timeline)
                if person.value?.named == true && target.named {
                    snackbar.showUndo(String(localized: "Unidas")) {
                        Task {
                            _ = try? await services.api.unmergePerson(id: personID)
                            services.invalidations.invalidate(.people)
                        }
                    }
                } else {
                    snackbar.show(String(localized: "Unidas"))
                }
                gone = true
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    /// Removes this person's faces from the selected photos, with undo.
    private func notThisPerson(_ value: PersonResponse) {
        guard let services else { return }
        let assets = Array(selection.ids)
        selection.end()
        Task {
            var faces: [String] = []
            for assetID in assets {
                if let found = try? await services.api.photoFaces(assetId: assetID) {
                    faces += found.items.filter { $0.personId == personID }.map { "\(assetID):\($0.idx)" }
                }
            }
            guard !faces.isEmpty else {
                snackbar.show(String(localized: "En esas fotos no hay ninguna cara de esta persona."))
                return
            }
            do {
                _ = try await services.api.removeFaces(id: personID, body: PersonFacesRequest(faces: faces))
                pager?.remove(ids: Set(assets))
                services.invalidations.invalidate(.people)
                let text = value.named ? String(localized: "Quitadas \(assets.count) fotos de \(value.displayName)")
                    : String(localized: "Quitadas \(assets.count) fotos de esta persona")
                snackbar.showUndo(text) {
                    Task {
                        _ = try? await services.api.restoreFaces(id: personID, body: PersonFacesRequest(faces: faces))
                        services.invalidations.invalidate(.people)
                        await pager?.refresh()
                    }
                }
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }
}

/// "Unir con otra persona": pick who this person really is, then confirm.
private struct MergePersonSheet: View {
    let personID: String
    let onPick: (PersonResponse) -> Void
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @State private var model = PeopleModel()
    @State private var confirming: PersonResponse?

    var body: some View {
        NavigationStack {
            ScrollView {
                switch model.state {
                case .loading: BentoLoadingState().frame(minHeight: 200)
                case .failed: BentoErrorState("No se pudieron cargar las personas.") { reload() }
                case let .ready(list):
                    let others = list.items.filter { $0.id != personID }
                    if others.isEmpty {
                        Text("No hay otras personas.").foregroundStyle(BentoColor.inkMuted).padding()
                    }
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 90), spacing: BentoSpacing.s3)],
                              spacing: BentoSpacing.s4) {
                        ForEach(others) { person in
                            Button { confirming = person } label: {
                                VStack(spacing: BentoSpacing.s1) {
                                    FaceAvatar(box: person.cover, size: 72)
                                    Text(verbatim: person.displayName).bentoFont(.label).lineLimit(1)
                                }
                            }
                            .buttonStyle(BentoPressStyle())
                        }
                    }
                    .padding(BentoSpacing.s4)
                }
            }
            .navigationTitle("Unir con otra persona")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancelar") { dismiss() } } }
        }
        .bentoSheetStyle()
        .task { reload() }
        .confirmationDialog(confirming.map { String(localized: "¿Unir con \($0.displayName)?") } ?? "",
                            isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
                            titleVisibility: .visible, presenting: confirming) { target in
            Button("Unir") { onPick(target) }
        } message: { _ in
            Text("Verás todas sus fotos juntas.")
        }
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services.api) }
    }
}
