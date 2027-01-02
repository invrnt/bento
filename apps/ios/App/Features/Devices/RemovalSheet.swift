import BentoAPI
import BentoDesign
import SwiftUI

/// Quitar dispositivo (Android's `RemovalSheet`): the consequences in plain sentences, the devices that can go along
/// (unreviewed ones shown unfolded), then the irreversible confirm with the engine's steps. The new recovery kit
/// follows immediately.
struct RemovalSheet: View {
    let devices: DevicesModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if let removal = devices.removal {
            let name = DeviceLabels.displayName(removal.device.name, platform: removal.device.platform)
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                    Text("¿Quitar «\(name)»?")
                        .bentoFont(.sectionTitle)
                        .foregroundStyle(BentoColor.ink)
                        .accessibilityAddTraits(.isHeader)
                        .padding(.top, BentoSpacing.s6)
                    if removal.removing {
                        RemovalProgress(current: removal.step)
                            .transition(.bentoSettle(reduceMotion: reduceMotion))
                    } else {
                        details(removal)
                            .transition(.bentoSettle(reduceMotion: reduceMotion))
                    }
                    BentoButton(confirmTitle(removal), variant: .danger, size: .large, fullWidth: true,
                                isLoading: removal.removing) {
                        BentoHaptics.perform(.longPress)
                        Task { await devices.confirmRemoval() }
                    }
                    .disabled(removal.loadingPreview || removal.removing)
                    .accessibilityIdentifier("devices-remove-confirm")
                    if !removal.removing {
                        BentoButton("Cancelar", variant: .ghost, fullWidth: true) { devices.cancelRemoval() }
                    }
                }
                .padding(.horizontal, BentoSpacing.s5)
                .padding(.bottom, BentoSpacing.s5)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: removal.removing)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: removal.showsOthers)
            }
            .background(BentoColor.raised)
            .interactiveDismissDisabled(removal.removing)
            .bentoSheetStyle(detents: [.medium, .large])
            .sensoryFeedback(.error, trigger: removal.failed)
        }
    }

    @ViewBuilder
    private func details(_ removal: RemovalState) -> some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            Text("Dejará de sincronizarse y se cerrará su sesión de Telegram. Lo que ya descargó se queda en ese dispositivo.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
            Text("Bento cambiará las claves de tu nube y te dará un kit de recuperación nuevo. El actual dejará de funcionar.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
            if removal.loadingPreview {
                HStack(spacing: BentoSpacing.s2) {
                    BentoProgressRing(progress: nil, size: 16, lineWidth: 2)
                    Text("Buscando tus otros dispositivos…").bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                }
            } else if removal.previewFailed {
                BentoCallout(tone: .warning,
                             message: "No se pudo cargar la lista de dispositivos. Puedes quitar este dispositivo igualmente.")
            } else if !removal.others.isEmpty {
                others(removal)
            }
            if let failure = removal.failed {
                BentoCallout(tone: .danger,
                             message: failure == .exclusionInvalid
                                 ? "La lista de dispositivos cambió mientras la revisabas. Revísala otra vez y vuelve a intentarlo."
                                 : "No se pudo quitar el dispositivo. Inténtalo otra vez.",
                             announce: failure == .exclusionInvalid
                                 ? String(localized: "La lista de dispositivos cambió mientras la revisabas. Revísala otra vez y vuelve a intentarlo.")
                                 : String(localized: "No se pudo quitar el dispositivo. Inténtalo otra vez."))
            }
        }
    }

    /// "Quitar otros dispositivos a la vez": folded unless a device is unreviewed or already ticked.
    private func others(_ removal: RemovalState) -> some View {
        let locked = !removal.excluded.isEmpty || removal.others.contains(where: \.needsReview)
        return VStack(alignment: .leading, spacing: 0) {
            Button {
                if !locked { devices.toggleOthers() }
            } label: {
                HStack {
                    Text("Quitar otros dispositivos a la vez").bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                    Spacer()
                    if !locked {
                        Image(systemName: "chevron.down")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(BentoColor.inkMuted)
                            .rotationEffect(.degrees(removal.showsOthers ? 180 : 0))
                            .accessibilityHidden(true)
                    }
                }
                .padding(BentoSpacing.s4)
                .contentShape(Rectangle())
            }
            .buttonStyle(SettingsRowButtonStyle())
            .accessibilityValue(Text(removal.showsOthers ? "Abierto" : "Cerrado"))
            if removal.showsOthers {
                Text("Los que no actives recibirán las claves nuevas. Activa los que ya no uses o no reconozcas.")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.bottom, BentoSpacing.s1)
                ForEach(removal.others, id: \.id) { other in
                    SettingsSwitchRow(title: "\(DeviceLabels.displayName(other.name, platform: other.platform))",
                                      summary: other.needsReview ? "Sin revisar" : nil,
                                      symbol: DeviceLabels.symbol(other.platform),
                                      isOn: Binding(get: { removal.excluded.contains(other.id) },
                                                    set: { devices.toggleRemoveAlong(other.id, remove: $0) }))
                }
                .transition(.opacity)
            }
        }
        .background(BentoColor.surface, in: BentoShape.rounded(BentoRadius.md))
        .overlay { BentoShape.rounded(BentoRadius.md).strokeBorder(BentoColor.line, lineWidth: 1) }
    }

    private func confirmTitle(_ removal: RemovalState) -> LocalizedStringKey {
        let count = 1 + removal.excluded.count
        return count > 1 ? "Quitar \(count) dispositivos" : "Quitar dispositivo"
    }
}

/// The removal's steps while the keys change: done, running or still to come.
struct RemovalProgress: View {
    let current: RemovalStep
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            ForEach(Array(RemovalStep.allCases.enumerated()), id: \.element) { index, step in
                let currentIndex = RemovalStep.allCases.firstIndex(of: current) ?? 0
                let done = index < currentIndex
                let running = step == current
                HStack(spacing: BentoSpacing.s3) {
                    ZStack {
                        if done {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(BentoColor.success)
                                .transition(.bentoPop(reduceMotion: reduceMotion))
                        } else if running {
                            BentoProgressRing(progress: nil, size: 18, lineWidth: 2)
                        } else {
                            Circle().fill(BentoColor.line).frame(width: 8, height: 8)
                        }
                    }
                    .frame(width: 22, height: 22)
                    Text(verbatim: step.title)
                        .bentoFont(.body)
                        .foregroundStyle(done || running ? BentoColor.ink : BentoColor.inkMuted)
                }
                .accessibilityElement(children: .combine)
            }
            Text("Suele tardar unos segundos, a veces hasta un minuto si Telegram va lento. Mantén Bento abierto.")
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
        }
        .animation(BentoMotion.pop.animation(reduceMotion: reduceMotion), value: current)
        .padding(.vertical, BentoSpacing.s1)
    }
}

/// Revisa este dispositivo (a notification tap or an Actividad item): "Se añadió «X» a tu nube". Closes itself once
/// the device is acknowledged or gone.
struct DeviceReviewScreen: View {
    let deviceID: String
    let model: AppModel
    @State private var devices: DevicesModel
    @State private var optionsFor: DeviceResponse?
    @Environment(\.dismiss) private var dismiss

    init(deviceID: String, model: AppModel) {
        self.deviceID = deviceID
        self.model = model
        _devices = State(initialValue: DevicesModel(api: model.activity.api))
    }

    private var device: DeviceResponse? { devices.devices.first { $0.id == deviceID } }

    var body: some View {
        SettingsPageScaffold(title: "Revisa este dispositivo", onRefresh: { await devices.load() }) {
            Image(systemName: "exclamationmark.shield.fill")
                .font(.system(size: 36, weight: .semibold))
                .foregroundStyle(BentoColor.warningInk)
                .frame(width: 72, height: 72)
                .background(BentoColor.warningSoft, in: Circle())
                .frame(maxWidth: .infinity)
                .accessibilityHidden(true)
                .bentoAppear(order: 0)
            if devices.loading {
                BentoLoadingState("Cargando tus dispositivos…")
            } else if devices.loadFailed {
                BentoErrorState("No se pudieron cargar tus dispositivos.", onRetry: { Task { await devices.load() } })
            } else if let device {
                DeviceReviewCard(device: device, devices: devices)
                    .bentoAppear(order: 1)
            }
        }
        .task { await devices.load() }
        .onChange(of: settled) { _, done in
            if done { dismiss() }
        }
        .modifier(DeviceSheets(devices: devices, optionsFor: $optionsFor))
    }

    /// Reviewed (acknowledged) or already removed elsewhere: nothing left to decide here.
    private var settled: Bool {
        !devices.loading && !devices.loadFailed && devices.removal == nil && devices.result == nil
            && device?.needsReview != true
    }
}
