import BentoDesign
import BentoEngine
import SwiftUI

/// Cuenta y actividad (product/android.md §7): who is signed in and how much is in the cloud, the one status line,
/// what moves and what needs the person, then the way to Actividad, Dispositivos, Papelera and Ajustes. Half height
/// first, full on drag; everything follows the engine live while it is open.
struct AccountSheet: View {
    let model: AppModel
    let onOpen: (AppRoute) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var toggled = 0

    private var store: ActivityStore { model.activity }

    var body: some View {
        let overview = store.overview
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                header(overview)
                    .padding(.top, BentoSpacing.s6)
                    .bentoAppear(order: 0)

                ActivityDetails(store: store, navigation: navigation)
                    .bentoAppear(order: 1)

                if overview.localOnly {
                    BentoCallout(tone: .accent, title: "Vincula este iPhone",
                                 message: "Pronto podrás vincularlo con tu Telegram o con otro dispositivo de Bento.",
                                 icon: .link)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                        .bentoAppear(order: 2)
                }

                BentoSection {
                    if overview.backupOn {
                        pauseRow(overview)
                        BentoRowDivider(inset: 66)
                    }
                    SettingsRow(title: "Actividad", summary: activitySummary(overview), symbol: "waveform.path.ecg",
                                value: attentionValue(overview)) { onOpen(.activity) }
                        .accessibilityIdentifier("account-activity")
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Dispositivos", symbol: "laptopcomputer.and.iphone",
                                value: devicesValue(overview)) { onOpen(.devices) }
                        .accessibilityIdentifier("account-devices")
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Papelera", symbol: "trash") { onOpen(.collection(.trash)) }
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Ajustes", symbol: "gearshape") { onOpen(.settings) }
                        .accessibilityIdentifier("account-settings")
                }
                .bentoAppear(order: 3)
            }
            .bentoGutters()
            .padding(.bottom, BentoSpacing.s6)
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: overview.localOnly)
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: overview.backupOn)
        }
        .background(BentoColor.raised)
        .bentoSheetStyle()
        .sensoryFeedback(.selection, trigger: toggled)
        .task { await store.followTransfers() }
        .task { store.refresh() }
    }

    private var navigation: ActivityNavigation {
        ActivityNavigation(
            onDevices: { onOpen(.devices) },
            onReviewDevice: { onOpen(.deviceReview($0)) },
            onAccountSettings: { onOpen(.settingsPage(.account)) },
            onBackupSettings: { onOpen(.settingsPage(.backup)) },
            onActivity: { onOpen(.activity) }
        )
    }

    // MARK: Header

    private func header(_ overview: ActivityOverview) -> some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoAvatar(name: overview.accountName ?? "Bento", status: overview.avatar, progress: overview.progress,
                        size: 52)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: overview.accountName ?? String(localized: "Cuenta y actividad"))
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                    .lineLimit(1)
                    .accessibilityAddTraits(.isHeader)
                if let usage = usageLine(overview) {
                    Text(verbatim: usage)
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                        .contentTransition(.numericText())
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            BentoIconButton(.close, label: "Cerrar", variant: .secondary, dense: true) { dismiss() }
        }
        .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: overview.usageBytes)
    }

    /// "12,4 GB en tu nube · 3 dispositivos" (Android's account card line).
    private func usageLine(_ overview: ActivityOverview) -> String? {
        guard !overview.localOnly, let bytes = overview.usageBytes else { return nil }
        let usage = String(localized: "\(SettingsFormat.bytes(bytes)) en tu nube")
        guard let devices = overview.devices, devices > 0 else { return usage }
        let count = devices == 1 ? String(localized: "1 dispositivo") : String(localized: "\(devices) dispositivos")
        return "\(usage) · \(count)"
    }

    // MARK: Rows

    @ViewBuilder
    private func pauseRow(_ overview: ActivityOverview) -> some View {
        if overview.paused {
            SettingsRow(title: "Reanudar respaldo", summary: "El respaldo de fotos está en pausa",
                        symbol: "play.fill", tone: .accent, showsChevron: false, isLoading: store.busy) {
                toggled += 1
                Task {
                    let ok = await store.setPaused(false)
                    if ok, (store.overview.backup?.pending ?? 0) > 0 { model.background?.startBackupTransfer() }
                }
            }
        } else {
            SettingsRow(title: "Pausar respaldo", summary: "Hasta que lo reanudes",
                        symbol: "pause.fill", showsChevron: false, isLoading: store.busy) {
                toggled += 1
                model.background?.stopTransfer()
                Task { await store.setPaused(true) }
            }
        }
    }

    private func activitySummary(_ overview: ActivityOverview) -> LocalizedStringKey {
        overview.transferring ? "Transferencias, historial y errores" : "Historial y errores"
    }

    private func attentionValue(_ overview: ActivityOverview) -> LocalizedStringKey? {
        let count = overview.attention.count
        return count > 0 ? "\(count)" : nil
    }

    private func devicesValue(_ overview: ActivityOverview) -> LocalizedStringKey? {
        guard let devices = overview.devices, devices > 0, !overview.localOnly else { return nil }
        return "\(devices)"
    }
}
