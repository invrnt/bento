import BentoAPI
import BentoData
import BentoDesign
import Photos
import SwiftUI
import UIKit
import UserNotifications

/// PhotoKit access from the UI: the system prompt, the limited-library picker and the Settings app.
@MainActor
enum PhotoAccess {
    static var status: PHAuthorizationStatus { PHPhotoLibrary.authorizationStatus(for: .readWrite) }

    static func openSettings() {
        guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(url)
    }

    /// "Elegir más fotos": the system picker that changes a limited selection.
    static func presentLimitedPicker() {
        guard let controller = topViewController() else { return openSettings() }
        PHPhotoLibrary.shared().presentLimitedLibraryPicker(from: controller)
    }

    /// The partial-access card's "Permitir todas": full access is only granted in Settings.
    static func managePartialAccess() { openSettings() }

    private static func topViewController() -> UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let window = scenes.flatMap(\.windows).first(where: \.isKeyWindow) ?? scenes.first?.windows.first
        var top = window?.rootViewController
        while let presented = top?.presentedViewController { top = presented }
        return top
    }
}

/// "Elige qué respaldar" (photo-backup.md §1): photo access first, then the Photos albums with the recommended ones on,
/// whether videos go too, and one button that says how much will be backed up.
struct BackupSetupSheet: View {
    let onDone: () -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var access = PhotoAccess.status
    @State private var rows: [BucketRow]?
    @State private var policy: BackupPolicyResponse?
    @State private var draft = ChooserDraft(choices: [:])
    @State private var includeVideos = true
    @State private var failed = false
    @State private var saving = false
    @State private var askingSince: BucketRow?
    @State private var confirmingOff: BucketRow?

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Elige qué respaldar", subtitle: "Si borras algo del teléfono, tu copia sigue en Bento.") {
                dismiss()
            }
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    accessBlock
                    if access == .authorized || access == .limited { chooser }
                }
                .padding(.horizontal, BentoSpacing.s4)
                .padding(.bottom, BentoSpacing.s6)
                .bentoAnimation(.layer, value: rows?.count)
            }
            if access == .authorized || access == .limited, let rows, !rows.isEmpty { footer(rows) }
        }
        .bentoSheetStyle(detents: [.large])
        .task(id: access) { await load() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                services.photoLibrary?.refreshAccess()
                access = PhotoAccess.status
            }
        }
        .confirmationDialog(sinceTitle, isPresented: isPresented($askingSince), titleVisibility: .visible,
                            presenting: askingSince) { row in
            Button("Todo lo que hay") { draft = BackupChooser.toggle(draft, row, on: true, since: .all) }
            Button("Solo lo nuevo desde hoy") { draft = BackupChooser.toggle(draft, row, on: true, since: .newFromToday) }
            Button("Cancelar", role: .cancel) {}
        } message: { row in
            Text("Tiene \(row.count) elementos. Puedes empezar solo con lo nuevo.")
        }
        .confirmationDialog(offTitle, isPresented: isPresented($confirmingOff), titleVisibility: .visible,
                            presenting: confirmingOff) { row in
            Button("Dejar de respaldar", role: .destructive) { draft = BackupChooser.toggle(draft, row, on: false) }
            Button("Cancelar", role: .cancel) {}
        } message: { _ in
            Text("Lo que ya está en tu nube se queda ahí. Las fotos nuevas de esta carpeta no se subirán.")
        }
    }

    private var sinceTitle: Text {
        Text("Qué respaldar de \(askingSince?.name ?? "")")
    }

    private var offTitle: Text {
        Text("¿Dejar de respaldar \(confirmingOff?.name ?? "")?")
    }

    private func isPresented(_ value: Binding<BucketRow?>) -> Binding<Bool> {
        Binding(get: { value.wrappedValue != nil }, set: { if !$0 { value.wrappedValue = nil } })
    }

    // MARK: Access

    @ViewBuilder
    private var accessBlock: some View {
        switch access {
        case .notDetermined:
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                BentoSymbol(.photos, size: .large)
                    .foregroundStyle(BentoColor.accentInk)
                    .frame(width: 56, height: 56)
                    .background(BentoColor.accentSoft, in: BentoShape.rounded(BentoRadius.lg))
                Text("Bento necesita ver tus fotos para respaldarlas")
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                Text("Se cifran en este teléfono antes de salir. Nadie más puede verlas, ni siquiera Telegram.")
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.inkMuted)
                BentoButton("Permitir acceso a Fotos", icon: .photos, variant: .primary, size: .large,
                            fullWidth: true) {
                    Task { await requestAccess() }
                }
            }
            .padding(.top, BentoSpacing.s4)
            .bentoAppear()
        case .denied, .restricted:
            BentoCallout(tone: .warning, title: "Bento no puede ver tus fotos",
                         message: "Permite el acceso en Ajustes › Bento › Fotos para respaldarlas.") {
                BentoButton("Abrir Ajustes", icon: .settings, size: .small) { PhotoAccess.openSettings() }
            }
        case .limited:
            BentoCallout(tone: .warning, title: "Bento solo ve algunas fotos",
                         message: "Solo se respaldan las que elegiste. Elige más o permite todas.") {
                HStack(spacing: BentoSpacing.s2) {
                    BentoButton("Elegir más fotos", size: .small) { PhotoAccess.presentLimitedPicker() }
                    BentoButton("Permitir todas", variant: .ghost, size: .small) { PhotoAccess.openSettings() }
                }
            }
        default:
            EmptyView()
        }
    }

    private func requestAccess() async {
        if let library = services.photoLibrary {
            access = await library.requestAccess()
        } else {
            access = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        }
    }

    // MARK: Chooser

    @ViewBuilder
    private var chooser: some View {
        if let rows {
            let sections = BackupChooser.sections(rows, draft)
            if rows.isEmpty {
                BentoLoadingState("Analizando tu galería para empezar a subir…")
            }
            if !sections.recommended.isEmpty {
                group("Recomendado", sections.recommended)
            }
            if !sections.others.isEmpty {
                group("Otras carpetas", sections.others)
                if sections.hidden > 0 {
                    BentoTextAction("Ver todas (\(sections.hidden + sections.others.count))") {
                        withBentoAnimation(.layer) { draft.expanded = true }
                    }
                }
            }
            BentoSwitchRow("Incluir videos", icon: .videos, isOn: $includeVideos)
        } else if failed {
            BentoErrorState("No se pudo completar la acción. Inténtalo otra vez.") { Task { await load() } }
        } else {
            BentoLoadingState()
        }
    }

    private func group(_ title: LocalizedStringKey, _ rows: [BucketRow]) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            Text(title)
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.inkMuted)
                .accessibilityAddTraits(.isHeader)
            VStack(spacing: 0) {
                ForEach(rows) { row in
                    BucketRowView(row: row, isOn: draft.on(row), since: draft.choice(row).since) { on in set(row, on) }
                    if row.id != rows.last?.id { BentoRowDivider(inset: 64) }
                }
            }
            .background(BentoColor.raised, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        }
    }

    private func set(_ row: BucketRow, _ on: Bool) {
        if on, BackupChooser.asksSince(row) {
            askingSince = row
        } else if !on, BackupChooser.confirmsOff(row) {
            confirmingOff = row
        } else {
            withBentoAnimation(.state) { draft = BackupChooser.toggle(draft, row, on: on) }
        }
    }

    private func footer(_ rows: [BucketRow]) -> some View {
        let summary = BackupChooser.summary(rows, draft)
        return VStack(spacing: BentoSpacing.s2) {
            Text("Se respaldarán \(summary.count) elementos · \(MediaFormat.bytes(summary.bytes))")
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
                .monospacedDigit()
                .contentTransition(.numericText(value: Double(summary.count)))
            BentoButton(primaryTitle(summary),
                        icon: .cloudUpload, variant: .primary, size: .large, fullWidth: true, isLoading: saving) {
                Task { await apply(rows) }
            }
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.raised.shadow(.drop(color: .black.opacity(0.06), radius: 8, y: -2)))
        .bentoAnimation(.state, value: summary)
    }

    private func primaryTitle(_ summary: ChooserSummary) -> LocalizedStringKey {
        if summary.folders == 0 { return "Guardar" }
        return "Respaldar \(summary.count) elementos"
    }

    // MARK: Loading and applying

    private func load() async {
        guard access == .authorized || access == .limited else { return }
        failed = false
        let api = services.api
        do {
            async let policyAnswer = api.getBackupPolicy()
            var suggestions = try await api.backupSuggestions().items
            // The bridge reports albums right after access is granted: look again for a few seconds.
            var attempts = 0
            while suggestions.filter({ $0.kind == "media_store" }).isEmpty, attempts < 6, !Task.isCancelled {
                if rows == nil { rows = [] }
                try await Task.sleep(for: .seconds(1))
                suggestions = try await api.backupSuggestions().items
                attempts += 1
            }
            let sources = try await api.listBackupSources().items
            let policy = try await policyAnswer
            let next = BackupChooser.rows(suggestions: suggestions, sources: sources)
            self.policy = policy
            includeVideos = policy.includeVideos
            let fresh = BackupChooser.initial(next, cameraAuto: policy.cameraAuto)
            // Keep what the person already changed while the list reloads.
            draft = ChooserDraft(choices: fresh.choices.merging(draft.choices) { _, mine in mine },
                                 expanded: draft.expanded)
            rows = next
        } catch is CancellationError {
        } catch {
            if rows == nil || rows?.isEmpty == true { failed = true }
        }
    }

    private func apply(_ rows: [BucketRow]) async {
        saving = true
        defer { saving = false }
        let api = services.api
        let space = services.space.wire()
        let ops = BackupChooser.plan(rows, draft, cameraAuto: policy?.cameraAuto,
                                     todayStartMs: BackupChooser.todayStart())
        do {
            for op in ops {
                switch op {
                case let .add(bucket, label, since):
                    _ = try await api.addBackupSource(body: BackupSourceCreateRequest(
                        bucketId: bucket, kind: "media_store", label: label, sinceMs: since, spaceId: space
                    ))
                case let .update(source, enabled, since):
                    _ = try await api.updateBackupSource(sourceId: source, body: BackupSourcePatchRequest(
                        enabled: enabled, sinceMs: since
                    ))
                case let .cameraAuto(on):
                    _ = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(cameraAuto: on))
                }
            }
            if policy?.includeVideos != includeVideos {
                _ = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(includeVideos: includeVideos))
            }
            _ = try? await api.acknowledgeBackupSuggestions()
            services.invalidations.invalidate(.settings, .activity, .timeline)
            let anyOn = rows.contains { draft.on($0) }
            if anyOn {
                // Progress and "needs your attention" arrive as notifications while Bento is in the background.
                _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .badge, .sound])
                BentoHaptics.perform(.confirm)
                snackbar.show(String(localized: "Empezará cuando haya Wi-Fi"), tone: .success)
            }
            onDone()
        } catch {
            snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
        }
    }
}

/// One album of the chooser: kind tile, name, "1.204 elementos · 3,2 GB", a switch.
private struct BucketRowView: View {
    let row: BucketRow
    let isOn: Bool
    let since: BackupSince
    let onChange: (Bool) -> Void

    var body: some View {
        Toggle(isOn: Binding(get: { isOn }, set: onChange)) {
            HStack(spacing: 14) {
                BentoRowIcon(icon, tint: row.recommended ? BentoColor.accentInk : BentoColor.inkMuted,
                             background: row.recommended ? BentoColor.accentSoft : BentoColor.subtle)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: BentoSpacing.s2) {
                        Text(verbatim: row.name).bentoFont(.body).foregroundStyle(BentoColor.ink).lineLimit(1)
                        if row.isNew { BentoBadge("Nueva", tone: .accent) }
                    }
                    Text(verbatim: stats).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted).monospacedDigit()
                    if let hint {
                        Text(hint).bentoFont(.caption).foregroundStyle(BentoColor.inkSubtle)
                    }
                }
            }
        }
        .tint(BentoColor.accent)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s3)
    }

    private var icon: BentoIcon {
        switch row.kind {
        case .camera: .photos
        case .screenshots, .screenRecordings: .screenshots
        case .messaging: .telegram
        case .downloads: .download
        default: .albums
        }
    }

    private var stats: String {
        if row.placeholder { return String(localized: "Aún no hay fotos · se respaldarán cuando hagas la primera") }
        let count = String(localized: "\(row.count) elementos")
        var text = row.sizeBytes > 0 ? "\(count) · \(MediaFormat.bytes(row.sizeBytes))" : count
        if isOn, since == .newFromToday { text = String(localized: "\(text) · solo lo nuevo") }
        return text
    }

    private var hint: LocalizedStringKey? {
        switch row.kind {
        case .camera: "Fotos y videos que haces con el teléfono"
        case .messaging: "Suele tener memes y fotos reenviadas"
        default: nil
        }
    }
}

// MARK: - Free up space

/// "Liberar espacio": deletes from the phone the photos that are already uploaded and verified. The system asks
/// for confirmation; Bento keeps their thumbnails, so the timeline does not change.
struct FreeUpSpaceSheet: View {
    let onDone: () -> Void
    @Environment(PhotosServices.self) private var services
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @Environment(\.dismiss) private var dismiss
    @State private var preview: FreeUpSpacePreviewResponse?
    @State private var failed = false
    @State private var working = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Liberar espacio", subtitle: "Borra del teléfono las fotos que ya están en tu nube.") {
                dismiss()
            }
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                if let preview {
                    if preview.count == 0 {
                        BentoCallout(tone: .neutral, message: "No hay nada que liberar todavía: lo que queda en el teléfono aún no está en tu nube.",
                                     icon: .cloudDone)
                    } else {
                        HStack(alignment: .firstTextBaseline, spacing: BentoSpacing.s2) {
                            Text(verbatim: MediaFormat.bytes(preview.totalBytes))
                                .bentoFont(.hero)
                                .foregroundStyle(BentoColor.ink)
                                .contentTransition(.numericText())
                        }
                        Text("\(preview.count) fotos ya están en tu nube · \(MediaFormat.bytes(preview.totalBytes))")
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.inkMuted)
                        BentoCallout(tone: .accent,
                                     message: "Solo se borran las que están subidas y verificadas. Bento conserva las miniaturas: tu línea de tiempo no cambia.",
                                     icon: .shield)
                        BentoButton("Liberar \(MediaFormat.bytes(preview.totalBytes)) en este teléfono", icon: .delete,
                                    variant: .primary, size: .large, fullWidth: true, isLoading: working) {
                            Task { await free(preview) }
                        }
                    }
                } else if failed {
                    BentoErrorState("No se pudo completar la acción. Inténtalo otra vez.") { Task { await load() } }
                } else {
                    BentoLoadingState()
                }
            }
            .padding(BentoSpacing.s4)
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.medium])
        .task { await load() }
    }

    private func load() async {
        failed = false
        do {
            preview = try await services.api.freeUpSpacePreview()
        } catch {
            failed = true
        }
    }

    private func free(_ preview: FreeUpSpacePreviewResponse) async {
        guard let library = services.photoLibrary else { return }
        working = true
        defer { working = false }
        let mediaIDs = preview.items.map(\.mediaId)
        do {
            let mapping = try await Task.detached { try library.localIdentifiers(forMediaIDs: mediaIDs) }.value
            let localIDs = Array(Set(mapping.values))
            guard !localIDs.isEmpty else {
                snackbar.show(String(localized: "No se borró nada del teléfono."))
                return
            }
            try await PHPhotoLibrary.shared().performChanges {
                PHAssetChangeRequest.deleteAssets(PHAsset.fetchAssets(withLocalIdentifiers: localIDs, options: nil))
            }
            let removed = Set(localIDs)
            let deleted = mapping.filter { removed.contains($0.value) }.map(\.key)
            let answer = try await services.api.freeUpSpaceConfirm(body: FreeUpSpaceConfirmRequest(mediaIds: deleted))
            let gone = Set(deleted)
            let bytes = preview.items.filter { gone.contains($0.mediaId) }.reduce(0) { $0 + $1.sizeBytes }
            services.invalidations.invalidate(.timelineContent, .settings)
            BentoHaptics.perform(.confirm)
            snackbar.show(String(localized: "Listo: se liberaron \(MediaFormat.bytes(bytes)) (\(answer.freed) fotos)"),
                          tone: .success)
            onDone()
        } catch let error as PHPhotosError where error.code == .userCancelled {
            snackbar.show(String(localized: "No se borró nada del teléfono."))
        } catch {
            snackbar.show(String(localized: "No se pudo completar la acción. Inténtalo otra vez."), tone: .danger)
        }
    }
}

#Preview("Bucket rows") {
    VStack(spacing: 0) {
        BucketRowView(row: BucketRow(id: "1", bucketID: "1", name: "Recientes", kind: .camera, count: 1204,
                                     sizeBytes: 3_400_000_000, recommended: true),
                      isOn: true, since: .all) { _ in }
        BucketRowView(row: BucketRow(id: "2", bucketID: "2", name: "WhatsApp", kind: .messaging, count: 842,
                                     isNew: true),
                      isOn: false, since: .all) { _ in }
    }
    .background(BentoColor.raised)
    .padding()
}
