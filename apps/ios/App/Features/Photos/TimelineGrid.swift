import BentoAPI
import BentoData
import BentoDesign
import Observation
import SwiftUI

/// Where the grid sits in its scroll view, written by a geometry probe and read only by the fast scroller and the
/// gesture code (so scrolling never re-renders the grid itself).
@MainActor
@Observable
final class ScrollMetrics {
    /// The grid's top in the scroll view's coordinates (negative once scrolled past it).
    var gridTop: CGFloat = 0
    var viewport: CGSize = .zero
    /// When the person last scrolled (the fast scroller shows while they do).
    var lastScroll: Date = .distantPast
}

/// The grid's transient gesture state: reference-typed so that writing it never re-renders the grid.
@MainActor
final class GridGestureState {
    var anchor: Int?
    var selects = true
    var began = false
    var finger: CGPoint?
    var autoScroll: Task<Void, Never>?
    var pinchAnchor: (id: String, unitY: CGFloat)?
    var stepper = PinchStepper()
}

/// Live pinch scale, observed only by the wrapper that scales the grid.
@MainActor
@Observable
final class PinchState {
    var scale: CGFloat = 1
    var anchor: UnitPoint = .center
}

/// Memoized layout: rebuilt only when the months, the overlay, the density or the width change.
@MainActor
final class LayoutMemo {
    struct Key: Equatable {
        let version: Int
        let overlay: Int
        let density: GridDensity
        let width: CGFloat
        let cached: Int
        let sectionHeader: CGFloat
        let dayHeader: CGFloat
    }

    var key: Key?
    var layout = TimelineLayout.empty
}

/// What a tile can do, for taps and VoiceOver actions.
struct TileActions {
    var open: (TimelineItem) -> Void
    var favorite: (AssetResponse) -> Void
    var share: (AssetResponse) -> Void
    var delete: (AssetResponse) -> Void
}

/// The Fotos timeline (Android's `MediaGrid`): square tiles under sticky month (or year) headers and day headers,
/// pinch to change density anchored at the fingers, tap to open, long-press to select and drag to extend the range
/// (the grid scrolls by itself near the edges), a fast scroller with the month under the thumb, pull to refresh.
/// `header` scrolls above the grid (cards, banners, Recuerdos).
struct PhotosTimelineView<Header: View>: View {
    let store: TimelineStore
    let selection: PhotoSelection
    @Binding var density: GridDensity
    let scrollToTop: Int
    @Binding var jump: String?
    /// An asset to bring on screen without animation (the viewer closing on another photo than it opened).
    @Binding var reveal: String?
    let zoom: Namespace.ID
    let bottomInset: CGFloat
    let actions: TileActions
    @ViewBuilder let header: () -> Header

    @Environment(PhotosServices.self) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.displayScale) private var displayScale
    @ScaledMetric(relativeTo: .title3) private var sectionHeaderHeight: CGFloat = 56
    @ScaledMetric(relativeTo: .subheadline) private var dayHeaderHeight: CGFloat = 40
    @State private var metrics = ScrollMetrics()
    @State private var memo = LayoutMemo()
    @State private var gesture = GridGestureState()
    @State private var pinch = PinchState()
    @State private var dragging = false
    @GestureState private var pressing = false

    static var scrollSpace: String { "photos.scroll" }
    static var topID: String { "photos.top" }

    var body: some View {
        GeometryReader { geometry in
            let layout = layout(width: geometry.size.width)
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(spacing: 0) {
                        Color.clear.frame(height: 0).id(Self.topID)
                        header()
                        PinchScaled(state: pinch) {
                            grid(layout, proxy: proxy)
                        }
                    }
                    .padding(.bottom, bottomInset)
                }
                .coordinateSpace(.named(Self.scrollSpace))
                .scrollDisabled(dragging)
                .refreshable { await store.refresh() }
                .simultaneousGesture(pinchGesture(proxy: proxy, size: geometry.size), including: .all)
                .overlay(alignment: .topTrailing) {
                    FastScroller(layout: layout, metrics: metrics, bottomInset: bottomInset) { row in
                        proxy.scrollTo(row, anchor: .top)
                    }
                }
                .onAppear { metrics.viewport = geometry.size }
                .onChange(of: geometry.size) { _, size in metrics.viewport = size }
                .onChange(of: scrollToTop) { _, _ in
                    withBentoAnimation(.layer) { proxy.scrollTo(Self.topID, anchor: .top) }
                }
                .onChange(of: density) { _, _ in restorePinchAnchor(proxy: proxy, width: geometry.size.width) }
                .onChange(of: jump) { _, day in
                    guard let day else { return }
                    jump = nil
                    Task { await scroll(toDay: day, proxy: proxy, width: geometry.size.width) }
                }
                .onChange(of: reveal) { _, id in
                    guard let id else { return }
                    reveal = nil
                    guard let rowID = layout.rowOfAsset[id],
                          let row = layout.rows.first(where: { $0.row.id == rowID })?.row else { return }
                    let top = -metrics.gridTop
                    let visible = row.y >= top && row.y + row.height <= top + metrics.viewport.height - bottomInset
                    if !visible { proxy.scrollTo(rowID, anchor: .center) }
                }
                .onChange(of: pressing) { _, now in if !now { endDrag() } }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Fotos y videos por fecha"))
        .accessibilityAction(named: Text("Ver más fotos por fila")) { step(-1) }
        .accessibilityAction(named: Text("Ver fotos más grandes")) { step(1) }
    }

    // MARK: Layout

    private func layoutMonths() -> [LayoutMonth] {
        if store.months.isEmpty, let cached = store.cached {
            var months: [LayoutMonth] = []
            var current: [TimelineItem] = []
            for asset in cached where !services.overlay.isHidden(asset.id) {
                let item = TimelineItem(day: MediaFormat.dayOf(asset), asset: services.overlay.apply(asset))
                if let last = current.last, last.month != item.month {
                    months.append(LayoutMonth(id: last.month, items: current, count: current.count))
                    current = []
                }
                current.append(item)
            }
            if let last = current.last { months.append(LayoutMonth(id: last.month, items: current, count: current.count)) }
            return months
        }
        return store.months.map { LayoutMonth(id: $0.id, items: store.items($0.id), count: store.displayCount($0)) }
    }

    private func layout(width: CGFloat) -> TimelineLayout {
        let key = LayoutMemo.Key(version: store.version, overlay: services.overlay.revision, density: density,
                                 width: width, cached: store.cached?.count ?? -1,
                                 sectionHeader: sectionHeaderHeight, dayHeader: dayHeaderHeight)
        if memo.key == key { return memo.layout }
        let spacing: CGFloat = 2
        let columns = density.columns(width: width)
        let tile = max(1, (width - spacing * CGFloat(columns - 1)) / CGFloat(columns))
        let metrics = TimelineLayout.Metrics(columns: columns, tile: tile, spacing: spacing,
                                             sectionHeader: sectionHeaderHeight, dayHeader: dayHeaderHeight)
        let layout = TimelineLayout.build(layoutMonths(), level: density.headers, metrics: metrics)
        memo.key = key
        memo.layout = layout
        return layout
    }

    // MARK: Grid

    private func grid(_ layout: TimelineLayout, proxy: ScrollViewProxy) -> some View {
        LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
            ForEach(layout.sections) { section in
                Section {
                    ForEach(section.rows) { row in
                        rowView(row, layout: layout)
                            .frame(height: row.height, alignment: .top)
                            .id(row.id)
                            .onAppear { row.months.forEach(store.monthAppeared) }
                            .onDisappear { row.months.forEach(store.monthDisappeared) }
                    }
                } header: {
                    SectionHeaderView(section: section, level: layout.level, height: layout.metrics.sectionHeader,
                                      selection: selection, loaded: { layout.items(of: section).map(\.asset) }) {
                        toggleSpan(section.span, items: layout.items(of: section))
                    }
                }
            }
        }
        .background {
            GeometryReader { probe in
                Color.clear.onChange(of: probe.frame(in: .named(Self.scrollSpace)).minY, initial: true) { old, new in
                    metrics.gridTop = new
                    if abs(old - new) > 0.5 { metrics.lastScroll = Date() }
                }
            }
        }
        .simultaneousGesture(pressDrag(layout, proxy: proxy))
    }

    @ViewBuilder
    private func rowView(_ row: GridRow, layout: TimelineLayout) -> some View {
        switch row.kind {
        case let .day(day):
            DayHeaderRow(day: day, selection: selection, loaded: layout.items(ofDay: day).map(\.asset)) {
                toggleSpan(.day(day), items: Array(layout.items(ofDay: day)))
            }
        case let .tiles(cells):
            let size = layout.metrics.tile
            HStack(spacing: layout.metrics.spacing) {
                ForEach(cells) { cell in
                    Group {
                        if let item = cell.item {
                            PhotoTile(item: item, selection: selection, density: density, zoom: zoom,
                                      pixels: Int(size * displayScale), actions: actions,
                                      onToggle: { toggle(item, layout: layout) },
                                      onLongPress: { longPress(cell, layout: layout) })
                        } else {
                            BentoColor.sunken.accessibilityHidden(true)
                        }
                    }
                    .frame(width: size, height: size)
                }
            }
        }
    }

    // MARK: Selection

    private func toggle(_ item: TimelineItem, layout: TimelineLayout) {
        selection.toggle(item.asset, day: item.day, loaded: layout.tiles)
        if selection.isEmpty { selection.modeOn = false }
    }

    /// A long press selects the photo (entering selection mode) and anchors a range drag there.
    private func longPress(_ cell: GridTile, layout: TimelineLayout) {
        guard let item = cell.item else { return }
        let wasActive = selection.active
        let selected = selection.isSelected(item.asset, day: item.day)
        if !selected { selection.toggle(item.asset, day: item.day, loaded: layout.tiles) }
        selection.modeOn = true
        gesture.anchor = cell.flat
        gesture.selects = true
        gesture.began = false
        dragging = true
        if !wasActive || !selected { BentoHaptics.perform(.longPress) }
        // The grid's own press gesture ends the drag; should it never have started, scrolling comes back anyway.
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(700))
            if !pressing && !gesture.began { endDrag() }
        }
    }

    private func toggleSpan(_ span: DateSpan, items: [TimelineItem]) {
        let assets = items.map(\.asset)
        if selection.spanSelected(span, loaded: assets) {
            withBentoAnimation(.state) { selection.unselectSpan(span, loaded: items) }
            if selection.isEmpty { selection.modeOn = false }
            return
        }
        selection.modeOn = true
        let complete = store.isSpanLoaded(span) && !store.months.isEmpty
        let store = store
        Task {
            await selection.selectSpan(span, loaded: assets, complete: complete,
                                       resolve: { try await store.select($0) })
        }
    }

    // MARK: Long-press drag

    private func pressDrag(_ layout: TimelineLayout, proxy: ScrollViewProxy) -> some Gesture {
        LongPressGesture(minimumDuration: 0.35, maximumDistance: 10)
            .sequenced(before: DragGesture(minimumDistance: 0, coordinateSpace: .local))
            .updating($pressing) { value, state, _ in
                if case .second(true, _) = value { state = true }
            }
            .onChanged { value in
                guard case let .second(true, drag?) = value, let anchor = gesture.anchor else { return }
                if !gesture.began {
                    gesture.began = true
                    selection.beginDrag(at: anchor, tiles: layout.tiles, selects: gesture.selects)
                }
                gesture.finger = CGPoint(x: drag.location.x, y: drag.location.y + metrics.gridTop)
                extendDrag(layout)
                autoScrollIfNeeded(layout, proxy: proxy)
            }
    }

    private func extendDrag(_ layout: TimelineLayout) {
        guard let finger = gesture.finger else { return }
        let point = CGPoint(x: finger.x, y: finger.y - metrics.gridTop)
        guard let cell = layout.nearestTile(at: point) else { return }
        selection.drag(to: cell.flat, tiles: layout.tiles)
    }

    /// Near the top or bottom edge the grid scrolls a row at a time while the finger rests there.
    private func autoScrollIfNeeded(_ layout: TimelineLayout, proxy: ScrollViewProxy) {
        guard gesture.autoScroll == nil else { return }
        gesture.autoScroll = Task { @MainActor in
            while !Task.isCancelled, let finger = gesture.finger {
                let edge: CGFloat = 72
                let height = metrics.viewport.height
                let down = finger.y > height - edge - bottomInset
                let up = finger.y < edge
                guard up || down else { break }
                let visibleTop = -metrics.gridTop
                if down, let index = layout.rowIndex(atY: visibleTop + height - bottomInset),
                   index + 1 < layout.rows.count {
                    withAnimation(.linear(duration: 0.08)) {
                        proxy.scrollTo(layout.rows[index + 1].row.id, anchor: .bottom)
                    }
                } else if up, let index = layout.rowIndex(atY: max(0, visibleTop)), index > 0 {
                    withAnimation(.linear(duration: 0.08)) {
                        proxy.scrollTo(layout.rows[index - 1].row.id, anchor: .top)
                    }
                } else {
                    break
                }
                try? await Task.sleep(for: .milliseconds(90))
                extendDrag(layout)
            }
            gesture.autoScroll = nil
        }
    }

    private func endDrag() {
        gesture.autoScroll?.cancel()
        gesture.autoScroll = nil
        gesture.anchor = nil
        gesture.finger = nil
        gesture.began = false
        selection.endDrag()
        dragging = false
    }

    // MARK: Pinch

    private func pinchGesture(proxy: ScrollViewProxy, size: CGSize) -> some Gesture {
        MagnifyGesture(minimumScaleDelta: 0.02)
            .onChanged { value in
                if gesture.pinchAnchor == nil {
                    let layout = memo.layout
                    let point = CGPoint(x: value.startLocation.x, y: value.startLocation.y - metrics.gridTop)
                    if let cell = layout.nearestTile(at: point), let item = cell.item {
                        let unitY = size.height > 0 ? value.startLocation.y / size.height : 0.5
                        gesture.pinchAnchor = (item.id, min(max(unitY, 0), 1))
                    }
                    pinch.anchor = UnitPoint(x: size.width > 0 ? value.startLocation.x / size.width : 0.5,
                                             y: 0.5)
                }
                let stepped = gesture.stepper.feed(value.magnification)
                if stepped != 0 {
                    step(stepped)
                    pinch.scale = 1
                } else if !reduceMotion {
                    pinch.scale = min(max(gesture.stepper.progress, 0.85), 1.2)
                }
            }
            .onEnded { _ in
                gesture.stepper.reset()
                withBentoAnimation(.settle) { pinch.scale = 1 }
                gesture.pinchAnchor = nil
            }
    }

    /// One density step: +1 bigger tiles (fingers apart), -1 more tiles per row.
    private func step(_ direction: Int) {
        let next = direction > 0 ? density.larger : density.smaller
        guard next != density else { return }
        BentoHaptics.perform(.segmentTick)
        withBentoAnimation(.settle) { density = next }
    }

    private func restorePinchAnchor(proxy: ScrollViewProxy, width: CGFloat) {
        guard let anchor = gesture.pinchAnchor else { return }
        let layout = layout(width: width)
        guard let row = layout.rowOfAsset[anchor.id] else { return }
        proxy.scrollTo(row, anchor: UnitPoint(x: 0.5, y: anchor.unitY))
    }

    // MARK: Recuerdos jump

    private func scroll(toDay day: String, proxy: ScrollViewProxy, width: CGFloat) async {
        if density.headers != .day { density = .comfortable }
        await store.loadCompletely(String(day.prefix(7)))
        try? await Task.sleep(for: .milliseconds(50))
        let layout = layout(width: width)
        let target = layout.rowOfDay[day]
            ?? layout.sections.first(where: { $0.months.contains(String(day.prefix(7))) })?.rows.first?.id
        guard let target else { return }
        withBentoAnimation(.layer) { proxy.scrollTo(target, anchor: .top) }
    }
}

/// Scales its content with the live pinch; only this wrapper observes the scale.
private struct PinchScaled<Content: View>: View {
    let state: PinchState
    @ViewBuilder let content: () -> Content

    var body: some View {
        content()
            .scaleEffect(state.scale, anchor: state.anchor)
    }
}

// MARK: - Tiles

/// One photo: thumbnail over its ThumbHash, badges bottom-left on a veil, selection inset and check, a rotation
/// override turning the picture only. The grid owns the long-press drag; the tile opens, toggles and long-presses.
struct PhotoTile: View {
    let item: TimelineItem
    let selection: PhotoSelection
    let density: GridDensity
    let zoom: Namespace.ID
    let pixels: Int
    let actions: TileActions
    let onToggle: () -> Void
    let onLongPress: () -> Void

    var body: some View {
        let asset = item.asset
        let selected = selection.isSelected(asset, day: item.day)
        let mode = selection.active
        BentoAsyncImage(.thumbnail(asset, size: .atLeast(pixels))) { phase in
            thumbnail(phase.image, asset: asset, selected: selected, mode: mode)
        }
        .contentShape(Rectangle())
        .bentoZoomSource(id: asset.id, in: zoom)
        .onTapGesture {
            if mode { onToggle() } else { actions.open(item) }
        }
        .onLongPressGesture(minimumDuration: 0.35, maximumDistance: 10) { onLongPress() }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: TileLabel.describe(asset, day: item.day, selected: selected)))
        .accessibilityAddTraits(selected ? [.isButton, .isImage, .isSelected] : [.isButton, .isImage])
        .accessibilityHint(mode ? Text("Seleccionar") : Text("Abrir"))
        .accessibilityAction { if mode { onToggle() } else { actions.open(item) } }
        .accessibilityAction(named: selected ? Text("Quitar selección") : Text("Seleccionar")) { onToggle() }
        .accessibilityAction(named: asset.favorite ? Text("Quitar de favoritos") : Text("Añadir a favoritos")) {
            actions.favorite(asset)
        }
        .accessibilityAction(named: Text("Compartir")) { actions.share(asset) }
        .accessibilityAction(named: Text("Mover a la papelera")) { actions.delete(asset) }
    }

    @ViewBuilder
    private func thumbnail(_ image: Image?, asset: AssetResponse, selected: Bool, mode: Bool) -> some View {
        let rotation = MediaRotation.degrees(asset)
        if rotation == 0 {
            BentoThumbnail(image: image, thumbhash: asset.thumbhash, isSelected: selected, selectionMode: mode) {
                if density.showsBadges { TileBadges(asset: asset) }
            }
        } else {
            // A square maps onto itself at every quarter turn: turning the whole thumbnail is exact, and the badges
            // and the check stay put outside the turned layer.
            ZStack {
                BentoThumbnail(image: image, thumbhash: asset.thumbhash, isSelected: selected, selectionMode: false)
                    .rotationEffect(.degrees(Double(rotation)))
                if density.showsBadges { TileBadges(asset: asset) }
            }
            .overlay(alignment: .topLeading) {
                if mode { BentoSelectionCheck(isSelected: selected).padding(BentoSpacing.s2) }
            }
        }
    }
}

private extension BentoImagePhase {
    var image: Image? {
        if case let .success(image) = self { return image }
        return nil
    }
}

/// The person's metadata-only rotation override, normalised to 0/90/180/270 (Android's `MediaRotation`).
enum MediaRotation {
    static func degrees(_ asset: AssetResponse) -> Int { normalize(asset.rotation) }

    static func normalize(_ rotation: Int) -> Int { ((rotation % 360 + 360) % 360) / 90 * 90 }

    static func swapsAxes(_ degrees: Int) -> Bool { degrees == 90 || degrees == 270 }

    /// On-screen aspect ratio (width / height) of a `width`×`height` item turned by `degrees`.
    static func aspect(width: Int?, height: Int?, degrees: Int) -> CGFloat {
        guard let width, let height, min(width, height) > 0 else { return 1 }
        let ratio = CGFloat(width) / CGFloat(height)
        return swapsAxes(degrees) ? 1 / ratio : ratio
    }
}

/// Duration, favorite, offline and upload badges, bottom-left on small veils.
private struct TileBadges: View {
    let asset: AssetResponse

    var body: some View {
        let badge = UploadBadge(asset)
        let video = MediaFormat.isVideo(asset)
        if video || asset.favorite || asset.offlinePinned || badge != .none {
            HStack(spacing: 4) {
                if video { BentoVideoBadge(duration: asset.durationMs.map(MediaFormat.duration(milliseconds:))) }
                if asset.favorite { veil { BentoFavoriteMark(isFavorite: true, size: .custom(11), onMedia: true) } }
                if asset.offlinePinned { veil { BentoSymbol(.download, size: .custom(11)) } }
                if badge != .none { veil { BentoSymbol(badge == .pending ? .cloudUpload : .cloudOff, size: .custom(11)) } }
            }
            .foregroundStyle(BentoColor.white)
            .padding(6)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            .accessibilityHidden(true)
        }
    }

    private func veil<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        content().padding(3).background(BentoColor.black.opacity(0.5), in: Circle())
    }
}

/// VoiceOver text for a tile: "Video, 0:42, 12 de marzo de 2024, en favoritos, en la selección".
@MainActor
enum TileLabel {
    static func describe(_ asset: AssetResponse, day: String, selected: Bool) -> String {
        var parts: [String] = []
        if MediaFormat.isVideo(asset) {
            if let duration = asset.durationMs.map(MediaFormat.duration(milliseconds:)) {
                parts.append(String(localized: "Video, \(duration)"))
            } else {
                parts.append(String(localized: "Video"))
            }
        } else {
            parts.append(String(localized: "Foto"))
        }
        parts.append(MediaFormat.longDate(day))
        if asset.dateEstimated { parts.append(String(localized: "fecha estimada")) }
        if asset.favorite { parts.append(String(localized: "en favoritos")) }
        if asset.offlinePinned { parts.append(String(localized: "disponible sin conexión")) }
        switch asset.remoteState {
        case "local_only": parts.append(String(localized: "pendiente de respaldo"))
        case "uploading": parts.append(String(localized: "subiendo"))
        case "failed": parts.append(String(localized: "no se pudo respaldar"))
        default: break
        }
        if selected { parts.append(String(localized: "en la selección")) }
        return parts.joined(separator: ", ")
    }
}

extension View {
    /// The grid side of the viewer's zoom transition (iOS 18); nothing on iOS 17, where the viewer fades in.
    @ViewBuilder
    func bentoZoomSource(id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            matchedTransitionSource(id: id, in: namespace)
        } else {
            self
        }
    }
}

// MARK: - Headers

/// Sticky month header ("Marzo de 2024") or, in the year view, the year with its count; in selection mode it offers
/// "Seleccionar mes" / "Quitar mes".
private struct SectionHeaderView: View {
    let section: GridSection
    let level: HeaderLevel
    let height: CGFloat
    let selection: PhotoSelection
    let loaded: () -> [AssetResponse]
    let onToggle: () -> Void

    var body: some View {
        HStack(alignment: .lastTextBaseline, spacing: 10) {
            Text(verbatim: section.title)
                .bentoFont(.monthHeader)
                .monospacedDigit()
                .foregroundStyle(BentoColor.ink)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .accessibilityAddTraits(.isHeader)
                .accessibilityLabel(level == .year
                    ? Text("Año \(section.title), \(section.count) fotos")
                    : Text(verbatim: section.title))
            if level == .year {
                Text(section.count, format: .number)
                    .bentoFont(.metadata)
                    .monospacedDigit()
                    .foregroundStyle(BentoColor.inkMuted)
                    .accessibilityHidden(true)
            }
            Spacer(minLength: 0)
            if selection.active, level != .year {
                let all = selection.spanSelected(section.span, loaded: loaded())
                Button(action: onToggle) {
                    (all ? Text("Quitar mes") : Text("Seleccionar mes"))
                        .bentoFont(.labelStrong)
                        .foregroundStyle(BentoColor.accentInk)
                }
                .buttonStyle(BentoPressStyle())
                .accessibilityLabel(all ? Text("Quitar la selección de \(section.title)")
                    : Text("Seleccionar las fotos de \(section.title)"))
                .transition(.opacity)
            }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.bottom, BentoSpacing.s2)
        .frame(height: height, alignment: .bottom)
        .frame(maxWidth: .infinity)
        .background(BentoColor.surface.opacity(0.97))
        .contentShape(Rectangle())
        .bentoAnimation(.state, value: selection.active)
    }
}

/// "Hoy", "Ayer", "mar, 12 de mar": in selection mode a check that selects the whole day.
private struct DayHeaderRow: View {
    let day: String
    let selection: PhotoSelection
    let loaded: [AssetResponse]
    let onToggle: () -> Void

    var body: some View {
        let title = MediaFormat.dayTitle(day)
        let mode = selection.active
        let all = mode && selection.spanSelected(.day(day), loaded: loaded)
        Button {
            if mode { onToggle() }
        } label: {
            HStack(spacing: 10) {
                if mode {
                    BentoSelectionCheck(isSelected: all)
                        .transition(.scale(scale: 0.6).combined(with: .opacity))
                }
                Text(verbatim: title)
                    .bentoFont(.label)
                    .foregroundStyle(BentoColor.inkMuted)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, BentoSpacing.s4)
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .allowsHitTesting(mode)
        .accessibilityAddTraits(.isHeader)
        .accessibilityLabel(mode
            ? (all ? Text("Quitar la selección del \(title)") : Text("Seleccionar las fotos del \(title)"))
            : Text(verbatim: title))
        .bentoAnimation(.state, value: mode)
    }
}
