import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// "Importado de Telegram": how it works and "Importar de Telegram" (the engine does not tag imported items yet, so
/// there is no grid of them).
struct TelegramImportScreen: View {
    var body: some View {
        CollectionsPage {
            VStack(spacing: BentoSpacing.s5) {
                Image(systemName: "paperplane.circle.fill")
                    .font(.system(size: 64))
                    .foregroundStyle(BentoColor.accent)
                    .symbolRenderingMode(.hierarchical)
                    .padding(.top, BentoSpacing.s8)
                    .accessibilityHidden(true)
                Text("Trae fotos y archivos de tus chats").bentoFont(.sectionTitle).multilineTextAlignment(.center)
                Text("Elige un chat, marca lo que quieres y se importa en segundo plano. Lo importado aparece también en Fotos y Archivos.")
                    .bentoFont(.body).foregroundStyle(BentoColor.inkMuted).multilineTextAlignment(.center)
                NavigationLink(value: AppRoute.collections(.telegramChats)) {
                    Label("Importar de Telegram", systemImage: "square.and.arrow.down").frame(maxWidth: .infinity)
                }
                .buttonStyle(BentoButtonStyle(variant: .primary, fullWidth: true))
            }
            .bentoAppear()
        }
        .navigationTitle("Importado de Telegram")
    }
}

/// "Elige un chat", with search.
struct TelegramChatsScreen: View {
    @Environment(\.collections) private var services
    @State private var query = ""
    @State private var chats: Loadable<[TelegramChatResponse]> = .loading

    var body: some View {
        List {
            switch chats {
            case .loading:
                ForEach(0..<8, id: \.self) { _ in
                    HStack { Circle().frame(width: 36); RoundedRectangle(cornerRadius: 4).frame(height: 14) }
                        .foregroundStyle(BentoColor.sunken)
                }
                .accessibilityHidden(true)
            case .failed:
                BentoErrorState("No pudimos leer tus chats de Telegram.") { Task { await load() } }
            case let .ready(items):
                ForEach(items) { chat in
                    NavigationLink(value: AppRoute.collections(.telegramChat(id: chat.id, title: chat.title))) {
                        HStack(spacing: BentoSpacing.s3) {
                            Image(systemName: chat.symbol)
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(BentoColor.accentInk)
                                .frame(width: 36, height: 36)
                                .background(BentoColor.accentSoft, in: Circle())
                            VStack(alignment: .leading, spacing: 2) {
                                Text(verbatim: chat.title).bentoFont(.body).lineLimit(1)
                                Text(verbatim: chat.kindText).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                            }
                        }
                    }
                }
            }
        }
        .searchable(text: $query, prompt: "Buscar chats")
        .navigationTitle("Elige un chat")
        .refreshable { await load() }
        .task(id: query) {
            if !query.isEmpty { try? await Task.sleep(for: .milliseconds(250)) }
            await load()
        }
    }

    private func load() async {
        guard let services else { return }
        do {
            let clean = query.trimmingCharacters(in: .whitespaces)
            chats = .ready(try await services.api.listChats(query: clean.isEmpty ? nil : clean, limit: 50).items)
        } catch is CancellationError {
        } catch {
            chats = .failed(APIProblem(error))
        }
    }
}

extension TelegramMediaResponse: @retroactive Identifiable {
    public var id: Int { messageId }
}

@MainActor
@Observable
final class TelegramMediaModel {
    let chatID: Int
    var kind = "all" { didSet { if kind != oldValue { selected = []; Task { await load() } } } }
    private(set) var items: Loadable<[TelegramMediaResponse]> = .loading
    private(set) var next: String?
    private(set) var loadingMore = false
    var selected: Set<Int> = []
    @ObservationIgnored var api: BentoEndpoints?

    init(chatID: Int) {
        self.chatID = chatID
    }

    func load() async {
        guard let api else { return }
        items = .loading
        do {
            let page = try await api.listImportMedia(chatId: chatID, kind: kind)
            items = .ready(page.items)
            next = page.nextCursor
        } catch is CancellationError {
        } catch {
            items = .failed(APIProblem(error))
        }
    }

    func loadMore() async {
        guard let api, let cursor = next, !loadingMore, let current = items.value else { return }
        loadingMore = true
        if let page = try? await api.listImportMedia(chatId: chatID, cursor: cursor, kind: kind) {
            items = .ready(current + page.items)
            next = page.nextCursor
        }
        loadingMore = false
    }

    func toggleAll() {
        let all = Set(items.value?.map(\.messageId) ?? [])
        selected = selected == all ? [] : all
    }
}

/// One chat's photos, videos and files: filter by kind, pick, "Importar N" in the background.
struct TelegramChatScreen: View {
    let chatID: Int
    let title: String
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var model: TelegramMediaModel
    @State private var importing = false

    init(chatID: Int, title: String) {
        self.chatID = chatID
        self.title = title
        _model = State(initialValue: TelegramMediaModel(chatID: chatID))
    }

    var body: some View {
        List {
            Section {
                BentoSegmentedControl([BentoSegment("all", title: "Todo"), BentoSegment("photo", title: "Fotos"),
                                       BentoSegment("video", title: "Videos"),
                                       BentoSegment("document", title: "Archivos")],
                                      selection: $model.kind)
                    .listRowInsets(EdgeInsets(top: 8, leading: 16, bottom: 8, trailing: 16))
                    .listRowBackground(Color.clear)
            }
            switch model.items {
            case .loading:
                ProgressView().frame(maxWidth: .infinity).listRowBackground(Color.clear)
            case .failed:
                BentoErrorState("No pudimos leer este chat.") { Task { await model.load() } }
            case let .ready(items) where items.isEmpty:
                BentoEmptyState("Este chat no tiene fotos, videos ni archivos.",
                                message: "Fotos y archivos traídos de tus chats", icon: .telegram, compact: true) {}
                    .listRowBackground(Color.clear)
            case let .ready(items):
                Section {
                    ForEach(items) { item in
                        row(item).task { if item.messageId == items.last?.messageId { await model.loadMore() } }
                    }
                    if model.loadingMore { ProgressView().frame(maxWidth: .infinity) }
                }
            }
        }
        .navigationTitle(Text(verbatim: title))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Seleccionar todo") { model.toggleAll() }.disabled(model.items.value?.isEmpty ?? true)
            }
        }
        .safeAreaInset(edge: .bottom) {
            if !model.selected.isEmpty {
                BentoButton(LocalizedStringKey(String(localized: "Importar \(model.selected.count)")), icon: .download,
                            variant: .primary, size: .large, fullWidth: true, isLoading: importing,
                            action: importSelected)
                    .padding(BentoSpacing.s4)
                    .background(.bar)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: false), value: model.selected.isEmpty)
        .sensoryFeedback(.selection, trigger: model.selected.count)
        .task {
            model.api = services?.api
            if model.items.value == nil { await model.load() }
        }
    }

    private func row(_ item: TelegramMediaResponse) -> some View {
        let selected = model.selected.contains(item.messageId)
        let kind: BentoFileKind = item.kind == "photo" ? .image : item.kind == "video" ? .video
            : CollectionsFormat.fileKind(mime: "", name: item.filename)
        return Button {
            if selected { model.selected.remove(item.messageId) } else { model.selected.insert(item.messageId) }
        } label: {
            HStack(spacing: BentoSpacing.s3) {
                BentoSelectionCheck(isSelected: selected)
                BentoKindIcon(kind, size: 36)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: item.filename).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(1)
                    Text(verbatim: CollectionsFormat.pair(CollectionsFormat.shortDate(item.date),
                                                          item.sizeBytes.map(CollectionsFormat.bytes)))
                        .bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
            }
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func importSelected() {
        guard let services else { return }
        importing = true
        let body = BentoInterfacesHttpRoutesTelegramImportRequest(all: false, chatId: chatID,
                                                                  messageIds: Array(model.selected),
                                                                  spaceId: services.currentSpace.value.sharedID)
        Task {
            do {
                let response = try await services.api.importMedia(body: body)
                snackbar.show(String(localized: "Importando \(response.queued) elementos. Lo verás en Actividad."),
                              tone: .success)
                dismiss()
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
            importing = false
        }
    }
}
