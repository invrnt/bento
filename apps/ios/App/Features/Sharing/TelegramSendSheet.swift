import BentoAPI
import BentoDesign
import SwiftUI

extension TelegramChatResponse {
    /// "Mensajes guardados", "Grupo", "Canal" or "Chat".
    var kindText: String {
        switch kind {
        case "self", "saved": String(localized: "Mensajes guardados")
        case "group", "supergroup": String(localized: "Grupo")
        case "channel": String(localized: "Canal")
        default: String(localized: "Chat")
        }
    }

    var symbol: String {
        switch kind {
        case "self", "saved": "bookmark.fill"
        case "group", "supergroup": "person.3.fill"
        case "channel": "megaphone.fill"
        default: "person.fill"
        }
    }
}

/// "Enviar por Telegram" (Android's send-to-chat sheet): pick a chat, optionally a caption and, for videos, the light
/// version; Telegram receives an unencrypted copy.
struct TelegramSendSheet: View {
    let asset: AssetResponse
    @Environment(\.collections) private var services
    @Environment(\.dismiss) private var dismiss
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var query = ""
    @State private var chats: Loadable<[TelegramChatResponse]> = .loading
    @State private var caption = ""
    @State private var light = true
    @State private var sending: Int?
    @State private var sent = 0

    var body: some View {
        NavigationStack {
            List {
                Section {
                    BentoCallout(tone: .warning, message: "Telegram recibirá una copia sin cifrar en ese chat.",
                                 icon: .unlock) { EmptyView() }
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                    TextField("Añade un comentario (opcional)", text: $caption, axis: .vertical)
                        .lineLimit(1...4)
                    if CollectionsFormat.isVideo(asset) {
                        Toggle("Enviar la versión ligera", isOn: $light)
                    }
                }
                Section("Chats") {
                    switch chats {
                    case .loading:
                        ForEach(0..<6, id: \.self) { _ in
                            HStack { Circle().frame(width: 36); RoundedRectangle(cornerRadius: 4).frame(height: 14) }
                                .foregroundStyle(BentoColor.sunken)
                        }
                        .accessibilityHidden(true)
                    case let .failed(problem):
                        BentoErrorState(LocalizedStringKey(problem.message),
                                        title: "No pudimos leer tus chats de Telegram.") { Task { await load() } }
                    case let .ready(items) where items.isEmpty:
                        Text("No hay chats con ese nombre.").foregroundStyle(BentoColor.inkMuted)
                    case let .ready(items):
                        ForEach(items) { chat in chatRow(chat) }
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Buscar chats")
            .navigationTitle("Enviar por Telegram")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancelar") { dismiss() } }
            }
            .task(id: query) {
                if !query.isEmpty { try? await Task.sleep(for: .milliseconds(250)) }
                await load()
            }
        }
        .bentoSheetStyle(detents: [.large])
        .bentoHaptic(.confirm, trigger: sent)
    }

    private func chatRow(_ chat: TelegramChatResponse) -> some View {
        Button { send(to: chat) } label: {
            HStack(spacing: BentoSpacing.s3) {
                Image(systemName: chat.symbol)
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(BentoColor.accentInk)
                    .frame(width: 36, height: 36)
                    .background(BentoColor.accentSoft, in: Circle())
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: chat.title).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(1)
                    Text(verbatim: chat.kindText).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
                Spacer(minLength: 0)
                if sending == chat.id { BentoLoader(size: 20) }
            }
        }
        .disabled(sending != nil)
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

    private func send(to chat: TelegramChatResponse) {
        guard let services else { return }
        sending = chat.id
        let clean = caption.trimmingCharacters(in: .whitespacesAndNewlines)
        let version = CollectionsFormat.isVideo(asset) && light ? "playback" : "original"
        let body = ShareRequest(caption: clean.isEmpty ? nil : clean, chatId: chat.id, version: version)
        Task {
            do {
                let response = try await services.api.shareAsset(assetId: asset.id, body: body)
                sent += 1
                snackbar.show(response.reused ? String(localized: "Enviado al instante a «\(chat.title)»")
                    : String(localized: "Enviado a «\(chat.title)»"), tone: .success)
                dismiss()
            } catch {
                snackbar.show(APIProblem(error).message, tone: .danger)
            }
            sending = nil
        }
    }
}
