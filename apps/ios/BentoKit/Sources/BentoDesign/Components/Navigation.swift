import SwiftUI

/// A top-level destination of `BentoTabBar`.
public struct BentoTabItem<Tab: Hashable>: Identifiable {
    public let tab: Tab
    public let title: LocalizedStringKey
    public let icon: BentoIcon
    public let badge: LocalizedStringKey?
    /// UI test identifier of the destination button.
    public let identifier: String

    public var id: Tab { tab }

    public init(_ tab: Tab, title: LocalizedStringKey, icon: BentoIcon, badge: LocalizedStringKey? = nil,
                identifier: String) {
        self.tab = tab
        self.title = title
        self.icon = icon
        self.badge = badge
        self.identifier = identifier
    }
}

/// The navigation bar as part of the lacquer frame (Laca, design-system/android.md §3): `lacquer` down through the
/// home indicator, destinations in `on-lacquer-muted`, the current one in `on-lacquer` on a `lacquer-raised` pill that
/// glides between destinations on a spring. Reselecting the current destination calls `onReselect` (scroll to top,
/// pop to root). Labels stop growing at xxLarge; larger sizes get the Large Content Viewer on long press.
public struct BentoTabBar<Tab: Hashable>: View {
    let items: [BentoTabItem<Tab>]
    @Binding var selection: Tab
    let onReselect: (Tab) -> Void
    @Namespace private var pill
    @State private var bounces: [Tab: Int] = [:]
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(_ items: [BentoTabItem<Tab>], selection: Binding<Tab>, onReselect: @escaping (Tab) -> Void = { _ in }) {
        self.items = items
        _selection = selection
        self.onReselect = onReselect
    }

    public var body: some View {
        HStack(spacing: 0) {
            ForEach(items) { item in
                destination(item)
            }
        }
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.top, BentoSpacing.s2)
        .padding(.bottom, BentoSpacing.s1)
        .frame(maxWidth: .infinity)
        .background {
            BentoColor.lacquer
                .overlay(alignment: .top) { BentoColor.lacquerLine.frame(height: 1) }
                .ignoresSafeArea(edges: .bottom)
        }
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("bento-tab-bar")
    }

    private func destination(_ item: BentoTabItem<Tab>) -> some View {
        let isSelected = item.tab == selection
        return Button {
            if isSelected {
                onReselect(item.tab)
            } else {
                withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) { selection = item.tab }
            }
            if !reduceMotion { bounces[item.tab, default: 0] += 1 }
        } label: {
            VStack(spacing: BentoSpacing.s1) {
                ZStack {
                    if isSelected {
                        Capsule()
                            .fill(BentoColor.lacquerRaised)
                            .overlay { Capsule().strokeBorder(BentoColor.lacquerLine, lineWidth: 1) }
                            .matchedGeometryEffect(id: "pill", in: pill)
                    }
                    Image(bento: item.icon)
                        .font(.system(size: 19, weight: isSelected ? .semibold : .regular))
                        .symbolVariant(isSelected ? .fill : .none)
                        .symbolEffect(.bounce, options: .nonRepeating, value: bounces[item.tab, default: 0])
                        .foregroundStyle(isSelected ? BentoColor.onLacquer : BentoColor.onLacquerMuted)
                    if let badge = item.badge {
                        BentoBadge(badge, tone: .accent)
                            .fixedSize()
                            .offset(x: 18, y: -10)
                    }
                }
                .frame(width: 64, height: 32)
                Text(item.title)
                    .bentoFont(isSelected ? .labelStrong : .label)
                    .foregroundStyle(isSelected ? BentoColor.onLacquer : BentoColor.onLacquerMuted)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, minHeight: 56)
            .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle(scale: 0.94))
        .accessibilityLabel(Text(item.title))
        .accessibilityValue(item.badge.map { Text($0) } ?? Text(verbatim: ""))
        .accessibilityAddTraits(isSelected ? [.isSelected, .isButton] : .isButton)
        .accessibilityIdentifier(item.identifier)
        .accessibilityShowsLargeContentViewer {
            Image(bento: item.icon)
            Text(item.title)
        }
    }
}

/// Top bar of the tab roots: the search pill (opens search) and the account avatar (product/android.md §1.3: top
/// bars hold search and status only).
public struct BentoTopBar<Trailing: View>: View {
    let searchTitle: LocalizedStringKey
    let onSearch: () -> Void
    let trailing: Trailing

    public init(searchTitle: LocalizedStringKey, onSearch: @escaping () -> Void,
                @ViewBuilder trailing: () -> Trailing) {
        self.searchTitle = searchTitle
        self.onSearch = onSearch
        self.trailing = trailing()
    }

    public var body: some View {
        HStack(spacing: BentoSpacing.s2) {
            BentoSearchPill(searchTitle, action: onSearch)
            trailing
        }
        .padding(.leading, BentoSpacing.s4)
        .padding(.trailing, BentoSpacing.s2)
        .padding(.vertical, BentoSpacing.s2)
    }
}

/// The search pill: looks like a field, behaves like a button.
public struct BentoSearchPill: View {
    let title: LocalizedStringKey
    let action: () -> Void

    public init(_ title: LocalizedStringKey, action: @escaping () -> Void) {
        self.title = title
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                BentoSymbol(.search).foregroundStyle(BentoColor.inkSubtle)
                Text(title)
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.inkMuted)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, BentoSpacing.s4)
            .frame(minHeight: 48)
            .background(BentoColor.raised, in: Capsule())
            .overlay { Capsule().strokeBorder(BentoColor.line, lineWidth: 1) }
            .bentoShadow(.xs, in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(BentoPressStyle(scale: 0.985))
        .accessibilityLabel(Text(title))
        .accessibilityAddTraits(.isSearchField)
    }
}

#Preview("Navigation") {
    NavigationPreview()
}

private struct NavigationPreview: View {
    @State private var tab = "photos"

    var body: some View {
        VStack(spacing: 0) {
            BentoTopBar(searchTitle: "Buscar en Bento", onSearch: {}) {
                BentoAvatar(name: "Ana", status: .syncing) {}
            }
            Spacer()
            BentoTabBar([
                BentoTabItem("photos", title: "Fotos", icon: .photos, identifier: "tab-photos"),
                BentoTabItem("files", title: "Archivos", icon: .files, identifier: "tab-files"),
                BentoTabItem("collections", title: "Colecciones", icon: .collections, identifier: "tab-collections"),
            ], selection: $tab)
        }
        .background(BentoColor.tray)
    }
}
