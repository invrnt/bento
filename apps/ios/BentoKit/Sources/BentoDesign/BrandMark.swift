import SwiftUI

/// Geometry of the mark on its 32×32 grid (`docs/design-system/brand.md` §3, same as Android's `Brand.kt`).
enum MarkGeometry {
    static let grid: CGFloat = 32
    static let outerRadius: CGFloat = 9
    static let cellRadius: CGFloat = 3.5
    static let tall = CGRect(x: 4.5, y: 5, width: 10.5, height: 22)
    static let top = CGRect(x: 17, y: 5, width: 10.5, height: 10)
    static let bottom = CGRect(x: 17, y: 17, width: 10.5, height: 10)
    static let ume = CGPoint(x: 22.25, y: 22)
    static let umeRadius: CGFloat = 2.75
    static let cells = [tall, top, bottom]
}

/// The Bento mark: lacquer box, three compartments, one ume. Decorative unless given a label.
public struct BrandMark: View {
    let size: CGFloat
    let label: LocalizedStringKey?
    var box: Color = BentoColor.ink
    var cell: Color = BentoColor.tray

    public init(size: CGFloat = 28, label: LocalizedStringKey? = nil) {
        self.size = max(size, 16)
        self.label = label
    }

    /// The mark drawn on lacquer (inverted box and compartments).
    public func onLacquer() -> BrandMark {
        var copy = self
        copy.box = BentoColor.onLacquer
        copy.cell = BentoColor.lacquer
        return copy
    }

    public var body: some View {
        Canvas { context, canvas in
            let scale = canvas.width / MarkGeometry.grid
            context.scaleBy(x: scale, y: scale)
            context.fill(Path(roundedRect: CGRect(x: 0, y: 0, width: 32, height: 32),
                              cornerRadius: MarkGeometry.outerRadius, style: .continuous), with: .color(box))
            for rect in MarkGeometry.cells {
                context.fill(Path(roundedRect: rect, cornerRadius: MarkGeometry.cellRadius, style: .continuous),
                             with: .color(cell))
            }
            let ume = MarkGeometry.ume
            let radius = MarkGeometry.umeRadius
            context.fill(Path(ellipseIn: CGRect(x: ume.x - radius, y: ume.y - radius, width: radius * 2,
                                                height: radius * 2)), with: .color(BentoColor.shu))
        }
        .frame(width: size, height: size)
        .accessibilityElement()
        .accessibilityHidden(label == nil)
        .accessibilityLabel(label.map { Text($0) } ?? Text(verbatim: ""))
        .accessibilityAddTraits(.isImage)
    }
}

/// The only page-loading indicator: compartments fill one after another and the ume lands last. With Reduce Motion
/// it is a still, half-filled box.
public struct BentoLoader: View {
    let size: CGFloat
    var tint: Color
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(size: CGFloat = 32, tint: Color = BentoColor.inkMuted) {
        self.size = size
        self.tint = tint
    }

    public var body: some View {
        TimelineView(.animation(paused: reduceMotion)) { timeline in
            let time = timeline.date.timeIntervalSinceReferenceDate
            Canvas { context, canvas in
                let scale = canvas.width / MarkGeometry.grid
                context.scaleBy(x: scale, y: scale)
                context.stroke(Path(roundedRect: CGRect(x: 1, y: 1, width: 30, height: 30), cornerRadius: 8.5,
                                    style: .continuous), with: .color(tint.opacity(0.5)), lineWidth: 1.5)
                for (index, rect) in MarkGeometry.cells.enumerated() {
                    context.fill(Path(roundedRect: rect, cornerRadius: MarkGeometry.cellRadius, style: .continuous),
                                 with: .color(tint.opacity(alpha(index, time))))
                }
                let ume = MarkGeometry.ume
                let radius = MarkGeometry.umeRadius
                context.fill(Path(ellipseIn: CGRect(x: ume.x - radius, y: ume.y - radius, width: radius * 2,
                                                    height: radius * 2)),
                             with: .color(BentoColor.shu.opacity(alpha(3, time))))
            }
        }
        .frame(width: size, height: size)
        .accessibilityElement()
        .accessibilityLabel(Text("Cargando", bundle: .module))
        .accessibilityAddTraits(.updatesFrequently)
    }

    /// Per-cell opacity: one `--duration-bento` cycle, each cell 180 ms after the previous one, eased in and out.
    private func alpha(_ index: Int, _ time: TimeInterval) -> Double {
        if reduceMotion { return 0.6 }
        let cycle = BentoDuration.bento
        let phase = (time - Double(index) * 0.18).truncatingRemainder(dividingBy: cycle) / cycle
        let wrapped = phase < 0 ? phase + 1 : phase
        let peak = 0.35
        let rise = wrapped < peak ? wrapped / peak : 1 - (wrapped - peak) / (1 - peak)
        let eased = rise * rise * (3 - 2 * rise)
        return 0.25 + 0.75 * eased
    }
}
