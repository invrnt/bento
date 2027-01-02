import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

extension PersonResponse {
    var isPet: Bool { kind != "person" }

    var displayName: String {
        if named { return name ?? "" }
        return isPet ? String(localized: "Mascota sin nombre") : String(localized: "Persona sin nombre")
    }
}

/// What "Personas y mascotas" shows; the choice is offered only while there are both.
enum PeopleFilter: Hashable {
    case all, people, pets

    func shows(pet: Bool) -> Bool {
        switch self {
        case .all: true
        case .people: !pet
        case .pets: pet
        }
    }
}

struct PeopleSection: Identifiable {
    enum Kind: Hashable { case people, pets, unnamed }

    let id: Kind
    let items: [PersonResponse]

    var title: LocalizedStringKey {
        switch id {
        case .people: "Personas"
        case .pets: "Mascotas"
        case .unnamed: "Personas sin nombre"
        }
    }

    /// Named people, pets (named first) and unnamed people, each in the engine's order and without the empty ones.
    static func sections(_ items: [PersonResponse], filter: PeopleFilter) -> [PeopleSection] {
        let shown = items.filter { filter.shows(pet: $0.isPet) }
        let people = shown.filter { !$0.isPet }
        let pets = shown.filter(\.isPet)
        return [
            PeopleSection(id: .people, items: people.filter(\.named)),
            PeopleSection(id: .pets, items: pets.filter(\.named) + pets.filter { !$0.named }),
            PeopleSection(id: .unnamed, items: people.filter { !$0.named })
        ].filter { !$0.items.isEmpty }
    }
}

/// A person's face or a whole pet, cut from the cover photo and kept inside it. People are round (margin 1.6) and pets
/// are rounded squares (margin 1.08), as on Android.
struct FaceAvatar: View {
    let box: FaceBoxResponse?
    var size: CGFloat = 96
    var pet = false
    @Environment(\.bentoImageLoader) private var loader
    @State private var image: UIImage?

    var body: some View {
        ZStack {
            BentoColor.sunken
            if let image, let box, box.box.count == 4 {
                crop(image, box: box.box).transition(.opacity)
            } else if box == nil {
                (pet ? CollectionsSymbol.paw : .person).image
                    .font(.system(size: size * 0.4)).foregroundStyle(BentoColor.inkSubtle)
            }
        }
        .frame(width: size, height: size)
        .clipShape(shape)
        .accessibilityHidden(true)
        .task(id: box?.assetId) {
            guard let loader, let box else { return }
            let decoded = try? await loader.load(.thumbnail(box.assetId, size: .medium))
            withAnimation(.easeOut(duration: BentoDuration.fast)) { image = decoded?.uiImage }
        }
    }

    private var shape: AnyShape {
        pet ? AnyShape(BentoShape.rounded(size >= 72 ? BentoRadius.lg : BentoRadius.md)) : AnyShape(Circle())
    }

    /// Scales the photo so the square around the box (fractions of the photo) fills the avatar.
    private func crop(_ image: UIImage, box: [Double]) -> some View {
        let width = image.size.width
        let height = image.size.height
        let boxWidth = CGFloat(box[2]) * width
        let boxHeight = CGFloat(box[3]) * height
        let margin: CGFloat = pet ? 1.08 : 1.6
        let side = max(min(max(boxWidth, boxHeight) * margin, width, height), 1)
        let centreX = CGFloat(box[0]) * width + boxWidth / 2
        let centreY = CGFloat(box[1]) * height + boxHeight / 2
        let left = min(max(centreX - side / 2, 0), max(width - side, 0))
        let top = min(max(centreY - side / 2, 0), max(height - side, 0))
        let scale = size / side
        return Image(uiImage: image).resizable()
            .frame(width: width * scale, height: height * scale)
            .offset(x: -left * scale, y: -top * scale)
            .frame(width: size, height: size, alignment: .topLeading)
    }
}

@MainActor
@Observable
final class PeopleModel {
    private(set) var state: Loadable<PeopleListResponse> = .loading
    var showsHidden = false
    var filter = PeopleFilter.all

    func load(_ api: BentoEndpoints) async {
        do {
            state = .ready(try await api.listPeople(hidden: showsHidden ? true : nil))
        } catch is CancellationError {
        } catch {
            if state.value == nil { state = .failed(APIProblem(error)) }
        }
    }
}

/// "Personas y mascotas": the question of the moment, then named people, pets and unnamed people (personal space only).
struct PeopleScreen: View {
    @Environment(\.collections) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var model = PeopleModel()
    @State private var questions = PeopleQuestionsModel()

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
                    BentoErrorState("No se pudieron cargar las personas y mascotas.") { reload() }
                case let .ready(list):
                    status(list.status)
                    if list.items.isEmpty && list.status.enabled {
                        BentoEmptyState("Todavía no hay personas ni mascotas",
                                        message: "Las encuentra Bento en el escritorio. Aparecerán aquí cuando tu computador revise tus fotos.",
                                        icon: .people) {}
                    } else {
                        people(list.items)
                    }
                }
            }
            .padding(.top, BentoSpacing.s4)
        }
        .navigationTitle("Personas y mascotas")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Toggle("Mostrar personas y mascotas ocultas", isOn: Binding(get: { model.showsHidden }, set: {
                        model.showsHidden = $0
                        reload()
                    }))
                } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel(Text("Más acciones"))
            }
        }
        .refreshable {
            if let services {
                await model.load(services.api)
                await questions.load(services.api)
            }
        }
        .task(id: services?.live.version(.people)) { reload() }
    }

    @ViewBuilder
    private func people(_ items: [PersonResponse]) -> some View {
        let both = items.contains(where: \.isPet) && items.contains { !$0.isPet }
        let filter = both ? model.filter : .all
        if both {
            BentoSegmentedControl([BentoSegment(PeopleFilter.all, title: "Todo"),
                                   BentoSegment(PeopleFilter.people, title: "Personas"),
                                   BentoSegment(PeopleFilter.pets, title: "Mascotas")], selection: $model.filter)
        }
        if let services, let question = questions.question, filter.shows(pet: question.suggestion.isPet) {
            PeopleQuestionCard(question: question) { same in
                questions.answer(question.suggestion, same: same, services: services, snackbar: snackbar)
            } onLater: {
                questions.later(question.suggestion)
            }
            .transition(.opacity)
        }
        ForEach(PeopleSection.sections(items, filter: filter)) { section in
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                Text(section.title)
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                grid {
                    ForEach(section.items) { person in
                        NavigationLink(value: AppRoute.collections(.person(person.id))) { tile(person) }
                            .buttonStyle(BentoPressStyle())
                            .transition(.bentoPop(reduceMotion: reduceMotion))
                    }
                }
            }
            .padding(.top, BentoSpacing.s2)
        }
    }

    private func tile(_ person: PersonResponse) -> some View {
        VStack(spacing: BentoSpacing.s2) {
            FaceAvatar(box: person.cover, pet: person.isPet)
                .opacity(person.hidden ? 0.45 : 1)
            Text(verbatim: tileName(person))
                .bentoFont(person.named ? .labelStrong : .label)
                .foregroundStyle(person.named ? BentoColor.ink : BentoColor.accent)
                .multilineTextAlignment(.center)
                .lineLimit(person.named ? 1 : 2)
            Text(verbatim: String(localized: "\(person.photoCount) fotos"))
                .bentoFont(.caption).foregroundStyle(BentoColor.inkMuted)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Text(verbatim: tileLabel(person)))
    }

    private func tileName(_ person: PersonResponse) -> String {
        if person.named { return person.displayName }
        return person.isPet ? String(localized: "¿Cómo se llama?") : String(localized: "Añadir nombre")
    }

    private func tileLabel(_ person: PersonResponse) -> String {
        if person.named { return String(localized: "Ver las fotos de \(person.displayName)") }
        return person.isPet ? String(localized: "Mascota sin nombre, \(person.photoCount) fotos")
            : String(localized: "Persona sin nombre, \(person.photoCount) fotos")
    }

    @ViewBuilder
    private func status(_ status: PeopleStatusResponse) -> some View {
        if !status.enabled {
            BentoCallout(tone: .neutral, title: "Personas y mascotas está apagado",
                         message: "Puedes encenderlo en Ajustes de Bento en tu computador.", icon: .info) { EmptyView() }
        } else if status.photos > 0 && status.analyzed < status.photos {
            progress(String(localized: "Revisando tus fotos · \(CollectionsFormat.count(status.analyzed)) de \(CollectionsFormat.count(status.photos))"),
                     Double(status.analyzed) / Double(status.photos))
        } else if status.petsAnalyzed > 0 && status.petsAnalyzed < status.photos {
            progress(String(localized: "Buscando mascotas en tus fotos · \(CollectionsFormat.count(status.petsAnalyzed)) de \(CollectionsFormat.count(status.photos))"),
                     Double(status.petsAnalyzed) / Double(status.photos))
        }
    }

    private func progress(_ text: String, _ value: Double) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s1) {
            Text(verbatim: text).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            BentoProgressBar(progress: value, height: 4)
        }
    }

    private func grid<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 100), spacing: BentoSpacing.s4)], spacing: BentoSpacing.s5,
                  content: content)
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services.api) }
        Task { await questions.load(services.api) }
    }
}

/// A name that another one of the same kind already has.
private struct SameName {
    let name: String
    let other: PersonResponse
}

/// A person or a pet: their photos, name, merge, hide and "No es X" on selected photos (Android's `PersonScreen`).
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
    /// Naming or hiding an unnamed group gives it a new id, which the engine answers with.
    @State private var followedID: String?
    /// Waits for the name sheet to close before it is asked about.
    @State private var foundSameName: SameName?
    @State private var sameName: SameName?

    private var currentID: String { followedID ?? personID }
    private var isPet: Bool { person.value?.isPet ?? false }

    var body: some View {
        Group {
            if gone {
                BentoEmptyState(isPet ? "No encontramos esta mascota" : "Esta persona ya no está",
                                message: "Puede que se haya unido con otra o que sus fotos se hayan borrado.",
                                icon: .people) {}
                    .frame(maxHeight: .infinity)
            } else if let pager, let actions, let value = person.value {
                MediaGridView(pager: pager, selection: selection, actions: actions, context: .person(currentID)) {
                    header(value)
                } empty: {
                    BentoEmptyState("Sin fotos", message: value.isPet ? "Ya no hay fotos de esta mascota."
                                        : "Ya no hay fotos de esta persona.", icon: .photos) {}
                }
                .id(currentID)
                .mediaActionsHost(actions)
                .safeAreaInset(edge: .top) {
                    if selection.active && !selection.ids.isEmpty {
                        BentoButton(notThisTitle(value), icon: .remove, variant: .secondary) { notThisPerson(value) }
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
        .sheet(isPresented: $naming, onDismiss: {
            sameName = foundSameName
            foundSameName = nil
        }, content: {
            AlbumNameSheet(title: nameTitle, action: "Guardar", initial: person.value?.name ?? "",
                           field: "Nombre", prompt: nil) { name in
                if let twin = await namesake(name) {
                    foundSameName = SameName(name: name, other: twin)
                    return nil
                }
                return await rename(name) ? nil : String(localized: "No se pudo cambiar el nombre. Inténtalo otra vez.")
            }
        })
        .sheet(isPresented: $merging) {
            MergePersonSheet(personID: currentID, pets: isPet) { target in
                merging = false
                merge(into: target)
            }
        }
        .confirmationDialog(sameName.map { String(localized: "Ya tienes a \($0.name). ¿Es la misma?") } ?? "",
                            isPresented: Binding(get: { sameName != nil }, set: { if !$0 { sameName = nil } }),
                            titleVisibility: .visible, presenting: sameName) { found in
            Button("Sí, unirlas") { merge(into: found.other) }
            Button("No, es otra") {
                Task {
                    if !(await rename(found.name)) {
                        snackbar.show(String(localized: "No se pudo cambiar el nombre. Inténtalo otra vez."),
                                      tone: .danger)
                    }
                }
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
                    Button(hideTitle(value), systemImage: value.hidden ? "eye" : "eye.slash") {
                        toggleHidden(value)
                    }
                } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel(Text("Más acciones"))
            }
        }
    }

    private var nameTitle: LocalizedStringKey {
        isPet && person.value?.named == false ? "Ponle nombre a tu mascota" : "Cambiar nombre"
    }

    private func hideTitle(_ value: PersonResponse) -> LocalizedStringKey {
        if value.hidden { return "Mostrar" }
        return value.isPet && !value.named ? "No es una mascota" : "Ocultar"
    }

    private func notThisTitle(_ value: PersonResponse) -> LocalizedStringKey {
        if value.named { return "No es \(value.displayName)" }
        return value.isPet ? "No es esta mascota" : "No es esta persona"
    }

    private func header(_ value: PersonResponse) -> some View {
        HStack(spacing: BentoSpacing.s4) {
            FaceAvatar(box: value.cover, size: 72, pet: value.isPet)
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
        let next = photos(services)
        let made = CollectionMediaActions(services: services, snackbar: snackbar)
        made.pager = next
        pager = next
        actions = made
        await load()
    }

    private func photos(_ services: CollectionsServices) -> CursorPager<GridAsset> {
        MediaFeeds.pager(MediaFeeds.timeline(services.api, filter: "person:\(currentID)", space: nil))
    }

    /// Shows what the engine answered and, when its id changed, asks for the photos with the new one.
    private func show(_ next: PersonResponse) {
        person = .ready(next)
        guard let services, next.id != currentID else { return }
        followedID = next.id
        let feed = photos(services)
        actions?.pager = feed
        pager = feed
    }

    private func load() async {
        guard let services, !gone else { return }
        let id = currentID
        do {
            let next = try await services.api.personDetail(id: id)
            if id == currentID && !gone { show(next) }
        } catch is CancellationError {
        } catch {
            guard id == currentID else { return }
            if APIError.from(error)?.problem?.status == 404 { gone = true } else if person.value == nil {
                person = .failed(APIProblem(error))
            }
        }
    }

    private func patch(_ body: PersonPatchRequest) async -> PersonResponse? {
        guard let services else { return nil }
        guard let next = try? await services.api.updatePerson(id: currentID, body: body) else { return nil }
        show(next)
        services.invalidations.invalidate(.people)
        return next
    }

    private func rename(_ name: String) async -> Bool {
        guard await patch(PersonPatchRequest(name: name)) != nil else { return false }
        snackbar.show(String(localized: "Ahora es \(name)"))
        return true
    }

    /// Another one of the same kind with this name, whatever its case and accents; nil when it can't be checked.
    private func namesake(_ name: String) async -> PersonResponse? {
        guard let services, let list = try? await services.api.listPeople(hidden: nil) else { return nil }
        let key = Self.nameKey(name)
        return list.items.first {
            $0.named && $0.isPet == isPet && $0.id != currentID && Self.nameKey($0.name ?? "") == key
        }
    }

    private static func nameKey(_ name: String) -> String {
        name.split(whereSeparator: \.isWhitespace).joined(separator: " ")
            .folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil)
    }

    private func toggleHidden(_ value: PersonResponse) {
        Task {
            guard await patch(PersonPatchRequest(hidden: !value.hidden)) != nil else { return }
            if !value.hidden {
                snackbar.showUndo(hiddenText(value)) {
                    Task { _ = await patch(PersonPatchRequest(hidden: false)) }
                }
            }
        }
    }

    private func hiddenText(_ value: PersonResponse) -> String {
        if value.named { return String(localized: "\(value.displayName) ya no se muestra") }
        return value.isPet ? String(localized: "Ya no aparece entre tus mascotas") : String(localized: "Persona oculta")
    }

    private func merge(into target: PersonResponse) {
        guard let services else { return }
        let id = currentID
        Task {
            do {
                _ = try await services.api.mergePerson(id: id, body: PersonMergeRequest(into: target.id))
                gone = true
                services.invalidations.invalidate(.people, .timeline)
                if person.value?.named == true && target.named {
                    snackbar.showUndo(String(localized: "Unidas")) {
                        Task {
                            do {
                                _ = try await services.api.unmergePerson(id: id)
                                gone = false
                                services.invalidations.invalidate(.people, .timeline)
                            } catch {
                                snackbar.show(APIProblem(error).message, tone: .danger)
                            }
                        }
                    }
                } else {
                    snackbar.show(String(localized: "Unidas"))
                }
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    /// Removes this person's faces from the selected photos, with undo.
    private func notThisPerson(_ value: PersonResponse) {
        guard let services else { return }
        let id = currentID
        let assets = Array(selection.ids)
        selection.end()
        Task {
            var faces: [String] = []
            for assetID in assets {
                if let found = try? await services.api.photoFaces(assetId: assetID) {
                    faces += found.items.filter { $0.personId == id }.map { "\(assetID):\($0.idx)" }
                }
            }
            guard !faces.isEmpty else {
                snackbar.show(value.isPet ? String(localized: "Esta mascota no aparece en esas fotos.")
                    : String(localized: "En esas fotos no hay ninguna cara de esta persona."))
                return
            }
            do {
                _ = try await services.api.removeFaces(id: id, body: PersonFacesRequest(faces: faces))
                pager?.remove(ids: Set(assets))
                services.invalidations.invalidate(.people)
                snackbar.showUndo(removedText(value, count: assets.count)) {
                    Task {
                        _ = try? await services.api.restoreFaces(id: id, body: PersonFacesRequest(faces: faces))
                        services.invalidations.invalidate(.people)
                        await pager?.refresh()
                    }
                }
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
        }
    }

    private func removedText(_ value: PersonResponse, count: Int) -> String {
        if value.named { return String(localized: "Quitadas \(count) fotos de \(value.displayName)") }
        return value.isPet ? String(localized: "Quitadas \(count) fotos de esta mascota")
            : String(localized: "Quitadas \(count) fotos de esta persona")
    }
}

/// "Unir con otra persona" or "otra mascota": pick who this one really is, then confirm. People and pets never mix.
private struct MergePersonSheet: View {
    let personID: String
    let pets: Bool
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
                case .failed: BentoErrorState("No se pudieron cargar las personas y mascotas.") { reload() }
                case let .ready(list):
                    let others = list.items.filter { $0.id != personID && $0.isPet == pets }
                    if others.isEmpty {
                        Text(pets ? "No hay otras mascotas." : "No hay otras personas.")
                            .foregroundStyle(BentoColor.inkMuted).padding()
                    }
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 90), spacing: BentoSpacing.s3)],
                              spacing: BentoSpacing.s4) {
                        ForEach(others) { person in
                            Button { confirming = person } label: {
                                VStack(spacing: BentoSpacing.s1) {
                                    FaceAvatar(box: person.cover, size: 72, pet: person.isPet)
                                    Text(verbatim: person.displayName).bentoFont(.label).lineLimit(1)
                                }
                            }
                            .buttonStyle(BentoPressStyle())
                        }
                    }
                    .padding(BentoSpacing.s4)
                }
            }
            .navigationTitle(Text(pets ? "Unir con otra mascota" : "Unir con otra persona"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancelar") { dismiss() } } }
        }
        .bentoSheetStyle()
        .task { reload() }
        .confirmationDialog(confirming.map { question($0) } ?? "",
                            isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
                            titleVisibility: .visible, presenting: confirming) { target in
            Button("Unir") { onPick(target) }
        } message: { _ in
            Text("Verás todas sus fotos juntas.")
        }
    }

    private func question(_ target: PersonResponse) -> String {
        if target.isPet && !target.named { return String(localized: "¿Unir con esta mascota?") }
        return String(localized: "¿Unir con \(target.displayName)?")
    }

    private func reload() {
        guard let services else { return }
        Task { await model.load(services.api) }
    }
}
