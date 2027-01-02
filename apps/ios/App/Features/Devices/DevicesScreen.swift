import BentoAPI
import BentoDesign
import SwiftUI

/// Where Dispositivos leads outside itself (flows other parts of the app own).
struct DevicesNavigation {
    var onAddDevice: () -> Void = {}
    var onConnectTelegram: () -> Void = {}
    /// A join request ("Un dispositivo nuevo quiere unirse" › Revisar), by request id.
    var onReviewRequest: (String) -> Void = { _ in }
}

/// Dispositivos (Android's `DevicesScreen`): every device of the cloud ("Este teléfono" first) with its platform and
/// last seen, join requests and devices to review on top, rename and remove from each row, and Añadir dispositivo.
struct DevicesScreen: View {
    let model: AppModel
    let navigation: DevicesNavigation
    @State private var devices: DevicesModel
    @State private var optionsFor: DeviceResponse?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(model: AppModel, navigation: DevicesNavigation) {
        self.model = model
        self.navigation = navigation
        _devices = State(initialValue: DevicesModel(api: model.activity.api))
    }

    var body: some View {
        SettingsPageScaffold(title: "Dispositivos", onRefresh: { await devices.load() }) {
            Text("Todos los dispositivos conectados a tu nube. Cada uno tiene su propia sesión de Telegram.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .bentoAppear(order: 0)

            content
        }
        .safeAreaInset(edge: .bottom) {
            if !devices.localOnly && !devices.loading && !devices.loadFailed {
                BentoButton("Añadir dispositivo", icon: .add, variant: .primary, size: .large, fullWidth: true,
                            action: navigation.onAddDevice)
                    .accessibilityIdentifier("devices-add")
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.vertical, BentoSpacing.s3)
                    .background(.regularMaterial)
                    .transition(.bentoSlideUp(reduceMotion: reduceMotion))
            }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: devices.devices.map(\.id))
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: devices.requests.map(\.id))
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: devices.notice)
        .task { await devices.load() }
        .task(id: model.activity.syncVersion) { await devices.load() }
        .task { await devices.watchRequests() }
        .modifier(DeviceSheets(devices: devices, optionsFor: $optionsFor) {
            Task { await model.settings.load() }
        })
    }

    @ViewBuilder
    private var content: some View {
        if devices.loading {
            BentoLoadingState("Cargando tus dispositivos…")
                .frame(maxWidth: .infinity, minHeight: 200)
        } else if devices.localOnly {
            BentoEmptyState("Usa Bento en todos tus dispositivos",
                            message: "Conecta tu Telegram para añadir otros dispositivos y mantenerlos sincronizados.",
                            icon: .devices) {
                BentoButton("Conectar mi Telegram", variant: .primary, action: navigation.onConnectTelegram)
            }
        } else if devices.loadFailed {
            BentoErrorState("No se pudieron cargar tus dispositivos.", onRetry: { Task { await devices.load() } })
        } else {
            if let notice = devices.notice {
                RemovalNoticeCard(notice: notice) { devices.notice = nil }
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            ForEach(devices.requests, id: \.id) { request in
                BentoAttentionCard("Un dispositivo nuevo quiere unirse",
                                   message: "«\(DeviceLabels.displayName(request.deviceName, platform: request.platform))» pidió acceso a tu nube. Revisa que sea tuyo antes de añadirlo.",
                                   actionTitle: "Revisar", tone: .warning, icon: .devices,
                                   onAction: { navigation.onReviewRequest(request.id) })
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            ForEach(devices.pendingReviews, id: \.id) { device in
                DeviceReviewCard(device: device, devices: devices)
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            BentoSection("Conectados a tu nube") {
                ForEach(Array(devices.devices.enumerated()), id: \.element.id) { index, device in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    DeviceRow(device: device) { optionsFor = device }
                        .contextMenu {
                            Button { devices.startRename(device) } label: {
                                Label("Renombrar", systemImage: "pencil")
                            }
                            if !device.current {
                                Button(role: .destructive) { devices.startRemoval(device) } label: {
                                    Label("Quitar dispositivo", systemImage: "trash")
                                }
                            }
                        }
                }
            }
            .bentoAppear(order: 1)
        }
    }
}

/// One device: platform tile, name ("Este teléfono" for this one), last seen.
struct DeviceRow: View {
    let device: DeviceResponse
    let action: () -> Void

    var body: some View {
        TimelineView(.periodic(from: .now, by: 60)) { context in
            SettingsRow(title: "\(title)", summary: "\(DeviceCopy.lastSeen(device, now: context.date))",
                        symbol: DeviceLabels.symbol(device.platform), tone: device.current ? .accent : .neutral,
                        value: device.needsReview ? "Nuevo" : nil, action: action)
        }
        .accessibilityHint(Text("Opciones de «\(title)»"))
    }

    private var title: String {
        let name = DeviceLabels.displayName(device.name, platform: device.platform)
        return device.current ? "\(name) · \(String(localized: "Este teléfono"))" : name
    }
}

enum DeviceCopy {
    /// "Activo ahora" within 5 minutes, "Visto hace 3 h", or "Añadido el 30 de diciembre de 2026".
    static func lastSeen(_ device: DeviceResponse, now: Date = .now) -> String {
        if let seen = SettingsFormat.date(device.lastSeenAt) {
            if now.timeIntervalSince(seen) < DevicesModel.activeWindow { return String(localized: "Activo ahora") }
            return String(localized: "Visto \(SettingsFormat.relative(seen, now: now))")
        }
        let added = SettingsFormat.date(device.addedAt).map(SettingsFormat.longDate) ?? ""
        return String(localized: "Añadido el \(added)")
    }
}

/// "Se añadió «X» a tu nube": Es mío acknowledges it; No lo reconozco opens the removal.
struct DeviceReviewCard: View {
    let device: DeviceResponse
    let devices: DevicesModel

    var body: some View {
        let name = DeviceLabels.displayName(device.name, platform: device.platform)
        let added = SettingsFormat.date(device.firstSeenAt ?? device.addedAt).map(SettingsFormat.longDate) ?? ""
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            HStack(alignment: .top, spacing: BentoSpacing.s3) {
                SettingsGlyph(symbol: "exclamationmark.shield", tone: .warning)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Se añadió «\(name)» a tu nube")
                        .bentoFont(.bodyStrong)
                        .foregroundStyle(BentoColor.ink)
                    Text("Se añadió el \(added) desde otro de tus dispositivos. ¿Lo reconoces?")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                }
            }
            .accessibilityElement(children: .combine)
            if devices.reviewFailed == device.id {
                BentoCallout(tone: .danger, message: "No se pudo guardar tu respuesta. Inténtalo otra vez.")
            }
            HStack(spacing: BentoSpacing.s2) {
                BentoButton("Es mío", variant: .primary, size: .small, isLoading: devices.acknowledging == device.id) {
                    Task {
                        let ok = await devices.acknowledge(device)
                        BentoHaptics.perform(ok ? .confirm : .reject)
                    }
                }
                BentoButton("No lo reconozco", variant: .dangerGhost, size: .small) { devices.startRemoval(device) }
            }
            .padding(.leading, 50)
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.warningSoft, in: BentoShape.card)
    }
}

/// After a removal: "Quitaste «X» de tu nube", and any Telegram session left open.
struct RemovalNoticeCard: View {
    let notice: RemovalNotice
    let onDismiss: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            HStack(alignment: .top) {
                Text(verbatim: headline)
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                BentoIconButton(.close, label: "Cerrar", dense: true, action: onDismiss)
            }
            if notice.sessionOpen {
                Text("Telegram todavía no permite cerrar la sesión de «\(notice.name)». Ciérrala desde Telegram › Ajustes › Dispositivos.")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
            }
            if notice.excludedSessionsOpen {
                Text("Los demás dispositivos que quitaste conservan su sesión de Telegram. Ciérrala desde Telegram › Ajustes › Dispositivos.")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
            }
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.successSoft, in: BentoShape.card)
        .accessibilityElement(children: .combine)
    }

    private var headline: String {
        switch notice.alsoRemoved {
        case 0: String(localized: "Quitaste «\(notice.name)» de tu nube.")
        case 1: String(localized: "Quitaste «\(notice.name)» y 1 dispositivo más de tu nube.")
        default: String(localized: "Quitaste «\(notice.name)» y \(notice.alsoRemoved) dispositivos más de tu nube.")
        }
    }
}

/// The sheets Dispositivos and the device review share: options, rename, removal and the new kit.
struct DeviceSheets: ViewModifier {
    let devices: DevicesModel
    @Binding var optionsFor: DeviceResponse?
    var onKitSaved: () -> Void = {}

    func body(content: Content) -> some View {
        content
            .sheet(item: $optionsFor) { device in
                DeviceOptionsSheet(device: device, onRename: {
                    optionsFor = nil
                    devices.startRename(device)
                }, onRemove: {
                    optionsFor = nil
                    devices.startRemoval(device)
                })
            }
            .sheet(item: Binding(get: { devices.renaming }, set: { devices.renaming = $0 })) { device in
                RenameDeviceSheet(device: device, devices: devices)
            }
            .sheet(isPresented: Binding(get: { devices.removal != nil }, set: { if !$0 { devices.cancelRemoval() } })) {
                RemovalSheet(devices: devices)
            }
            .sheet(item: Binding(get: { devices.result }, set: { if $0 == nil { devices.kitSaved() } })) { result in
                RecoveryKitSheet(code: result.code, qr: result.qr, title: "Guarda tu nuevo kit de recuperación",
                                 message: "Las claves de tu nube cambiaron al quitar el dispositivo, así que tu código anterior ya no funciona. Guarda este.",
                                 api: devices.api, onSaved: {
                                     devices.kitSaved()
                                     onKitSaved()
                                 })
                    .interactiveDismissDisabled()
            }
    }
}

struct DeviceOptionsSheet: View {
    let device: DeviceResponse
    let onRename: () -> Void
    let onRemove: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let name = DeviceLabels.displayName(device.name, platform: device.platform)
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            BentoSheetHeader("\(name)", subtitle: "\(DeviceCopy.lastSeen(device))", onClose: { dismiss() })
            BentoSection {
                SettingsRow(title: "Renombrar", symbol: "pencil", showsChevron: false, action: onRename)
                if !device.current {
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Quitar dispositivo", symbol: "trash", showsChevron: false, destructive: true,
                                action: onRemove)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.height(device.current ? 240 : 300)])
    }
}

struct RenameDeviceSheet: View {
    let device: DeviceResponse
    let devices: DevicesModel
    @State private var name: String
    @Environment(\.dismiss) private var dismiss

    init(device: DeviceResponse, devices: DevicesModel) {
        self.device = device
        self.devices = devices
        _name = State(initialValue: device.name)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Renombrar dispositivo", onClose: { dismiss() })
            BentoTextField("Nombre del dispositivo", text: $name,
                           error: devices.renameFailed ? String(localized: "No se pudo cambiar el nombre. Inténtalo otra vez.") : nil,
                           submitLabel: .done, autofocus: true, onSubmit: { save() })
            Spacer(minLength: 0)
            BentoButton("Guardar", variant: .primary, size: .large, fullWidth: true, isLoading: devices.renameBusy) {
                save()
            }
            .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.medium])
    }

    private func save() {
        Task {
            await devices.rename(name)
            if !devices.renameFailed { BentoHaptics.perform(.confirm) }
        }
    }
}

#Preview("Dispositivos") {
    NavigationStack {
        ScrollView {
            VStack(spacing: BentoSpacing.s3) {
                DeviceRow(device: DeviceResponse(addedAt: "2026-12-01T10:00:00Z", current: true, id: "a",
                                                 lastSeenAt: "2026-12-30T10:00:00Z", name: "iPhone de Ana",
                                                 needsReview: false, platform: "ios")) {}
                RemovalNoticeCard(notice: RemovalNotice(name: "Portátil · Linux", alsoRemoved: 1, sessionOpen: true,
                                                        excludedSessionsOpen: false)) {}
            }
            .padding()
        }
    }
}
