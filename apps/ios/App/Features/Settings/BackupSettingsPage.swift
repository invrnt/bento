import BentoAPI
import BentoDesign
import SwiftUI

/// Ajustes › Respaldo del teléfono (Android's `BackupSettingsContent`): the header line, access cards, the switch,
/// pause and Respaldar ahora, the folders, when to back up, and Liberar espacio.
struct BackupSettingsPage: View {
    let model: AppModel
    @State private var backup: BackupModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    init(model: AppModel) {
        self.model = model
        _backup = State(initialValue: BackupModel(api: model.activity.api, engine: model.engine,
                                                  notifications: model.notifications, activity: model.activity,
                                                  background: model.background))
    }

    private var settings: SettingsModel { model.settings }

    var body: some View {
        SettingsPageScaffold(title: "Respaldo del teléfono", onRefresh: { await backup.load() }) {
            BackupHeaderCard(header: backup.header, pending: backup.status?.pending ?? 0)
                .bentoAppear(order: 0)

            cards
                .bentoAppear(order: 1)

            if backup.failed || settings.failed { SettingsFailure() }

            BentoSection {
                SettingsSwitchRow(title: "Respaldo del teléfono",
                                  summary: "Cifra y guarda las fotos de este teléfono en tu nube.",
                                  symbol: "icloud.and.arrow.up", isOn: switchBinding, enabled: !backup.saving)
                    .accessibilityIdentifier("backup-switch")
                if backup.configuredOn {
                    let paused = backup.policy?.paused == true
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: paused ? "Reanudar" : "Pausar respaldo",
                                symbol: paused ? "play.fill" : "pause.fill",
                                tone: paused ? .accent : .neutral, showsChevron: false) {
                        Task { await backup.setPaused(!paused) }
                    }
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Respaldar ahora", summary: "Una vez, aunque no haya Wi-Fi.",
                                symbol: "arrow.clockwise", showsChevron: false, isLoading: backup.runningNow) {
                        Task { await backup.runNow() }
                    }
                    .disabled(backup.runningNow || (backup.status?.pending ?? 0) == 0)
                }
            }
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: backup.configuredOn)
            .bentoAppear(order: 2)

            foldersSection
                .bentoAppear(order: 3)

            policySection
                .bentoAppear(order: 4)

            BentoSection {
                SettingsRow(title: "Liberar espacio", summary: "Borra del teléfono las fotos que ya están en tu nube.",
                            symbol: "eraser") {
                    Task { await backup.openFreeUp() }
                }
                .disabled(!backup.access.canRead)
            }
            .bentoAppear(order: 5)
        }
        .task { await backup.load() }
        .task(id: model.activity.jobsVersion) { await backup.load() }
        .onChange(of: scenePhase) { _, phase in
            // Access may have changed in Settings while Bento was away.
            if phase == .active { Task { await backup.load() } }
        }
        .sheet(isPresented: Binding(get: { backup.chooser != nil }, set: { if !$0 { backup.chooser = nil } })) {
            BackupChooserSheet(backup: backup, wifiOnly: settings.phone?.wifiOnly ?? true)
        }
        .sheet(isPresented: $backup.showsRationale) {
            PhotoAccessSheet(onContinue: { Task { await backup.requestAccess() } })
        }
        .sheet(isPresented: Binding(get: { backup.freeUp != nil }, set: { if !$0 { backup.closeFreeUp() } })) {
            FreeUpSheet(backup: backup)
        }
    }

    private var switchBinding: Binding<Bool> {
        Binding(
            get: { backup.configuredOn && backup.access != .denied },
            set: { on in
                if on { backup.turnOn() } else { Task { await backup.turnOff() } }
            }
        )
    }

    // MARK: Cards

    @ViewBuilder
    private var cards: some View {
        switch backup.access {
        case .denied where backup.configuredOn:
            BentoAttentionCard("Bento ya no puede ver tus fotos",
                               message: "El acceso se quitó en los ajustes del teléfono. Lo ya respaldado sigue en tu nube.",
                               actionTitle: "Permitir acceso", tone: .warning,
                               onAction: { SystemLinks.appSettings() })
        case .denied where backup.deniedThisSession:
            BentoCallout(tone: .warning, title: "El respaldo sigue apagado",
                         message: "Sin acceso a tus fotos no se respalda nada. Puedes subir fotos desde Archivos con el selector de fotos.") {
                BentoButton("Abrir ajustes del teléfono", variant: .secondary, size: .small) {
                    SystemLinks.appSettings()
                }
            }
        case .limited:
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                BentoCallout(tone: .accent,
                             title: backup.visibleCount == 1 ? "Bento solo ve 1 foto"
                                 : "Bento solo ve \(backup.visibleCount) fotos",
                             message: "Solo se respaldan las que elegiste.")
                HStack(spacing: BentoSpacing.s2) {
                    BentoButton("Permitir todas", variant: .primary, size: .small) { SystemLinks.appSettings() }
                    BentoButton("Elegir más", variant: .secondary, size: .small) { backup.chooseMorePhotos() }
                }
            }
        default:
            EmptyView()
        }
        if !backup.newFolders.isEmpty {
            let names = backup.newFolders.map(\.name).joined(separator: ", ")
            let count = backup.newFolders.count
            BentoAttentionCard(count == 1 ? "Hay 1 carpeta nueva" : "Hay \(count) carpetas nuevas",
                               message: "\(names)", actionTitle: "Revisar", icon: .cloudUpload,
                               onAction: { backup.reviewNewFolders() })
        }
    }

    // MARK: Folders

    private var foldersSection: some View {
        let active = backup.activeRows
        return BentoSection("Carpetas del teléfono") {
            SettingsRow(title: "Elige qué respaldar", summary: foldersSummary(active.count),
                        symbol: "folder.badge.gearshape") { backup.turnOn() }
                .accessibilityIdentifier("backup-folders")
            ForEach(active) { row in
                BentoRowDivider(inset: 66)
                SettingsInfoRow("\(row.name)", summary: "\(BackupCopy.folderStatus(row))",
                                symbol: BackupCopy.symbol(row.kind))
            }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: active.map(\.key))
    }

    private func foldersSummary(_ count: Int) -> LocalizedStringKey {
        switch count {
        case 0: "Ninguna carpeta se respalda"
        case 1: "1 carpeta se respalda"
        default: "\(count) carpetas se respaldan"
        }
    }

    // MARK: Policy

    private var policySection: some View {
        let phone = settings.phone
        let wifiOnly = phone?.wifiOnly ?? true
        let includeVideos = backup.policy?.includeVideos ?? true
        return VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            BentoSection("Cuándo respaldar") {
                if phone?.isHidden(PhoneSettings.wifiOnlyKey) != true {
                    SettingsSwitchRow(title: "Solo con Wi-Fi", summary: "No usa tus datos móviles.", symbol: "wifi",
                                      isOn: Binding(get: { wifiOnly },
                                                    set: { on in Task { await settings.setWifiOnly(on) } }),
                                      enabled: phone != nil && phone?.isLocked(PhoneSettings.wifiOnlyKey) != true)
                    BentoRowDivider(inset: 66)
                }
                SettingsSwitchRow(title: "Incluir videos", symbol: "video",
                                  isOn: Binding(get: { includeVideos },
                                                set: { on in Task { await backup.setIncludeVideos(on) } }),
                                  enabled: backup.policy != nil && !backup.saving)
                if phone?.isHidden(PhoneSettings.videosOnMeteredKey) != true {
                    BentoRowDivider(inset: 66)
                    SettingsSwitchRow(title: "Videos solo con Wi-Fi", symbol: "film",
                                      isOn: Binding(get: { !(phone?.videosOnMetered ?? false) },
                                                    set: { on in Task { await settings.setVideosOnMetered(!on) } }),
                                      enabled: phone != nil && !wifiOnly && includeVideos
                                          && phone?.isLocked(PhoneSettings.videosOnMeteredKey) != true)
                }
                if phone?.isHidden(PhoneSettings.onlyChargingKey) != true {
                    BentoRowDivider(inset: 66)
                    SettingsSwitchRow(title: "Solo mientras carga", symbol: "powerplug",
                                      isOn: Binding(get: { phone?.onlyCharging ?? false },
                                                    set: { on in Task { await settings.setOnlyCharging(on) } }),
                                      enabled: phone != nil && phone?.isLocked(PhoneSettings.onlyChargingKey) != true)
                }
            }
            SettingsNote("El respaldo se pausa solo con batería baja, si el teléfono está caliente o con el modo de bajo consumo.")
            SettingsNote("iOS decide cuándo Bento trabaja en segundo plano: con la app abierta el respaldo va más rápido.")
        }
    }
}

/// "Todo respaldado ✓ · hace 3 min", with its tone, as the page's first line.
struct BackupHeaderCard: View {
    let header: BackupHeader
    let pending: Int
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            HStack(spacing: BentoSpacing.s3) {
                Image(systemName: header.symbol)
                    .font(.system(size: 20, weight: .semibold))
                    .foregroundStyle(header.tone == .neutral ? BentoColor.inkMuted : header.tone.ink)
                    .frame(width: 44, height: 44)
                    .background(header.tone == .neutral ? BentoColor.subtle : header.tone.soft, in: Circle())
                    .symbolEffect(.pulse, isActive: isRunning && !reduceMotion)
                    .contentTransition(.symbolEffect(.replace))
                    .accessibilityHidden(true)
                Text(verbatim: header.text(now: context.date))
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                    .contentTransition(.numericText())
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(BentoSpacing.s4)
            .background(BentoColor.raised, in: BentoShape.card)
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: header)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.updatesFrequently)
        }
    }

    private var isRunning: Bool {
        if case .running = header { true } else { false }
    }
}

/// Texts of the folder rows (Android's `FolderStatusRow`).
enum BackupCopy {
    static func stats(_ row: SettingsBucketRow) -> String {
        let count = row.count == 1 ? String(localized: "1 elemento") : String(localized: "\(row.count) elementos")
        return row.sizeBytes > 0 ? "\(count) · \(SettingsFormat.bytes(row.sizeBytes))" : count
    }

    static func folderStatus(_ row: SettingsBucketRow) -> String {
        let stats = stats(row)
        if row.placeholder { return String(localized: "Aún no hay fotos · se respaldarán cuando hagas la primera") }
        if row.error != nil { return String(localized: "\(stats) · hubo un problema, se reintentará") }
        if row.pending > 0 {
            return row.pending == 1 ? String(localized: "\(stats) · queda 1")
                : String(localized: "\(stats) · quedan \(row.pending)")
        }
        if row.active && !row.scanned { return String(localized: "\(stats) · preparando respaldo…") }
        if row.since == .newFromToday { return String(localized: "\(stats) · solo lo nuevo") }
        return String(localized: "\(stats) · todo respaldado")
    }

    static func symbol(_ kind: SettingsBucketKind) -> String {
        switch kind {
        case .camera: "camera"
        case .screenshots: "camera.viewfinder"
        case .screenRecordings: "record.circle"
        case .messaging: "bubble.left.and.bubble.right"
        case .downloads: "arrow.down.circle"
        case .apps: "app.badge"
        case .other: "photo.on.rectangle"
        }
    }
}

// MARK: - Sheets

/// Why Bento asks for the photos before the system prompt (Android's rationale sheet).
struct PhotoAccessSheet: View {
    let onContinue: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Acceso a tus fotos", onClose: { dismiss() })
            Image(systemName: "photo.stack")
                .font(.system(size: 36, weight: .medium))
                .foregroundStyle(BentoColor.accentInk)
                .frame(width: 72, height: 72)
                .background(BentoColor.accentSoft, in: BentoShape.rounded(BentoRadius.lg))
                .accessibilityHidden(true)
            Text("Bento necesita ver tus fotos y videos para cifrarlos y guardarlos en tu nube. Puedes elegir solo algunas.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
            Spacer(minLength: 0)
            BentoButton("Continuar", variant: .primary, size: .large, fullWidth: true, action: onContinue)
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.medium])
    }
}

/// "Elige qué respaldar" (Android's `BackupChooserScreen`): recommended folders, the others, the summary and the
/// button that applies it.
struct BackupChooserSheet: View {
    let backup: BackupModel
    let wifiOnly: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var applying = false

    var body: some View {
        let draft = backup.chooser ?? SettingsChooserDraft(choices: [:])
        let sections = BackupChooserRules.sections(backup.rows, draft)
        let summary = BackupChooserRules.summary(backup.rows, draft)
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    if !sections.recommended.isEmpty {
                        BentoSection("Recomendado") {
                            folderRows(sections.recommended, draft)
                        }
                        .bentoAppear(order: 0)
                    }
                    if !sections.others.isEmpty {
                        BentoSection("Otras carpetas") {
                            folderRows(sections.others, draft)
                            if sections.hidden > 0 {
                                BentoRowDivider()
                                SettingsRow(title: "Ver todas (\(sections.hidden + sections.others.count))",
                                            symbol: "chevron.down", showsChevron: false) {
                                    withBentoAnimation(.settle) { backup.expandChooser() }
                                }
                            }
                        }
                        .bentoAppear(order: 1)
                    }
                    if backup.rows.isEmpty && backup.loaded {
                        BentoEmptyState("Aún no hay fotos",
                                        message: "Se respaldarán cuando hagas la primera.", icon: .photos,
                                        compact: true)
                    }
                    SettingsNote("Si borras algo del teléfono, tu copia sigue en Bento.")
                    if backup.failed { SettingsFailure() }
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s4)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: draft)
            }
            .background(BentoColor.tray)
            .safeAreaInset(edge: .bottom) { footer(summary) }
            .navigationTitle("Elige qué respaldar")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancelar") { dismiss() }
                }
            }
        }
        .confirmationDialog(confirmOffTitle, isPresented: Binding(
            get: { backup.confirmOff != nil }, set: { if !$0 { backup.confirmOff = nil } }
        ), titleVisibility: .visible, presenting: backup.confirmOff) { row in
            Button("Dejar de respaldar", role: .destructive) { backup.confirmTurnOff(row) }
        } message: { _ in
            Text("Lo que ya está en tu nube se queda. Bento dejará de respaldar esta carpeta.")
        }
        .confirmationDialog(askSinceTitle, isPresented: Binding(
            get: { backup.askSince != nil }, set: { if !$0 { backup.askSince = nil } }
        ), titleVisibility: .visible, presenting: backup.askSince) { row in
            Button("Todo lo que hay") { backup.chooseSince(row, .all) }
            Button("Solo lo nuevo desde hoy") { backup.chooseSince(row, .newFromToday) }
        } message: { row in
            Text("Tiene \(row.count) elementos. Puedes empezar solo con lo nuevo.")
        }
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
        .presentationCornerRadius(BentoRadius.xl)
    }

    private var confirmOffTitle: Text {
        Text("Dejar de respaldar \(backup.confirmOff?.name ?? "")")
    }

    private var askSinceTitle: Text {
        Text("Qué respaldar de \(backup.askSince?.name ?? "")")
    }

    @ViewBuilder
    private func folderRows(_ rows: [SettingsBucketRow], _ draft: SettingsChooserDraft) -> some View {
        ForEach(Array(rows.enumerated()), id: \.element.key) { index, row in
            if index > 0 { BentoRowDivider(inset: 66) }
            HStack(spacing: BentoSpacing.s2) {
                SettingsSwitchRow(title: "\(row.name)", summary: "\(rowSummary(row, draft))",
                                  symbol: BackupCopy.symbol(row.kind),
                                  isOn: Binding(get: { draft.on(row) }, set: { backup.toggle(row, on: $0) }))
                if row.isNew || draft.highlight.contains(row.key) {
                    BentoBadge("Nueva", tone: .accent)
                        .padding(.trailing, BentoSpacing.s2)
                }
            }
        }
    }

    private func rowSummary(_ row: SettingsBucketRow, _ draft: SettingsChooserDraft) -> String {
        if row.placeholder { return String(localized: "Aún no hay fotos · se respaldarán cuando hagas la primera") }
        let stats = BackupCopy.stats(row)
        if draft.on(row) && draft.choice(row).since == .newFromToday {
            return String(localized: "\(stats) · solo lo nuevo")
        }
        if row.kind == .messaging { return "\(stats) · \(String(localized: "Suele tener memes y fotos reenviadas"))" }
        if row.kind == .camera { return String(localized: "Fotos y videos que haces con el teléfono") + " · \(stats)" }
        return stats
    }

    private func footer(_ summary: SettingsChooserSummary) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            Group {
                if summary.folders == 0 {
                    Text("Ninguna carpeta se respalda")
                } else {
                    let count = summary.count == 1 ? String(localized: "Se respaldará 1 elemento")
                        : String(localized: "Se respaldarán \(summary.count) elementos")
                    Text(verbatim: "\(count) · \(SettingsFormat.bytes(summary.bytes))")
                        .contentTransition(.numericText())
                }
                if wifiOnly && summary.count > 0 {
                    Text("Empezará cuando haya Wi-Fi")
                }
            }
            .bentoFont(.metadata)
            .foregroundStyle(BentoColor.inkMuted)
            BentoButton(buttonTitle(summary), variant: .primary, size: .large, fullWidth: true, isLoading: applying) {
                Task {
                    applying = true
                    let ok = await backup.applyChooser()
                    applying = false
                    if !ok { BentoHaptics.perform(.reject) }
                }
            }
            .disabled(!backup.chooserChanged && backup.configuredOn)
            .accessibilityIdentifier("backup-chooser-apply")
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
        .background(.regularMaterial)
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: summary)
    }

    private func buttonTitle(_ summary: SettingsChooserSummary) -> LocalizedStringKey {
        if summary.folders == 0 { return "Guardar" }
        return summary.count == 1 ? "Respaldar 1 elemento" : "Respaldar \(summary.count) elementos"
    }
}

/// Liberar espacio (Android's `FreeUpSheet`): how much is already in the cloud, then the system's delete prompt.
struct FreeUpSheet: View {
    let backup: BackupModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Liberar espacio", onClose: { dismiss() })
            Group {
                switch backup.freeUp {
                case .loading?, nil:
                    BentoLoadingState("Cargando…")
                case let .preview(preview)? where preview.count == 0:
                    message("No hay nada que liberar todavía: lo que queda en el teléfono aún no está en tu nube.",
                            symbol: "checkmark.icloud")
                    closeButton
                case let .preview(preview)?:
                    let size = SettingsFormat.bytes(preview.totalBytes)
                    message(preview.count == 1 ? "1 foto ya está en tu nube · \(size)"
                        : "\(preview.count) fotos ya están en tu nube · \(size)", symbol: "icloud.and.arrow.up")
                    SettingsNote("Solo se borran las que están subidas y verificadas. Bento conserva las miniaturas: tu línea de tiempo no cambia.")
                    BentoButton("Liberar \(size) en este teléfono", variant: .primary, size: .large, fullWidth: true) {
                        Task { await backup.confirmFreeUp() }
                    }
                case .deleting?:
                    BentoLoadingState("Liberando espacio…")
                case let .done(count, bytes)?:
                    let size = SettingsFormat.bytes(bytes)
                    message(count == 1 ? "Listo: se liberaron \(size) (1 foto)"
                        : "Listo: se liberaron \(size) (\(count) fotos)",
                            symbol: "checkmark.circle.fill", tone: .success)
                    closeButton
                case .cancelled?:
                    message("No se borró nada del teléfono.", symbol: "xmark.circle")
                    closeButton
                case .failed?:
                    BentoCallout(tone: .danger, message: "No se pudo completar la acción. Inténtalo otra vez.")
                    BentoButton("Reintentar", variant: .secondary, fullWidth: true) {
                        Task { await backup.openFreeUp() }
                    }
                }
            }
            .transition(.bentoSettle(reduceMotion: reduceMotion))
            Spacer(minLength: 0)
        }
        .padding(BentoSpacing.s5)
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: backup.freeUp)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.medium])
    }

    private func message(_ text: LocalizedStringKey, symbol: String, tone: BentoTone = .accent) -> some View {
        HStack(alignment: .top, spacing: BentoSpacing.s3) {
            SettingsGlyph(symbol: symbol, tone: tone)
            Text(text).bentoFont(.body).foregroundStyle(BentoColor.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }

    private var closeButton: some View {
        BentoButton("Cerrar", variant: .secondary, fullWidth: true) { dismiss() }
    }
}
