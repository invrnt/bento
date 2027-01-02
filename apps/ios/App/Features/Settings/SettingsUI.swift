import BentoDesign
import SwiftUI
import UIKit

/// Building blocks of the Ajustes, Dispositivos and Actividad pages: Laca's settings rows (`BentoSettingsRow`,
/// `BentoSwitchRow`) with any SF Symbol (the pages name concepts `BentoIcon` does not have: plug, battery, wrench…)
/// and the states those rows need here (disabled, destructive, busy).

/// The 36 pt icon tile that leads a settings row.
struct SettingsGlyph: View {
    let symbol: String
    var tone: BentoTone = .neutral

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: 17, weight: .medium))
            .foregroundStyle(tone == .neutral ? BentoColor.inkMuted : tone.ink)
            .frame(width: 36, height: 36)
            .background(tone == .neutral ? BentoColor.subtle : tone.soft, in: BentoShape.rounded(BentoRadius.md))
            .accessibilityHidden(true)
    }
}

/// A tappable settings entry: tile, title, summary, optional value, chevron when it navigates.
struct SettingsRow: View {
    let title: LocalizedStringKey
    var summary: LocalizedStringKey?
    var symbol: String?
    var tone: BentoTone = .neutral
    var value: LocalizedStringKey?
    var showsChevron = true
    var destructive = false
    var isLoading = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 14) {
                if let symbol { SettingsGlyph(symbol: symbol, tone: destructive ? .danger : tone) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .bentoFont(.body)
                        .foregroundStyle(destructive ? BentoColor.dangerInk : BentoColor.ink)
                    if let summary {
                        Text(summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if isLoading {
                    BentoProgressRing(progress: nil, size: 18, lineWidth: 2)
                } else {
                    if let value {
                        Text(value).bentoFont(.label).foregroundStyle(BentoColor.inkMuted).lineLimit(1)
                    }
                    if showsChevron {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(BentoColor.inkSubtle)
                            .accessibilityHidden(true)
                    }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s2)
            .frame(minHeight: summary == nil ? 56 : 72)
            .contentShape(Rectangle())
        }
        .buttonStyle(SettingsRowButtonStyle())
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
    }
}

/// A row that is one switch: the whole row toggles. Disabled rows keep their state visible, dimmed.
struct SettingsSwitchRow: View {
    let title: LocalizedStringKey
    var summary: LocalizedStringKey?
    var symbol: String?
    @Binding var isOn: Bool
    var enabled = true

    var body: some View {
        Toggle(isOn: $isOn) {
            HStack(spacing: 14) {
                if let symbol { SettingsGlyph(symbol: symbol) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).bentoFont(.body).foregroundStyle(BentoColor.ink)
                    if let summary { Text(summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted) }
                }
            }
        }
        .tint(BentoColor.accent)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: summary == nil ? 56 : 72)
        .contentShape(Rectangle())
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.5)
    }
}

/// A row that only informs (no action): tile, headline and an optional supporting line.
struct SettingsInfoRow<Trailing: View>: View {
    let title: LocalizedStringKey
    var summary: LocalizedStringKey?
    var symbol: String?
    var tone: BentoTone = .neutral
    @ViewBuilder var trailing: () -> Trailing

    var body: some View {
        HStack(spacing: 14) {
            if let symbol { SettingsGlyph(symbol: symbol, tone: tone) }
            VStack(alignment: .leading, spacing: 2) {
                Text(title).bentoFont(.body).foregroundStyle(BentoColor.ink)
                if let summary { Text(summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            trailing()
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: summary == nil ? 56 : 72)
        .accessibilityElement(children: .combine)
    }
}

extension SettingsInfoRow where Trailing == EmptyView {
    init(_ title: LocalizedStringKey, summary: LocalizedStringKey? = nil, symbol: String? = nil,
         tone: BentoTone = .neutral) {
        self.init(title: title, summary: summary, symbol: symbol, tone: tone) { EmptyView() }
    }
}

/// Pressed highlight and the disabled dim, like Laca's list rows.
struct SettingsRowButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        StyledBody(configuration: configuration)
    }

    private struct StyledBody: View {
        let configuration: ButtonStyleConfiguration
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .background(configuration.isPressed ? BentoColor.pressed : .clear)
                .opacity(isEnabled ? 1 : 0.45)
                .animation(BentoMotion.color.animation(reduceMotion: reduceMotion), value: configuration.isPressed)
        }
    }
}

/// A short note under a group (what a setting does, when a change applies).
struct SettingsNote: View {
    let text: LocalizedStringKey

    init(_ text: LocalizedStringKey) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .bentoFont(.metadata)
            .foregroundStyle(BentoColor.inkMuted)
            .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A page of Ajustes: the tray, a large title, blocks that settle in one after another, pull to refresh.
struct SettingsPageScaffold<Content: View>: View {
    let title: LocalizedStringKey
    var onRefresh: (@MainActor @Sendable () async -> Void)?
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s6) {
                content()
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s4)
            .padding(.bottom, BentoSpacing.s8)
            .frame(maxWidth: 720)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .modifier(OptionalRefresh(action: onRefresh))
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(Text(title))
        .navigationBarTitleDisplayMode(.large)
    }
}

/// Pull to refresh only on pages that have something to reload.
private struct OptionalRefresh: ViewModifier {
    let action: (@MainActor @Sendable () async -> Void)?

    func body(content: Content) -> some View {
        if let action {
            content.refreshable { await action() }
        } else {
            content
        }
    }
}

/// A failed call right under what it was about, announced once.
struct SettingsFailure: View {
    var message: LocalizedStringKey = "No se pudo completar la acción. Inténtalo otra vez."

    var body: some View {
        BentoCallout(tone: .danger, message: message, announce: String(localized: "No se pudo completar la acción. Inténtalo otra vez."))
            .transition(.opacity.combined(with: .move(edge: .top)))
    }
}

/// Opens a URL with the system (Safari, the app's page in Settings).
@MainActor
enum SystemLinks {
    static func open(_ url: URL?) {
        guard let url else { return }
        UIApplication.shared.open(url)
    }

    static func appSettings() {
        open(URL(string: UIApplication.openSettingsURLString))
    }
}
