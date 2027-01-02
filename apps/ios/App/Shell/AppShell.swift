import BentoDesign
import BentoEngine
import SwiftUI

/// The three top-level destinations, as on Android (product/android.md §3): Buscar is the pill, not a tab; Ajustes
/// lives in the account sheet.
enum AppTab: String, CaseIterable, Hashable {
    case photos, files, collections

    var order: Int { Self.allCases.firstIndex(of: self) ?? 0 }
}

/// Drill-in destinations pushed on a tab's stack. The tab bar hides while one is open, as on Android.
enum AppRoute: Hashable {
    case settings
    case devices
    case collection(CollectionKind)
    case settingsPage(SettingsPage)
    case activity
    case deviceReview(String)
    case collections(CollectionsDestination)
}

/// App shell: one navigation stack per tab (each keeps its path and scroll position), the lacquer tab bar, the
/// account sheet, full-screen search and the snackbar host. Tabs cross-fade with a short glide toward the side they
/// come from (a fade with Reduce Motion).
struct AppShell: View {
    let model: AppModel
    @State private var tab: AppTab = .photos
    @State private var photosPath: [AppRoute] = []
    @State private var filesPath: [AppRoute] = []
    @State private var collectionsPath: [AppRoute] = []
    @State private var scrollToTop: [AppTab: Int] = [:]
    @State private var showsAccount = false
    @State private var showsSearch = false
    @State private var showsNewItem = false
    @State private var snackbar = BentoSnackbarCenter()
    @State private var tabBarHeight: CGFloat = 0
    @State private var showsHostPairing = false
    @State private var pairingReview: ShellPairingReview?
    @Environment(StartRouter.self) private var startRouter: StartRouter?
    @Namespace private var searchZoom
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack(alignment: .bottom) {
            ZStack {
                ForEach(AppTab.allCases, id: \.self) { item in
                    let isCurrent = item == tab
                    stack(for: item)
                        .opacity(isCurrent ? 1 : 0)
                        .offset(x: isCurrent || reduceMotion ? 0 : (item.order < tab.order ? -20 : 20))
                        .allowsHitTesting(isCurrent)
                        .accessibilityHidden(!isCurrent)
                        .zIndex(isCurrent ? 1 : 0)
                }
            }
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: tab)

            if tab == .files && !tabBarHidden {
                BentoFab("Nuevo") { showsNewItem = true }
                    .accessibilityIdentifier("files-new")
                    .padding(.trailing, BentoSpacing.s4)
                    .padding(.bottom, tabBarHeight + BentoSpacing.s4)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                    .transition(reduceMotion ? .opacity : .scale(scale: 0.6, anchor: .bottomTrailing)
                        .combined(with: .opacity))
                    .zIndex(1)
            }

            BentoTabBar(tabItems, selection: $tab, onReselect: reselect)
                .onGeometryChangeCompat { tabBarHeight = $0 }
                .offset(y: tabBarHidden ? tabBarHeight + 60 : 0)
                .opacity(tabBarHidden ? 0 : 1)
                .animation(BentoMotion.layer.animation(reduceMotion: reduceMotion), value: tabBarHidden)
                .zIndex(2)
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: tab == .files && !tabBarHidden)
        .background(BentoColor.tray.ignoresSafeArea())
        .environment(model.photoServices)
        .environment(\.bentoImageLoader, model.photoServices?.images)
        .sheet(isPresented: $showsAccount) {
            AccountSheet(model: model, onOpen: { route in
                showsAccount = false
                path(for: tab).wrappedValue.append(route)
            })
        }
        .sheet(isPresented: $showsNewItem) {
            if let files = model.files {
                FilesNewSheet(services: files) { showsNewItem = false }
            } else {
                NewItemSheet { showsNewItem = false }
            }
        }
        .fullScreenCover(isPresented: $showsSearch) {
            SearchScreen(services: model.files, onOpenFolder: { folderID, itemID in
                showsSearch = false
                filesPath = []
                tab = .files
                model.files?.browser.reveal(itemID: itemID, in: folderID)
            }, onOpenAlbum: { _ in
                showsSearch = false
                tab = .collections
            })
                .searchZoomDestination(id: tab.rawValue, in: searchZoom)
        }
        // Añadir dispositivo and join requests (Ajustes, Dispositivos): the pairing screens of Features/Onboarding.
        .sheet(isPresented: $showsHostPairing) {
            if let api = model.onboardingServices?.api {
                HostPairingView(api: api) { showsHostPairing = false }
            }
        }
        .sheet(item: $pairingReview) { review in
            if let api = model.onboardingServices?.api {
                PairingRequestReviewView(api: api, requestID: review.id) { pairingReview = nil }
            }
        }
        // Invitation links (Features/Links) and files shared to Bento (Features/ShareInbox).
        .appLinkInvites(model.links, collections: model.collections, snackbar: snackbar)
        .shareInboxImports(model, snackbar: snackbar)
        // After the sheets, so their content finds the snackbar center in the environment too.
        .bentoSnackbarHost(snackbar, bottomPadding: tabBarHidden ? 0 : tabBarHeight)
        // A tapped notification opens its screen on the current tab.
        .onChange(of: model.notifications.pending, initial: true) { _, target in
            guard let target else { return }
            model.notifications.pending = nil
            showsAccount = false
            path(for: tab).wrappedValue.append(target.route)
        }
        .environment(\.collections, model.collections)
    }

    private var tabItems: [BentoTabItem<AppTab>] {
        [
            BentoTabItem(.photos, title: "Fotos", icon: .photos, identifier: "tab-photos"),
            BentoTabItem(.files, title: "Archivos", icon: .files, identifier: "tab-files"),
            BentoTabItem(.collections, title: "Colecciones", icon: .collections, identifier: "tab-collections"),
        ]
    }

    private var tabBarHidden: Bool { !path(for: tab).wrappedValue.isEmpty }

    private func path(for tab: AppTab) -> Binding<[AppRoute]> {
        switch tab {
        case .photos: $photosPath
        case .files: $filesPath
        case .collections: $collectionsPath
        }
    }

    /// Reselecting a tab pops it to its root, or scrolls the root to the top when it is already there.
    private func reselect(_ tab: AppTab) {
        let stackPath = path(for: tab)
        if stackPath.wrappedValue.isEmpty {
            scrollToTop[tab, default: 0] += 1
        } else {
            stackPath.wrappedValue.removeAll()
        }
    }

    private func stack(for item: AppTab) -> some View {
        NavigationStack(path: path(for: item)) {
            TabRoot(
                tab: item,
                model: model,
                scrollToTop: scrollToTop[item, default: 0],
                tabBarHeight: tabBarHeight,
                searchZoom: searchZoom,
                scrolls: item != .photos,
                onSearch: { showsSearch = true },
                onAccount: { showsAccount = true }
            ) {
                switch item {
                case .photos:
                    PhotosScreen(scrollToTop: scrollToTop[.photos, default: 0], tabBarHeight: tabBarHeight,
                                 onNavigate: { photosPath.append($0) })
                case .files: FilesRootScreen(services: model.files, onSearch: { showsSearch = true })
                case .collections: CollectionsScreen()
                }
            }
            .navigationDestination(for: AppRoute.self) { route in
                destination(route, in: item)
            }
        }
    }

    @ViewBuilder
    private func destination(_ route: AppRoute, in item: AppTab) -> some View {
        switch route {
        case .settings: SettingsScreen(model: model, navigation: settingsNavigation(item))
        case .devices: DevicesScreen(model: model, navigation: devicesNavigation)
        case .collection(.trash): TrashScreen(services: model.files)
        case .collection(.documents): DocumentsScreen(services: model.files)
        case let .collection(kind): CollectionDetailScreen(kind: kind)
        case let .settingsPage(page):
            SettingsPageScreen(page: page, model: model, navigation: settingsNavigation(item))
        case .activity: ActivityScreen(model: model, navigation: activityNavigation(item))
        case let .deviceReview(id): DeviceReviewScreen(deviceID: id, model: model)
        case let .collections(destination): CollectionsDestinationView(destination: destination)
        }
    }

    // MARK: - Settings

    private func settingsNavigation(_ item: AppTab) -> SettingsNavigation {
        SettingsNavigation(
            open: { path(for: item).wrappedValue.append($0) },
            onReconnect: { connectTelegram() },
            onAddDevice: { showsHostPairing = true },
            onImportTelegram: { path(for: item).wrappedValue.append(.collections(.telegramChats)) }
        )
    }

    private var devicesNavigation: DevicesNavigation {
        DevicesNavigation(
            onAddDevice: { showsHostPairing = true },
            onConnectTelegram: { connectTelegram() },
            onReviewRequest: { pairingReview = ShellPairingReview(id: $0) }
        )
    }

    /// "Conecta tu cuenta de Telegram": sign in again over the library, or activate backup after "Probar sin
    /// cuenta" (the onboarding flows of Features/Onboarding).
    private func connectTelegram() {
        startRouter?.present(model.gate.store.localMode ? .onboarding(.activateBackup) : .onboarding(.reconnect))
    }

    private func activityNavigation(_ item: AppTab) -> ActivityNavigation {
        let open: (AppRoute) -> Void = { path(for: item).wrappedValue.append($0) }
        return ActivityNavigation(
            onDevices: { open(.devices) },
            onReviewDevice: { open(.deviceReview($0)) },
            onAccountSettings: { open(.settingsPage(.account)) },
            onBackupSettings: { open(.settingsPage(.backup)) }
        )
    }
}

/// A tab's root: the top bar (search pill and account avatar) over a scrolling page on the tray, padded above the
/// tab bar. Reselecting the tab scrolls it back to the top.
struct TabRoot<Content: View>: View {
    let tab: AppTab
    let model: AppModel
    let scrollToTop: Int
    let tabBarHeight: CGFloat
    let searchZoom: Namespace.ID
    /// False for a page that scrolls by itself (Fotos): it gets the top bar and the bottom padding only.
    let scrolls: Bool
    let onSearch: () -> Void
    let onAccount: () -> Void
    let content: () -> Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(
        tab: AppTab,
        model: AppModel,
        scrollToTop: Int,
        tabBarHeight: CGFloat,
        searchZoom: Namespace.ID,
        scrolls: Bool = true,
        onSearch: @escaping () -> Void,
        onAccount: @escaping () -> Void,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.tab = tab
        self.model = model
        self.scrollToTop = scrollToTop
        self.tabBarHeight = tabBarHeight
        self.searchZoom = searchZoom
        self.scrolls = scrolls
        self.onSearch = onSearch
        self.onAccount = onAccount
        self.content = content
    }

    var body: some View {
        Group {
            if scrolls {
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            Color.clear.frame(height: 0).id(ScrollAnchor.top)
                            content()
                        }
                        .bentoGutters()
                        .padding(.bottom, BentoSpacing.s6)
                    }
                    .scrollDismissesKeyboard(.interactively)
                    .onChange(of: scrollToTop) {
                        withAnimation(BentoMotion.layer.animation(reduceMotion: reduceMotion)) {
                            proxy.scrollTo(ScrollAnchor.top, anchor: .top)
                        }
                    }
                }
            } else {
                content()
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) { SpaceSwitcherBar() }
        .safeAreaInset(edge: .top, spacing: 0) {
            HStack(spacing: BentoSpacing.s2) {
                BentoSearchPill("Buscar en Bento", action: onSearch)
                    .searchZoomSource(id: tab.rawValue, in: searchZoom)
                    .accessibilityIdentifier("search-pill")
                BentoAvatar(name: model.activity.overview.accountName ?? "Bento", status: avatarStatus,
                            progress: model.activity.overview.progress, action: onAccount)
                    .accessibilityIdentifier("account-avatar")
            }
            .padding(.leading, BentoSpacing.s4)
            .padding(.trailing, BentoSpacing.s2)
            .padding(.vertical, BentoSpacing.s2)
            .background(BentoColor.tray)
        }
        .safeAreaPadding(.bottom, tabBarHeight)
        .background(BentoColor.tray.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
    }

    private var avatarStatus: BentoAvatarStatus {
        switch model.engine?.state {
        case .ready: model.activity.overview.avatar
        case .starting: .syncing
        case .degraded: .attention
        case .stopped, nil: .offline
        }
    }
}

/// A join request opened for review from Dispositivos.
struct ShellPairingReview: Identifiable, Hashable {
    let id: String
}

enum ScrollAnchor: Hashable {
    case top
}

extension View {
    /// Reports the view's height (the tab bar's, for the padding of the pages above it).
    func onGeometryChangeCompat(_ action: @escaping (CGFloat) -> Void) -> some View {
        background {
            GeometryReader { proxy in
                Color.clear
                    .onAppear { action(proxy.size.height) }
                    .onChange(of: proxy.size.height) { _, height in action(height) }
            }
        }
    }

    /// The search pill zooms into full-screen search on iOS 18; earlier systems use the standard cover transition.
    @ViewBuilder
    func searchZoomSource(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            matchedTransitionSource(id: id, in: namespace)
        } else {
            self
        }
    }

    @ViewBuilder
    func searchZoomDestination(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            navigationTransition(.zoom(sourceID: id, in: namespace))
        } else {
            self
        }
    }
}
