import BentoAPI
import BentoDesign
import SwiftUI

/// Where the attention actions lead (the shell decides the routes). A nil space route hides its button.
struct ActivityNavigation {
    var onDevices: () -> Void = {}
    var onReviewDevice: (String) -> Void = { _ in }
    /// Cuenta y nube: reconnect Telegram and the recovery kit.
    var onAccountSettings: () -> Void = {}
    var onBackupSettings: () -> Void = {}
    var onActivity: (() -> Void)?
    var onSpace: ((String) -> Void)?
    var onSpacePeople: ((String) -> Void)?
    var onSpaceTrash: ((String) -> Void)?
}

/// Status line, transfers, first sends to Telegram and the attention items; shared by the account sheet and
/// Actividad (product/android.md §7).
struct ActivityDetails: View {
    let store: ActivityStore
    let navigation: ActivityNavigation
    @State private var showsRemoved = false
    @State private var succeeded = 0
    @State private var failed = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let overview = store.overview
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            ActivityStatusText(line: overview.status)
            ActivityTransfers(overview: overview)
            ActivityTelegramSends(sends: overview.activity.telegramSends)
            if store.dismissSpaceFailed {
                BentoCallout(tone: .danger, message: "No se pudo quitar. Inténtalo otra vez.",
                             announce: String(localized: "No se pudo quitar. Inténtalo otra vez."))
            }
            entries("Necesita tu atención", overview.attention)
            entries("Novedades", overview.news)
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: overview.entries.map(\.id))
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: overview.transferring)
        .sensoryFeedback(.success, trigger: succeeded)
        .sensoryFeedback(.error, trigger: failed)
        .sheet(isPresented: $showsRemoved) {
            DeviceRemovedSheet(onRecovery: {
                showsRemoved = false
                navigation.onAccountSettings()
            })
        }
    }

    @ViewBuilder
    private func entries(_ title: LocalizedStringKey, _ items: [ActivityEntry]) -> some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSectionHeader(title).padding(.horizontal, -BentoSpacing.s4 + 4)
                ForEach(items) { entry in
                    ActivityEntryCard(entry: entry, button: button(for: entry), busy: store.busy)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                }
            }
        }
    }

    private func perform(_ action: @escaping @MainActor (ActivityStore) async -> Bool) -> () -> Void {
        {
            Task {
                if await action(store) { succeeded += 1 } else { failed += 1 }
            }
        }
    }

    /// The one button of a notice, or nil when there is nothing to do.
    private func button(for entry: ActivityEntry) -> ActivityEntryButton? {
        switch entry {
        case let .uploadsFailed(_, jobIDs):
            guard !jobIDs.isEmpty else { return nil }
            return ActivityEntryButton(jobIDs.count == 1 ? "Reintentar" : "Reintentar todos",
                                       action: perform { await $0.retry(jobIDs) })
        case .inboxFailed:
            return nil
        case let .backend(item, action, _):
            switch action {
            case .retry:
                guard let job = item.string("job_id") else { return nil }
                return ActivityEntryButton("Reintentar", action: perform { await $0.retry([job]) })
            case .retrySync:
                return ActivityEntryButton("Reintentar", action: perform { await $0.retrySync() })
            case .reconnect:
                return ActivityEntryButton("Volver a conectar", action: navigation.onAccountSettings)
            case .saveKit:
                return ActivityEntryButton("Guardar kit", action: navigation.onAccountSettings)
            case .reviewDevice:
                guard let id = item.string("device_id") else { return nil }
                return ActivityEntryButton("Revisar") { navigation.onReviewDevice(id) }
            case .reviewRemoved:
                return ActivityEntryButton("Revisar") { showsRemoved = true }
            case .openSpace:
                return spaceButton("Abrir el espacio", item, navigation.onSpace)
            case .openSpacePeople:
                return spaceButton("Ver personas", item, navigation.onSpacePeople)
            case .openSpaceTrash:
                return spaceButton("Ver papelera", item, navigation.onSpaceTrash)
            case .dismissSpace:
                guard let id = item.spaceID else { return nil }
                return ActivityEntryButton("Entendido", action: perform { await $0.dismissSpace(id) })
            case .none:
                return nil
            }
        }
    }

    private func spaceButton(_ title: LocalizedStringKey, _ item: ActivityAttentionItem,
                             _ route: ((String) -> Void)?) -> ActivityEntryButton? {
        guard let route, let id = item.spaceID else { return nil }
        return ActivityEntryButton(title) { route(id) }
    }
}

struct ActivityEntryButton {
    let title: LocalizedStringKey
    let action: () -> Void

    init(_ title: LocalizedStringKey, action: @escaping () -> Void) {
        self.title = title
        self.action = action
    }
}

/// "Todo al día ✓", "Subiendo 12 archivos · 3 minutos": changes cross-fade and VoiceOver hears them.
struct ActivityStatusText: View {
    let line: ActivityStatusLine

    var body: some View {
        HStack(spacing: BentoSpacing.s2) {
            BentoStatusDot(tone: tone, pulse: pulses)
            Text(verbatim: line.text)
                .bentoFont(.bodyStrong)
                .foregroundStyle(BentoColor.ink)
                .contentTransition(.opacity)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .animation(BentoMotion.state.current, value: line.text)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.updatesFrequently)
        .accessibilityIdentifier("activity-status")
    }

    private var tone: BentoTone {
        switch line {
        case .upToDate: .success
        case .attention, .floodWait: .warning
        case .paused, .waiting: .warning
        case .offline, .starting: .neutral
        case .uploading, .downloading, .sendingToTelegram, .syncing: .accent
        }
    }

    private var pulses: Bool {
        switch line {
        case .uploading, .downloading, .sendingToTelegram, .syncing, .starting: true
        default: false
        }
    }
}

/// Uploads, downloads and the phone backup in flight, with bytes, speed and a bar; a tap shows the bar even when
/// the total is unknown.
struct ActivityTransfers: View {
    let overview: ActivityOverview
    @State private var expanded = false

    var body: some View {
        let a = overview.activity
        let backup = overview.backupOn ? overview.backup.flatMap { $0.pending > 0 ? $0 : nil } : nil
        if a.uploads.count > 0 || a.downloads.count > 0 || backup != nil {
            VStack(spacing: 0) {
                if a.uploads.count > 0 {
                    row(symbol: "arrow.up.circle", title: a.uploads.count == 1
                        ? String(localized: "Subiendo 1 archivo")
                        : String(localized: "Subiendo \(a.uploads.count) archivos"), stats: a.uploads)
                }
                if a.downloads.count > 0 {
                    if a.uploads.count > 0 { BentoRowDivider(inset: 66) }
                    row(symbol: "arrow.down.circle", title: a.downloads.count == 1
                        ? String(localized: "Descargando 1 archivo")
                        : String(localized: "Descargando \(a.downloads.count) archivos"), stats: a.downloads)
                }
                if let backup {
                    if a.uploads.count > 0 || a.downloads.count > 0 { BentoRowDivider(inset: 66) }
                    let header = BackupHeader.of(backupOn: true, hasAccess: true, status: backup,
                                                 policy: overview.policy)
                    VStack(alignment: .leading, spacing: 0) {
                        SettingsInfoRow("Respaldo del teléfono", summary: "\(header.text())",
                                        symbol: "icloud.and.arrow.up", tone: .accent)
                        if case .running = header, a.uploads.count == 0 {
                            BentoProgressBar(progress: nil, label: "\(header.text())")
                                .padding(.leading, 66)
                                .padding(.trailing, BentoSpacing.s4)
                                .padding(.bottom, BentoSpacing.s3)
                        }
                    }
                }
            }
            .background(BentoColor.raised, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
            .transition(.opacity.combined(with: .scale(scale: 0.98, anchor: .top)))
        }
    }

    private func row(symbol: String, title: String, stats: ActivityTransferStats) -> some View {
        let detail = Self.detail(stats)
        return Button {
            withBentoAnimation(.state) { expanded.toggle() }
        } label: {
            VStack(alignment: .leading, spacing: 0) {
                SettingsInfoRow("\(title)", summary: detail.map { LocalizedStringKey($0) }, symbol: symbol,
                                tone: .accent)
                if expanded || stats.fraction != nil {
                    BentoProgressBar(progress: stats.fraction, label: "\(title)")
                        .animation(BentoMotion.layer.current, value: stats.fraction)
                        .padding(.leading, 66)
                        .padding(.trailing, BentoSpacing.s4)
                        .padding(.bottom, BentoSpacing.s3)
                }
            }
        }
        .buttonStyle(SettingsRowButtonStyle())
        .accessibilityHint(Text(expanded ? "Ocultar detalles" : "Ver detalles"))
    }

    /// "13 GB de 28 GB · 2,4 MB/s".
    static func detail(_ stats: ActivityTransferStats) -> String? {
        var parts: [String] = []
        if stats.bytesTotal > 0 { parts.append(SettingsFormat.progress(stats.bytesDone, of: stats.bytesTotal)) }
        if let rate = stats.bytesPerSecond {
            parts.append(rate > 0 ? String(localized: "\(SettingsFormat.bytes(rate))/s")
                : String(localized: "Sin avance ahora"))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// First sends to Telegram, file by file (later sends of the same file are instant and never show here).
struct ActivityTelegramSends: View {
    let sends: [ActivityTelegramSend]

    var body: some View {
        if !sends.isEmpty {
            VStack(spacing: 0) {
                ForEach(Array(sends.enumerated()), id: \.element.id) { index, send in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    let supporting = Self.supporting(send)
                    VStack(alignment: .leading, spacing: 0) {
                        SettingsInfoRow("\(send.filename)", summary: "\(supporting)", symbol: "paperplane",
                                        tone: send.failed ? .danger : .accent)
                        if !send.failed {
                            BentoProgressBar(progress: send.fraction,
                                             label: "Envío de \(send.filename) a Telegram, \(supporting)")
                                .padding(.leading, 66)
                                .padding(.trailing, BentoSpacing.s4)
                                .padding(.bottom, BentoSpacing.s3)
                        }
                    }
                }
            }
            .background(BentoColor.raised, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        }
    }

    static func supporting(_ send: ActivityTelegramSend) -> String {
        if send.failed { return String(localized: "No se pudo enviar. Vuelve a intentarlo desde el archivo.") }
        if send.bytesTotal > 0 && send.state == "sending" {
            return SettingsFormat.progress(send.bytesDone, of: send.bytesTotal)
        }
        return String(localized: "Preparando el archivo…")
    }
}

/// One notice: tone tile, title, one sentence and at most one button.
struct ActivityEntryCard: View {
    let entry: ActivityEntry
    let button: ActivityEntryButton?
    let busy: Bool

    var body: some View {
        let copy = ActivityCopy.text(entry)
        HStack(alignment: .top, spacing: BentoSpacing.s3) {
            SettingsGlyph(symbol: ActivityCopy.symbol(entry), tone: entry.isNews ? .accent : .warning)
            VStack(alignment: .leading, spacing: 2) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: copy.title).bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                    if let sentence = copy.body {
                        Text(verbatim: sentence).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                    }
                }
                .accessibilityElement(children: .combine)
                if let button {
                    BentoButton(button.title, size: .small, action: button.action)
                        .disabled(busy)
                        .padding(.top, BentoSpacing.s2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(14)
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .accessibilityElement(children: .contain)
    }
}

/// Title and one sentence per attention kind (the engine's `AttentionKind`), Android's copy.
enum ActivityCopy {
    static func text(_ entry: ActivityEntry) -> (title: String, body: String?) {
        switch entry {
        case let .uploadsFailed(count, _):
            return count == 1
                ? (String(localized: "1 archivo no se pudo subir"),
                   String(localized: "Lo intentamos varias veces. Puedes reintentarlo ahora."))
                : (String(localized: "\(count) archivos no se pudieron subir"),
                   String(localized: "Lo intentamos varias veces con cada uno. Puedes reintentarlos todos ahora."))
        case let .inboxFailed(count):
            return count == 1
                ? (String(localized: "1 cosa de la Bandeja no se pudo importar"),
                   String(localized: "Sigue en Telegram; puedes reenviarlo otra vez."))
                : (String(localized: "\(count) cosas de la Bandeja no se pudieron importar"),
                   String(localized: "Siguen en Telegram; puedes reenviarlas otra vez."))
        case let .backend(item, action, spaceName):
            return backend(item, action, spaceName)
        }
    }

    private static func backend(_ item: ActivityAttentionItem, _ action: ActivityAction,
                                _ spaceName: String?) -> (title: String, body: String?) {
        switch item.kind {
        case "upload_failed":
            let count = item.int("count") ?? 1
            let label = item.string("label") ?? ""
            let title = count == 1 ? String(localized: "1 foto de «\(label)» no se pudo respaldar")
                : String(localized: "\(count) fotos de «\(label)» no se pudieron respaldar")
            return (title, String(localized: "Lo intentamos varias veces. Puedes reintentarlo ahora."))
        case "sync_error":
            if action == .reconnect {
                return (String(localized: "Bento se desconectó de Telegram"),
                        String(localized: "Vuelve a conectar para seguir respaldando. Tu biblioteca sigue aquí."))
            }
            return (String(localized: "No se pudo sincronizar"),
                    String(localized: "Tus cambios están guardados en este teléfono y se enviarán al reintentar."))
        case "recovery_kit":
            return (String(localized: "Guarda tu kit de recuperación"), item.string("reason") == "stale"
                ? String(localized: "El kit que guardaste ya no sirve: genera uno nuevo.")
                : String(localized: "Sin el kit no podrás recuperar tu nube si pierdes tus dispositivos."))
        case "new_device":
            return (String(localized: "Se añadió «\(item.string("name") ?? "")»"),
                    String(localized: "Si no lo reconoces, quítalo de tu nube."))
        case "device_removed":
            return (String(localized: "Este teléfono se quitó de tu nube"),
                    String(localized: "Tu biblioteca queda en solo lectura. Puedes volver a unirte."))
        case "worker_failed":
            return (String(localized: "Bento dejó de respaldar y sincronizar"),
                    String(localized: "Su motor en segundo plano se detiene una y otra vez. Tus fotos siguen a salvo en este teléfono. Actualiza Bento; si sigue pasando, envía un diagnóstico desde Ajustes › Avanzado."))
        case "clock_skew":
            let minutes = item.int("skew_minutes") ?? 1
            let title = item.string("direction") == "behind"
                ? String(localized: "La hora del teléfono va \(minutes) min atrasada")
                : String(localized: "La hora del teléfono va \(minutes) min adelantada")
            return (title, String(localized: "Activa la fecha y hora automáticas en los ajustes del teléfono."))
        default:
            return space(item, spaceName) ?? (String(localized: "Bento necesita tu atención"), nil)
        }
    }

    /// Notices about a shared space (api/shared-spaces-contract.md §8); nil for a kind this version does not know.
    private static func space(_ item: ActivityAttentionItem, _ spaceName: String?) -> (title: String, body: String?)? {
        let given = item.string("name").flatMap { $0.isEmpty ? nil : $0 }
        let namedAfterSpace = ["space_joined", "space_removed", "space_closed"].contains(item.kind)
        let person = given ?? String(localized: "Alguien")
        let space = (namedAfterSpace ? given : nil) ?? spaceName ?? String(localized: "un espacio compartido")
        switch item.kind {
        case "space_join_request":
            return (String(localized: "\(person) quiere entrar en \(space)"),
                    String(localized: "Comprueba quién es antes de aceptar."))
        case "space_joined":
            return (String(localized: "Ya estás en \(space)"),
                    String(localized: "Todo lo que añadas ahí lo verán las demás personas."))
        case "space_member_joined":
            return (String(localized: "\(person) entró en \(space)"),
                    String(localized: "Ya puede ver y añadir cosas en el espacio."))
        case "space_removed":
            return (String(localized: "Ya no formas parte de \(space)"),
                    String(localized: "Quien lo organiza te quitó del espacio. Tu espacio no cambia."))
        case "space_closed":
            return (String(localized: "\(space) ya no existe"),
                    String(localized: "Quien lo organizaba lo eliminó. Tu espacio no cambia."))
        case "space_key_changed":
            return (String(localized: "Cambió la clave de \(person) en \(space)"),
                    String(localized: "Comparen otra vez los emojis para confirmar que es la misma persona."))
        case "space_keys_unreadable":
            return (String(localized: "Falta recuperar el acceso a \(space)"),
                    String(localized: "Puedes ver lo que ya está aquí. Quien organiza el espacio puede reparar tu acceso."))
        case "space_bulk_trash":
            let count = item.int("count") ?? 0
            let title = count == 1 ? String(localized: "\(person) movió 1 elemento a la papelera de \(space)")
                : String(localized: "\(person) movió \(count) elementos a la papelera de \(space)")
            return (title, String(localized: "Si no debía ser así, puedes restaurarlos desde la papelera del espacio."))
        default:
            return nil
        }
    }

    static func symbol(_ entry: ActivityEntry) -> String {
        switch entry {
        case .uploadsFailed: return "exclamationmark.icloud"
        case .inboxFailed: return "tray"
        case let .backend(item, _, _):
            switch item.kind {
            case "space_join_request", "space_member_joined": return "person"
            case "space_joined", "space_removed", "space_closed": return "person.3"
            case "space_key_changed", "space_keys_unreadable": return "key"
            case "space_bulk_trash": return "trash"
            case "new_device": return "laptopcomputer.and.iphone"
            case "device_removed": return "iphone.slash"
            case "recovery_kit": return "lifepreserver"
            case "sync_error": return "arrow.triangle.2.circlepath"
            case "upload_failed": return "exclamationmark.icloud"
            case "clock_skew": return "clock.badge.exclamationmark"
            default: return "exclamationmark.triangle"
            }
        }
    }
}

/// This phone was removed by another device: the library stays readable here, nothing syncs (Android's
/// `DeviceRemovedScreen`). Joining again is pairing (onboarding) or the recovery kit.
struct DeviceRemovedSheet: View {
    let onRecovery: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                SettingsGlyph(symbol: "iphone.slash", tone: .warning)
                    .scaleEffect(1.4, anchor: .leading)
                    .padding(.top, BentoSpacing.s6)
                    .padding(.bottom, BentoSpacing.s2)
                Text("Este teléfono se quitó de tu nube")
                    .bentoFont(.pageTitle)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                Text("Otro de tus dispositivos lo quitó, así que dejó de sincronizarse. Tu biblioteca sigue en este teléfono: no se borró nada.")
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.ink)
                Text("Para volver a sincronizar, únelo otra vez desde otro dispositivo o con tu kit de recuperación. Bento lo añadirá como un dispositivo nuevo.")
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.inkMuted)
                VStack(spacing: BentoSpacing.s2) {
                    BentoButton("Usar mi kit de recuperación", icon: .key, variant: .primary, size: .large,
                                fullWidth: true, action: onRecovery)
                    BentoButton("Ver mi biblioteca", variant: .ghost, fullWidth: true) { dismiss() }
                }
                .padding(.top, BentoSpacing.s2)
            }
            .bentoGutters()
            .padding(.bottom, BentoSpacing.s6)
        }
        .background(BentoColor.raised)
        .bentoSheetStyle()
    }
}
