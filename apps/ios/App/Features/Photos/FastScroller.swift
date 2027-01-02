import BentoDesign
import SwiftUI

/// The date scrubber on the grid's right edge (Android's `FastScroller`): it shows while the person scrolls, and
/// dragging the thumb jumps through the timeline with the month (the year in the year view) in a bubble, year marks
/// along the track and a tick each time the year changes. VoiceOver adjusts it a month at a time.
struct FastScroller: View {
    let layout: TimelineLayout
    let metrics: ScrollMetrics
    let bottomInset: CGFloat
    let onScrub: (String) -> Void

    @State private var visible = false
    @State private var dragFraction: CGFloat?
    @State private var lastRow: Int?
    @State private var lastYear: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private let thumbHeight: CGFloat = 44
    private let topInset: CGFloat = 12

    var body: some View {
        let viewport = metrics.viewport.height
        let scrollable = max(1, layout.height - viewport + bottomInset)
        if layout.height > viewport * 3, viewport > 0 {
            let track = max(1, viewport - bottomInset - topInset * 2 - thumbHeight)
            let live = min(max(-metrics.gridTop / scrollable, 0), 1)
            let fraction = dragFraction ?? live
            ZStack(alignment: .topTrailing) {
                if dragFraction != nil { yearMarks(track: track).transition(.opacity) }
                HStack(alignment: .center, spacing: BentoSpacing.s2) {
                    if dragFraction != nil, let title = title(at: fraction, scrollable: scrollable) {
                        Text(verbatim: title)
                            .bentoFont(.labelStrong)
                            .monospacedDigit()
                            .foregroundStyle(BentoColor.ink)
                            .padding(.horizontal, 14)
                            .padding(.vertical, 8)
                            .background(BentoColor.raised, in: Capsule())
                            .bentoShadow(.md, in: Capsule())
                            .transition(.bentoPop(reduceMotion: reduceMotion))
                            .accessibilityHidden(true)
                    }
                    thumb
                        .gesture(drag(track: track, scrollable: scrollable))
                }
                .offset(y: topInset + fraction * track)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            .padding(.trailing, 2)
            .opacity(visible || dragFraction != nil ? 1 : 0)
            .offset(x: visible || dragFraction != nil || reduceMotion ? 0 : 12)
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: visible)
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: dragFraction == nil)
            .allowsHitTesting(visible || dragFraction != nil)
            .task(id: metrics.lastScroll) {
                guard Date().timeIntervalSince(metrics.lastScroll) < 1 else { return }
                visible = true
                try? await Task.sleep(for: .milliseconds(1600))
                if !Task.isCancelled, dragFraction == nil { visible = false }
            }
            .accessibilityElement()
            .accessibilityLabel(Text("Desplazamiento rápido por fecha"))
            .accessibilityValue(Text(verbatim: title(at: live, scrollable: scrollable) ?? ""))
            .accessibilityAdjustableAction { direction in
                adjust(direction == .increment ? 1 : -1, live: live, scrollable: scrollable)
            }
        }
    }

    private var thumb: some View {
        Image(systemName: "chevron.up.chevron.down")
            .font(.system(size: 13, weight: .bold))
            .foregroundStyle(dragFraction != nil ? BentoColor.onAccent : BentoColor.inkMuted)
            .frame(width: 34, height: thumbHeight)
            .background(dragFraction != nil ? BentoColor.accent : BentoColor.raised, in: Capsule())
            .overlay { Capsule().strokeBorder(BentoColor.line, lineWidth: dragFraction != nil ? 0 : 1) }
            .bentoShadow(.sm, in: Capsule(), fill: dragFraction != nil ? BentoColor.accent : BentoColor.raised)
            .scaleEffect(dragFraction != nil && !reduceMotion ? 1.08 : 1)
            .frame(width: 48, height: 56)
            .contentShape(Rectangle())
    }

    private func drag(track: CGFloat, scrollable: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 0, coordinateSpace: .global)
            .onChanged { value in
                if startFraction == nil {
                    let live = min(max(-metrics.gridTop / scrollable, 0), 1)
                    startFraction = live
                    lastYear = year(at: live, scrollable: scrollable)
                }
                let next = min(max((startFraction ?? 0) + value.translation.height / track, 0), 1)
                dragFraction = next
                scrub(to: next, scrollable: scrollable)
            }
            .onEnded { _ in
                dragFraction = nil
                startFraction = nil
                lastRow = nil
                metrics.lastScroll = Date()
            }
    }

    @State private var startFraction: CGFloat?

    private func scrub(to fraction: CGFloat, scrollable: CGFloat) {
        guard let index = layout.rowIndex(atY: fraction * scrollable), index != lastRow else { return }
        lastRow = index
        onScrub(layout.rows[index].row.id)
        let year = year(at: fraction, scrollable: scrollable)
        if year != lastYear {
            lastYear = year
            BentoHaptics.perform(.segmentTick)
        }
    }

    private func adjust(_ direction: Int, live: CGFloat, scrollable: CGFloat) {
        guard let index = layout.rowIndex(atY: live * scrollable) else { return }
        let section = layout.rows[index].section
        let target = max(0, min(layout.sections.count - 1, section + direction))
        if let row = layout.sections[target].rows.first { onScrub(row.id) }
    }

    private func title(at fraction: CGFloat, scrollable: CGFloat) -> String? {
        guard let index = layout.rowIndex(atY: fraction * scrollable) else { return nil }
        return layout.section(containingRow: index)?.title
    }

    private func year(at fraction: CGFloat, scrollable: CGFloat) -> String? {
        guard let index = layout.rowIndex(atY: fraction * scrollable) else { return nil }
        return layout.section(containingRow: index)?.months.first.map { String($0.prefix(4)) }
    }

    /// Year labels where each year starts, skipping those that would overlap the one above.
    private func yearMarks(track: CGFloat) -> some View {
        let scrollable = max(1, layout.height - metrics.viewport.height + bottomInset)
        var marks: [(String, CGFloat)] = []
        var lastYear: String?
        for section in layout.sections {
            guard let year = section.months.first.map({ String($0.prefix(4)) }), year != lastYear else { continue }
            lastYear = year
            let y = topInset + min(1, section.y / scrollable) * track + thumbHeight / 2
            if let previous = marks.last, y - previous.1 < 22 { continue }
            marks.append((year, y))
        }
        return ZStack(alignment: .topTrailing) {
            ForEach(marks, id: \.0) { mark in
                Text(verbatim: mark.0)
                    .bentoFont(.caption)
                    .monospacedDigit()
                    .foregroundStyle(BentoColor.inkMuted)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(BentoColor.surface.opacity(0.9), in: Capsule())
                    .offset(y: mark.1 - 9)
            }
        }
        .padding(.trailing, 56)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
