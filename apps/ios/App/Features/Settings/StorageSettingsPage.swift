import BentoAPI
import BentoDesign
import SwiftUI

/// Ajustes › Espacio en este teléfono (Android's `StorageScreen`, product/android.md §9): what Bento keeps here, the
/// cache limit and Vaciar caché. Pinned items never leave by clearing.
struct StorageSettingsPage: View {
    let model: AppModel
    @State private var usage: LocalStorageResponse?
    @State private var loadFailed = false
    @State private var confirmClear = false
    @State private var clearing = false
    @State private var clearedBytes: Int?
    @State private var failed = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var settings: SettingsModel { model.settings }
    private var api: BentoEndpoints? { model.activity.api }

    var body: some View {
        SettingsPageScaffold(title: "Espacio en este teléfono", onRefresh: { await load() }) {
            usageCard
                .bentoAppear(order: 0)

            if let clearedBytes {
                BentoCallout(tone: .success, message: "Se liberaron \(SettingsFormat.bytes(clearedBytes)).",
                             announce: String(localized: "Se liberaron \(SettingsFormat.bytes(clearedBytes))."))
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
            if failed || settings.failed { SettingsFailure() }

            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSectionHeader("Límite de caché").padding(.horizontal, -BentoSpacing.s4 + 4)
                BentoSegmentedControl(cacheChoices.map { BentoSegment($0, title: "\($0) GB") },
                                      selection: cacheBinding, tickHaptic: true)
                    .disabled(settings.phone == nil || settings.phone?.isLocked(PhoneSettings.cacheMaxGbKey) == true)
                    .accessibilityIdentifier("storage-cache-limit")
                SettingsNote("Se reduce sola cuando al teléfono le queda poco espacio libre.")
            }
            .bentoAppear(order: 1)

            BentoSection {
                SettingsRow(title: "Vaciar caché", summary: "Las copias en caché se vuelven a descargar al abrirlas.",
                            symbol: "trash", showsChevron: false, destructive: true, isLoading: clearing) {
                    confirmClear = true
                }
                .disabled(clearing || (usage?.cacheBytes ?? 0) == 0)
            }
            .bentoAppear(order: 2)

            BentoSection("Disponibles sin conexión") {
                if let usage, usage.pinnedCount > 0 {
                    SettingsInfoRow(usage.pinnedCount == 1 ? "1 elemento disponible sin conexión"
                        : "\(usage.pinnedCount) elementos disponibles sin conexión",
                        summary: "\(SettingsFormat.bytes(usage.pinnedBytes))", symbol: "arrow.down.circle")
                } else {
                    SettingsInfoRow("Marca archivos como «Disponible sin conexión» en Archivos para verlos sin internet.",
                                    symbol: "arrow.down.circle")
                }
            }
            .bentoAppear(order: 3)
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: clearedBytes)
        .task { await load() }
        .confirmationDialog("¿Vaciar la caché?", isPresented: $confirmClear, titleVisibility: .visible) {
            Button("Vaciar caché", role: .destructive) { Task { await clear() } }
        } message: {
            Text("Se borran las copias en caché de este teléfono. Lo disponible sin conexión y lo que aún no se subió se queda.")
        }
    }

    private var cacheChoices: [Int] { settings.phone?.cacheChoices ?? PhoneSettings.cacheChoicesGb }

    private var cacheBinding: Binding<Int> {
        Binding(
            get: { settings.phone?.cacheMaxGb ?? PhoneSettings.defaultCacheGb },
            set: { gb in Task { await settings.setCacheLimit(gb) } }
        )
    }

    // MARK: Usage

    @ViewBuilder
    private var usageCard: some View {
        if let usage {
            let parts = StoragePart.of(usage)
            let used = parts.reduce(0) { $0 + $1.bytes }
            let limit = max(usage.cacheLimitBytes, used, 1)
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                Text(verbatim: String(localized: "\(SettingsFormat.bytes(used)) usados de \(SettingsFormat.bytes(limit))"))
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                    .contentTransition(.numericText())
                StorageBar(parts: parts, total: limit)
                VStack(alignment: .leading, spacing: BentoSpacing.s1_5) {
                    ForEach(parts) { part in
                        HStack(spacing: BentoSpacing.s2) {
                            Circle().fill(part.color).frame(width: 10, height: 10)
                            Text(part.title).bentoFont(.label).foregroundStyle(BentoColor.ink)
                            Spacer()
                            Text(verbatim: SettingsFormat.bytes(part.bytes))
                                .bentoFont(.numeric)
                                .foregroundStyle(BentoColor.inkMuted)
                                .contentTransition(.numericText())
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
            }
            .padding(BentoSpacing.s4)
            .background(BentoColor.raised, in: BentoShape.card)
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: used)
        } else if loadFailed {
            BentoErrorState("No se pudo cargar el espacio usado.", onRetry: { Task { await load() } })
        } else {
            BentoLoadingState()
                .frame(maxWidth: .infinity, minHeight: 140)
        }
    }

    private func load() async {
        guard let api else { return }
        do {
            usage = try await api.localStorage()
            loadFailed = false
        } catch {
            loadFailed = usage == nil
        }
    }

    private func clear() async {
        guard let api else { return }
        clearing = true
        failed = false
        do {
            let result = try await api.reclaimStorage()
            withBentoAnimation(.settle) { clearedBytes = result.freedBytes }
            BentoHaptics.perform(.confirm)
        } catch {
            failed = true
            BentoHaptics.perform(.reject)
        }
        clearing = false
        await load()
    }
}

/// One segment of the usage bar.
struct StoragePart: Identifiable, Equatable {
    let id: String
    let title: LocalizedStringKey
    let bytes: Int
    let color: Color

    static func of(_ usage: LocalStorageResponse) -> [StoragePart] {
        [
            StoragePart(id: "cache", title: "Originales en caché", bytes: usage.cacheBytes, color: BentoColor.accent),
            StoragePart(id: "offline", title: "Disponibles sin conexión", bytes: usage.pinnedBytes,
                        color: BentoColor.success),
            StoragePart(id: "thumbs", title: "Miniaturas", bytes: usage.thumbsBytes, color: BentoColor.inkSubtle),
        ]
    }

    static func == (lhs: StoragePart, rhs: StoragePart) -> Bool { lhs.id == rhs.id && lhs.bytes == rhs.bytes }
}

/// Stacked bar of the parts over the cache limit; grows into place.
struct StorageBar: View {
    let parts: [StoragePart]
    let total: Int
    @State private var shown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { proxy in
            HStack(spacing: 2) {
                ForEach(parts.filter { $0.bytes > 0 }) { part in
                    Rectangle()
                        .fill(part.color)
                        .frame(width: max(4, proxy.size.width * CGFloat(part.bytes) / CGFloat(max(total, 1))
                            * (shown ? 1 : 0)))
                }
                Spacer(minLength: 0)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(BentoColor.sunken)
            .clipShape(Capsule())
        }
        .frame(height: 12)
        .accessibilityHidden(true)
        .onAppear {
            withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion).delay(0.1)) { shown = true }
        }
    }
}
