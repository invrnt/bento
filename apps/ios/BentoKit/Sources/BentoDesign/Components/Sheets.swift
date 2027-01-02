import SwiftUI

public extension View {
    /// Styles the content of a `.sheet`: `raised` background, 18 pt corners, visible drag indicator and the given
    /// detents (half and full by default, product/android.md §7). Apply it inside the sheet's content.
    func bentoSheetStyle(detents: Set<PresentationDetent> = [.medium, .large]) -> some View {
        presentationDetents(detents)
            .presentationDragIndicator(.visible)
            .presentationCornerRadius(BentoRadius.xl)
            .presentationBackground(BentoColor.raised)
            .presentationContentInteraction(.scrolls)
    }
}

/// Title block of a sheet: title, optional subtitle and a close button (sheets also close by dragging down).
public struct BentoSheetHeader: View {
    let title: LocalizedStringKey
    let subtitle: LocalizedStringKey?
    let onClose: (() -> Void)?

    public init(_ title: LocalizedStringKey, subtitle: LocalizedStringKey? = nil, onClose: (() -> Void)? = nil) {
        self.title = title
        self.subtitle = subtitle
        self.onClose = onClose
    }

    public var body: some View {
        HStack(alignment: .top, spacing: BentoSpacing.s3) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                if let subtitle { Text(subtitle).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 10)
            if let onClose {
                BentoIconButton(.close, labelText: Text("Cerrar", bundle: .module), variant: .secondary, dense: true,
                                action: onClose)
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.top, BentoSpacing.s5)
        .padding(.bottom, BentoSpacing.s2)
    }
}

#Preview("Sheet") {
    SheetPreview()
}

private struct SheetPreview: View {
    @State private var shown = true

    var body: some View {
        BentoButton("Abrir", variant: .primary) { shown = true }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(BentoColor.tray)
            .sheet(isPresented: $shown) {
                VStack(spacing: 0) {
                    BentoSheetHeader("Cuenta y actividad", subtitle: "Todo al día") { shown = false }
                    BentoSettingsRow("Ajustes", icon: .settings) {}
                    Spacer()
                }
                .bentoSheetStyle()
            }
    }
}
