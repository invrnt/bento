import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

/// Actividad's own data: the work summary (`/api/work/summary`: what runs, failures with retry) and the job history
/// (`/api/jobs`, keyset pages).
@MainActor
@Observable
final class ActivityScreenModel {
    private(set) var summary: WorkSummaryResponse?
    private(set) var summaryFailed = false
    private(set) var retrying: Set<String> = []
    private(set) var retryFailed = false
    let history: CursorPager<JobResponse>
    @ObservationIgnored private let api: BentoEndpoints?

    init(api: BentoEndpoints?) {
        self.api = api
        history = CursorPager(pageSize: PageSizes.list) { cursor, limit in
            guard let api else { throw APIError.engineUnavailable }
            let page = try await api.listJobs(cursor: cursor, limit: limit)
            return CursorPage(items: page.items, nextCursor: page.nextCursor)
        }
    }

    func load() async {
        guard let api else { return }
        do {
            summary = try await api.workSummary()
            summaryFailed = false
        } catch {
            summaryFailed = summary == nil
        }
    }

    func reload() async {
        await load()
        await history.refresh()
    }

    /// Failed work the engine accepts to retry (the summary's `can_retry`).
    var retryable: [WorkAttentionItem] { summary?.attention.filter(\.canRetry) ?? [] }

    func retry(_ jobIDs: [String]) async -> Bool {
        guard let api, !jobIDs.isEmpty else { return false }
        retrying.formUnion(jobIDs)
        retryFailed = false
        var ok = true
        for id in jobIDs {
            do {
                let job = try await api.retryJob(jobId: id)
                history.update(id) { _ in job }
            } catch {
                ok = false
            }
        }
        retrying.subtract(jobIDs)
        retryFailed = !ok
        await load()
        return ok
    }
}

/// Actividad as a full screen (notification taps, the account sheet's "Ver actividad"): the status and attention of
/// the account sheet with room for everything, what the engine is working on, failures to retry and the history.
struct ActivityScreen: View {
    let model: AppModel
    let navigation: ActivityNavigation
    @State private var screen: ActivityScreenModel
    @State private var retried = 0
    @AppStorage("bento.activity.notificationsCardDismissed") private var notificationsCardDismissed = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(model: AppModel, navigation: ActivityNavigation) {
        self.model = model
        self.navigation = navigation
        _screen = State(initialValue: ActivityScreenModel(api: model.activity.api))
    }

    private var store: ActivityStore { model.activity }

    var body: some View {
        let overview = store.overview
        SettingsPageScaffold(title: "Actividad", onRefresh: { await refresh() }) {
            ActivityDetails(store: store, navigation: navigation)
                .bentoAppear(order: 0)

            notificationsCard
                .bentoAppear(order: 1)

            if overview.loaded && overview.attention.isEmpty && overview.news.isEmpty && overview.status == .upToDate
                && working.isEmpty && failures.isEmpty {
                BentoEmptyState("Nada pendiente", message: "Todo está en tu nube y al día.", icon: .checkCircle,
                                compact: true)
                    .bentoAppear(order: 2)
            }

            if !working.isEmpty { workingSection.bentoAppear(order: 2) }
            if !failures.isEmpty { failuresSection.bentoAppear(order: 3) }
            historySection.bentoAppear(order: 4)
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: working.map(\.id))
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: failures.map(\.jobId))
        .sensoryFeedback(.success, trigger: retried)
        .task { await store.followTransfers() }
        .task(id: store.jobsVersion) {
            store.refresh()
            await screen.reload()
        }
        .task { await model.notifications.refreshAuthorization() }
    }

    private func refresh() async {
        await store.load()
        await screen.reload()
    }

    private var working: [WorkGroupSummary] {
        (screen.summary?.groups ?? []).filter { $0.state != "idle" && $0.total > 0 }
    }

    private var failures: [WorkAttentionItem] { screen.summary?.attention ?? [] }

    // MARK: Notifications

    @ViewBuilder
    private var notificationsCard: some View {
        switch model.notifications.authorization {
        case .notDetermined where !notificationsCardDismissed:
            BentoAttentionCard(
                "Avisos de Bento",
                message: "Te avisamos cuando algo necesite tu atención: un dispositivo nuevo, un respaldo que falla o Telegram desconectado.",
                actionTitle: "Activar avisos",
                icon: .bell,
                onAction: { Task { await model.notifications.requestIfNeeded() } },
                onDismiss: { withBentoAnimation(.state) { notificationsCardDismissed = true } }
            )
            .transition(.bentoSettle(reduceMotion: reduceMotion))
        case .denied:
            BentoSection {
                SettingsRow(title: "Los avisos están apagados",
                            summary: "Actívalos en Ajustes del iPhone para saber cuándo algo necesita tu atención.",
                            symbol: "bell.slash", showsChevron: false) {
                    model.notifications.openSystemSettings()
                }
            }
        default:
            EmptyView()
        }
    }

    // MARK: Working now

    private var workingSection: some View {
        BentoSection("En curso") {
            ForEach(Array(working.enumerated()), id: \.element.id) { index, group in
                if index > 0 { BentoRowDivider(inset: 66) }
                VStack(alignment: .leading, spacing: 0) {
                    SettingsInfoRow(WorkCopy.groupTitle(group.id), summary: "\(WorkCopy.groupDetail(group))",
                                    symbol: WorkCopy.groupSymbol(group.id),
                                    tone: group.state == "paused" ? .warning : .accent)
                    BentoProgressBar(progress: group.total > 0 ? Double(group.done) / Double(group.total) : nil,
                                     label: WorkCopy.groupTitle(group.id))
                        .animation(BentoMotion.layer.current, value: group.done)
                        .padding(.leading, 66)
                        .padding(.trailing, BentoSpacing.s4)
                        .padding(.bottom, BentoSpacing.s3)
                }
                .transition(.opacity)
            }
        }
    }

    // MARK: Failures

    private var failuresSection: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            if screen.retryable.count > 1 {
                BentoSectionHeader("Con problemas", actionTitle: "Reintentar todos", action: { retryAll() })
                    .padding(.horizontal, -BentoSpacing.s4 + 4)
            } else {
                BentoSectionHeader("Con problemas").padding(.horizontal, -BentoSpacing.s4 + 4)
            }
            if screen.retryFailed { SettingsFailure() }
            VStack(spacing: 0) {
                ForEach(Array(failures.enumerated()), id: \.element.jobId) { index, item in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    failureRow(item)
                }
            }
            .background(BentoColor.raised, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        }
    }

    private func retryAll() {
        let ids = screen.retryable.map(\.jobId)
        Task { if await screen.retry(ids) { retried += 1 } }
    }

    private func failureRow(_ item: WorkAttentionItem) -> some View {
        SettingsInfoRow(title: "\(item.fileName ?? WorkCopy.groupTitleText(item.group))",
                        summary: "\(WorkCopy.failureDetail(item))",
                        symbol: WorkCopy.groupSymbol(item.group), tone: .warning) {
            if screen.retrying.contains(item.jobId) {
                BentoProgressRing(progress: nil, size: 20, lineWidth: 2)
            } else if item.canRetry {
                BentoButton("Reintentar", size: .small) {
                    Task { if await screen.retry([item.jobId]) { retried += 1 } }
                }
            }
        }
    }

    // MARK: History

    private var historySection: some View {
        let pager = screen.history
        return VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            BentoSectionHeader("Historial").padding(.horizontal, -BentoSpacing.s4 + 4)
            switch pager.phase {
            case .loadingFirstPage where pager.items.isEmpty:
                VStack(spacing: 0) {
                    ForEach(0..<4, id: \.self) { index in
                        if index > 0 { BentoRowDivider(inset: 66) }
                        HistorySkeletonRow()
                    }
                }
                .background(BentoColor.raised, in: BentoShape.card)
            case .failed where pager.items.isEmpty:
                BentoErrorState("No se pudo cargar el historial.") { Task { await pager.refresh() } }
            default:
                if pager.items.isEmpty && pager.loadedOnce {
                    Text("Aquí verás lo que Bento hizo en este teléfono: subidas, miniaturas, sincronización…")
                        .bentoFont(.body)
                        .foregroundStyle(BentoColor.inkMuted)
                        .padding(.horizontal, 4)
                } else {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(pager.items.enumerated()), id: \.element.id) { index, job in
                            if index > 0 { BentoRowDivider(inset: 66) }
                            historyRow(job)
                                .onAppear { pager.loadMoreIfNeeded(after: job) }
                        }
                        if pager.phase == .loadingMore {
                            BentoProgressRing(progress: nil, size: 20, lineWidth: 2).padding(BentoSpacing.s4)
                        }
                    }
                    .background(BentoColor.raised, in: BentoShape.card)
                    .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
                }
            }
        }
    }

    private func historyRow(_ job: JobResponse) -> some View {
        SettingsInfoRow(title: "\(WorkCopy.jobTitle(job.type))", summary: "\(WorkCopy.jobDetail(job))",
                        symbol: WorkCopy.groupSymbol(WorkCopy.group(ofJobType: job.type)),
                        tone: job.status == "failed" ? .warning : .neutral) {
            if job.status == "failed" {
                if screen.retrying.contains(job.id) {
                    BentoProgressRing(progress: nil, size: 20, lineWidth: 2)
                } else {
                    BentoIconButton(.retry, label: "Reintentar", dense: true) {
                        Task { if await screen.retry([job.id]) { retried += 1 } }
                    }
                }
            } else {
                BentoBadge(WorkCopy.statusTitle(job.status), tone: WorkCopy.statusTone(job.status))
            }
        }
    }
}

private struct HistorySkeletonRow: View {
    @State private var dim = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: 14) {
            RoundedRectangle(cornerRadius: BentoRadius.md).fill(BentoColor.subtle).frame(width: 36, height: 36)
            VStack(alignment: .leading, spacing: 6) {
                Capsule().fill(BentoColor.subtle).frame(width: 140, height: 12)
                Capsule().fill(BentoColor.subtle).frame(width: 90, height: 10)
            }
            Spacer()
        }
        .padding(.horizontal, BentoSpacing.s4)
        .frame(minHeight: 72)
        .opacity(dim ? 0.5 : 1)
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { dim = true }
        }
        .accessibilityHidden(true)
    }
}

/// Names and sentences of the engine's work groups, job types and error codes (`api/jobs-events-contract.md`).
enum WorkCopy {
    static func groupTitle(_ group: WorkGroupId) -> LocalizedStringKey {
        LocalizedStringKey(groupTitleText(group))
    }

    static func groupTitleText(_ group: WorkGroupId) -> String {
        switch group {
        case .smartSearch: String(localized: "Búsqueda por significado")
        case .uploads: String(localized: "Subidas")
        case .downloads: String(localized: "Descargas")
        case .textExtraction: String(localized: "Texto en fotos y documentos")
        case .thumbnails: String(localized: "Miniaturas")
        case .sync: String(localized: "Sincronización")
        case .trash: String(localized: "Papelera")
        }
    }

    static func groupSymbol(_ group: WorkGroupId) -> String {
        switch group {
        case .smartSearch: "sparkles"
        case .uploads: "arrow.up.circle"
        case .downloads: "arrow.down.circle"
        case .textExtraction: "text.viewfinder"
        case .thumbnails: "photo.on.rectangle"
        case .sync: "arrow.triangle.2.circlepath"
        case .trash: "trash"
        }
    }

    /// "412 de 2000 · IMG_2041.HEIC · 55 minutos".
    static func groupDetail(_ group: WorkGroupSummary) -> String {
        var parts = [String(localized: "\(group.done) de \(group.total)")]
        if let bytesDone = group.bytesDone, let bytesTotal = group.bytesTotal, bytesTotal > 0 {
            parts = [SettingsFormat.progress(bytesDone, of: bytesTotal)]
        }
        if let item = group.currentItem, !item.isEmpty { parts.append(item) }
        if group.state == "paused" {
            parts.append(String(localized: "en pausa"))
        } else if let eta = group.etaSeconds, eta > 0 {
            let minutes = max(1, (eta + 59) / 60)
            parts.append(minutes == 1 ? String(localized: "1 minuto") : String(localized: "\(minutes) minutos"))
        }
        return parts.joined(separator: " · ")
    }

    /// Why it failed and what happens next.
    static func failureDetail(_ item: WorkAttentionItem) -> String {
        let reason: String = switch item.errorCode {
        case "file_missing": String(localized: "El archivo o su copia guardada ya no está.")
        case "disk_full": String(localized: "El teléfono se quedó sin espacio.")
        case "file_corrupt": String(localized: "No se pudo leer el archivo.")
        case "job_abandoned_repeatedly": String(localized: "Se detuvo varias veces mientras lo hacía.")
        default: String(localized: "No se pudo completar.")
        }
        if let next = SettingsFormat.date(item.nextRetryAt) {
            return "\(reason) \(String(localized: "Se reintentará sola \(SettingsFormat.relative(next))."))"
        }
        return reason
    }

    /// The group a job type counts in (the contract's mapping).
    static func group(ofJobType type: String) -> WorkGroupId {
        switch type {
        case "embedding", "model_download", "faces": .smartSearch
        case "remote_upload", "backup_upload", "backup_scan", "takeout_import", "space_transfer": .uploads
        case "telegram_import", "inbox_import": .downloads
        case "ocr", "text_extract": .textExtraction
        case "trash_purge", "cache_evict": .trash
        case "sync_snapshot", "journal_export", "account_reload", "space_rekey", "space_unmount": .sync
        default: .thumbnails
        }
    }

    static func jobTitle(_ type: String) -> String {
        switch type {
        case "remote_upload": String(localized: "Subida a tu nube")
        case "backup_upload": String(localized: "Respaldo de una foto")
        case "backup_scan": String(localized: "Búsqueda de fotos nuevas")
        case "takeout_import": String(localized: "Importación de Google Fotos")
        case "space_transfer": String(localized: "Copia a otro espacio")
        case "telegram_import", "inbox_import": String(localized: "Importación de Telegram")
        case "ocr", "text_extract": String(localized: "Lectura de texto")
        case "thumbnail", "pdf_thumbnail", "video_thumbnail", "pack_thumbnails": String(localized: "Miniatura")
        case "video_playback": String(localized: "Copia para reproducir")
        case "metadata": String(localized: "Fecha y detalles")
        case "embedding": String(localized: "Búsqueda por significado")
        case "model_download": String(localized: "Descarga del modelo")
        case "faces": String(localized: "Caras en fotos")
        case "trash_purge": String(localized: "Vaciado de la Papelera")
        case "cache_evict": String(localized: "Limpieza de caché")
        default: String(localized: "Sincronización")
        }
    }

    /// "Falló · hace 3 min · esperando Wi-Fi".
    static func jobDetail(_ job: JobResponse) -> String {
        var parts: [String] = []
        if let date = SettingsFormat.date(job.updatedAt) { parts.append(SettingsFormat.relative(date)) }
        if let reason = job.waitReason.flatMap(BackupWaitReason.init(rawValue:)) {
            parts.append(reason.text)
        } else if job.status == "failed" {
            parts.append(job.error == "job_abandoned_repeatedly"
                ? String(localized: "Se detuvo varias veces mientras lo hacía.")
                : String(localized: "No se pudo completar."))
        } else if job.status == "retrying" {
            parts.append(String(localized: "intento \(job.attempts) de \(job.maxAttempts)"))
        }
        return parts.joined(separator: " · ")
    }

    static func statusTitle(_ status: String) -> LocalizedStringKey {
        switch status {
        case "queued": "En cola"
        case "running": "En curso"
        case "succeeded": "Hecho"
        case "retrying": "Se reintentará"
        default: "Falló"
        }
    }

    static func statusTone(_ status: String) -> BentoTone {
        switch status {
        case "running": .accent
        case "succeeded": .success
        case "retrying": .warning
        case "failed": .danger
        default: .neutral
        }
    }
}

#Preview("Actividad · entradas") {
    ScrollView {
        VStack(spacing: 12) {
            ActivityStatusText(line: .waiting(pending: 340, reason: .wifi))
            ActivityEntryCard(entry: .uploadsFailed(count: 3, jobIDs: ["a", "b", "c"]),
                              button: ActivityEntryButton("Reintentar todos") {}, busy: false)
            ActivityEntryCard(entry: .backend(ActivityAttentionItem(id: "1", kind: "new_device",
                                                                    params: ["name": .string("MacBook de Ana")]),
                                              .reviewDevice, spaceName: nil),
                              button: ActivityEntryButton("Revisar") {}, busy: false)
            ActivityTelegramSends(sends: [ActivityTelegramSend(id: "s", filename: "video.mp4", state: "sending",
                                                               bytesDone: 40_000_000, bytesTotal: 120_000_000)])
        }
        .padding()
    }
    .background(BentoColor.tray)
}
