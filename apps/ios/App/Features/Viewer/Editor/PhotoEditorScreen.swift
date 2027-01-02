import BentoAPI
import BentoData
import BentoDesign
import SwiftUI
import UIKit

/// What one finger is doing on the canvas.
private enum EditorGesture {
    case crop(EditorCropHandle, start: EditorPoint, crop: EditorBox)
    case move(EditorLayer, start: EditorPoint)
    case end(EditorLayer.TwoPoint, toEnd: Bool)
    case draw(EditorLayer)
}

/// How the working image maps onto the stage.
private struct EditorView {
    let region: EditorBox
    let scale: CGFloat
    let left: CGFloat
    let top: CGFloat

    func toWorking(_ point: CGPoint) -> EditorPoint {
        EditorPoint(x: (point.x - left) / scale + region.x, y: (point.y - top) / scale + region.y)
    }

    func toScreen(_ point: EditorPoint) -> CGPoint {
        CGPoint(x: left + (point.x - region.x) * scale, y: top + (point.y - region.y) * scale)
    }
}

/// The working image for the current turns and its pixelated twin (rebuilt only when the turns change).
@MainActor
private final class EditorBaseCache {
    var key: String?
    var image: UIImage?
    var pixelated: CGImage?
}

/// Transient gesture state (reference-typed: writing it does not re-render).
@MainActor
private final class EditorGestureBox {
    var gesture: EditorGesture?
    var began = false
}

/// The photo editor (docs/design/photo-editor.md): crop and turn, arrows, lines, shapes, freehand, highlighter, text,
/// numbered markers and redactions, with undo and redo. "Guardar copia" uploads a new photo next to the original
/// (same date, space and folder); the original never changes.
struct PhotoEditorScreen: View {
    let asset: AssetResponse
    let onClose: (Bool) -> Void

    @Environment(PhotosServices.self) private var services
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var source: CGImage?
    @State private var baseCache = EditorBaseCache()
    @State private var history: EditorHistory?
    @State private var preview: EditorDoc?
    @State private var initialTurns = 0
    @State private var tool: EditorTool = .crop
    @State private var colorIndex = 0
    @State private var size = 1
    @State private var aspect: EditorAspect = .free
    @State private var filled = false
    @State private var redact: EditorRedact = .pixelate
    @State private var selectedID: String?
    @State private var textAt: EditorPoint?
    @State private var text = ""
    @State private var failed = false
    @State private var saving = false
    @State private var saveFailed = false
    @State private var confirmDiscard = false
    @State private var box = EditorGestureBox()

    private static let tools: [EditorTool] = [.crop, .select, .arrow, .rect, .ellipse, .line, .pen, .highlighter, .text,
                                              .marker, .redact]

    var body: some View {
        VStack(spacing: 0) {
            topBar
            ZStack {
                if let history, let source {
                    canvas(history.present, source: source)
                } else if failed {
                    BentoErrorState("No se pudo abrir esta foto para editarla.") { Task { await load() } }
                        .padding(BentoSpacing.s4)
                } else {
                    VStack(spacing: BentoSpacing.s3) {
                        ProgressView().tint(BentoColor.white)
                        Text("Abriendo la foto…").bentoFont(.label).foregroundStyle(BentoColor.white.opacity(0.8))
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            if history != nil { bars }
        }
        .background(BentoColor.black.ignoresSafeArea())
        .environment(\.colorScheme, .dark)
        .task { await load() }
        .alert("Añadir texto", isPresented: Binding(get: { textAt != nil }, set: { if !$0 { textAt = nil } })) {
            TextField("Escribe…", text: $text)
            Button("Cancelar", role: .cancel) { textAt = nil }
            Button("Listo") { addText() }
        }
        .confirmationDialog("¿Salir sin guardar?", isPresented: $confirmDiscard, titleVisibility: .visible) {
            Button("Salir sin guardar", role: .destructive) { onClose(false) }
            Button("Seguir editando", role: .cancel) {}
        } message: {
            Text("Perderás los cambios. La foto original no cambia.")
        }
        .alert("No se pudo guardar la copia. Inténtalo otra vez.", isPresented: $saveFailed) {
            Button("Cerrar", role: .cancel) {}
        }
    }

    private var doc: EditorDoc? { preview ?? history?.present }

    private var color: UInt32 { editorColors[colorIndex] }

    // MARK: Top bar

    private var topBar: some View {
        HStack(spacing: BentoSpacing.s2) {
            Button("Cancelar") {
                if history?.present.isEdited(initialTurns: initialTurns) == true { confirmDiscard = true } else {
                    onClose(false)
                }
            }
            .foregroundStyle(BentoColor.white)
            Spacer()
            BentoIconButton(.undo, label: "Deshacer", variant: .overlay) { step { $0.undo() } }
                .disabled(history?.canUndo != true)
            BentoIconButton(.retry, label: "Rehacer", variant: .overlay) { step { $0.redo() } }
                .disabled(history?.canRedo != true)
            Spacer()
            BentoButton("Guardar copia", variant: .primary, size: .small, isLoading: saving) {
                Task { await save() }
            }
            .disabled(history?.present.isEdited(initialTurns: initialTurns) != true)
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
    }

    private func step(_ change: (EditorHistory) -> EditorHistory) {
        guard let history else { return }
        withBentoAnimation(.state) {
            self.history = change(history)
            selectedID = nil
        }
    }

    private func commit(_ next: EditorDoc) {
        guard let history else { return }
        self.history = history.commit(next)
        preview = nil
    }

    // MARK: Canvas

    private func canvas(_ present: EditorDoc, source: CGImage) -> some View {
        let shown = preview ?? present
        let image = shown.working
        let cropping = tool == .crop
        let rendered = baseImage(source, shown)
        return GeometryReader { geometry in
            let margin: CGFloat = cropping ? 28 : 12
            let region = cropping ? EditorBox(x: 0, y: 0, width: CGFloat(image.width), height: CGFloat(image.height))
                : shown.crop
            let scale = max(0.0001, min((geometry.size.width - 2 * margin) / region.width,
                                        (geometry.size.height - 2 * margin) / region.height))
            let left = (geometry.size.width - region.width * scale) / 2
            let top = (geometry.size.height - region.height * scale) / 2
            let view = EditorView(region: region, scale: scale, left: left, top: top)
            Canvas { context, canvasSize in
                var stage = context
                stage.clip(to: Path(CGRect(x: left, y: top, width: region.width * scale, height: region.height * scale)))
                stage.translateBy(x: left, y: top)
                stage.scaleBy(x: scale, y: scale)
                stage.translateBy(x: -region.x, y: -region.y)
                stage.draw(Image(uiImage: rendered.image),
                           in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
                stage.withCGContext { cg in
                    EditorRender.drawLayers(shown.layers, in: cg, image: image, pixelated: rendered.pixelated)
                }
                if cropping {
                    drawCropOverlay(context, shown.crop, view: view, size: canvasSize)
                } else if let id = selectedID, let layer = shown.layers.first(where: { $0.id == id }) {
                    drawSelection(context, layer, image: image, view: view)
                }
            }
            .contentShape(Rectangle())
            .gesture(canvasGesture(view: view))
            .accessibilityElement()
            .accessibilityLabel(Text("Editar foto"))
            .accessibilityAddTraits(.isImage)
        }
        .padding(.vertical, BentoSpacing.s2)
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: tool == .crop)
    }

    /// The working image (and its pixelated twin) for the current turns, rebuilt only when they change.
    private func baseImage(_ source: CGImage, _ doc: EditorDoc) -> (image: UIImage, pixelated: CGImage?) {
        let key = "\(doc.turns)|\(doc.flipped)"
        if baseCache.key == key, let image = baseCache.image { return (image, baseCache.pixelated) }
        let working = EditorRender.working(source, doc)
        let image = UIImage(cgImage: working)
        baseCache.key = key
        baseCache.image = image
        baseCache.pixelated = EditorRender.pixelated(working, doc.working)
        return (image, baseCache.pixelated)
    }

    private func drawCropOverlay(_ context: GraphicsContext, _ crop: EditorBox, view: EditorView, size: CGSize) {
        let tl = view.toScreen(EditorPoint(x: crop.x, y: crop.y))
        let br = view.toScreen(EditorPoint(x: crop.right, y: crop.bottom))
        let frame = CGRect(x: tl.x, y: tl.y, width: br.x - tl.x, height: br.y - tl.y)
        var dim = Path(CGRect(origin: .zero, size: size))
        dim.addRect(frame)
        context.fill(dim, with: .color(.black.opacity(0.55)), style: FillStyle(eoFill: true))
        context.stroke(Path(frame), with: .color(.white), lineWidth: 2)
        for index in 1...2 {
            let x = frame.minX + frame.width * CGFloat(index) / 3
            let y = frame.minY + frame.height * CGFloat(index) / 3
            var grid = Path()
            grid.move(to: CGPoint(x: x, y: frame.minY))
            grid.addLine(to: CGPoint(x: x, y: frame.maxY))
            grid.move(to: CGPoint(x: frame.minX, y: y))
            grid.addLine(to: CGPoint(x: frame.maxX, y: y))
            context.stroke(grid, with: .color(.white.opacity(0.35)), lineWidth: 1)
        }
        for (_, at) in editorCropHandles(crop) {
            let point = view.toScreen(at)
            context.fill(Path(ellipseIn: CGRect(x: point.x - 7, y: point.y - 7, width: 14, height: 14)),
                         with: .color(.white))
        }
    }

    private func drawSelection(_ context: GraphicsContext, _ layer: EditorLayer, image: EditorSize, view: EditorView) {
        let bounds = editorLayerBounds(layer, image, measure: EditorRender.measure)
        let tl = view.toScreen(EditorPoint(x: bounds.x, y: bounds.y))
        let br = view.toScreen(EditorPoint(x: bounds.right, y: bounds.bottom))
        let frame = CGRect(x: tl.x - 6, y: tl.y - 6, width: br.x - tl.x + 12, height: br.y - tl.y + 12)
        context.stroke(Path(frame), with: .color(.white), style: StrokeStyle(lineWidth: 1.5, dash: [10, 8]))
        if case let .twoPoint(shape) = layer {
            for point in [shape.from, shape.to] {
                let center = view.toScreen(point)
                let dot = Path(ellipseIn: CGRect(x: center.x - 8, y: center.y - 8, width: 16, height: 16))
                context.fill(dot, with: .color(.white))
                context.stroke(dot, with: .color(BentoColor.accent), lineWidth: 3)
            }
        }
    }

    // MARK: Gestures

    private func canvasGesture(view: EditorView) -> some Gesture {
        DragGesture(minimumDistance: 0, coordinateSpace: .local)
            .onChanged { value in
                guard let present = history?.present else { return }
                if !box.began {
                    box.began = true
                    box.gesture = begin(at: view.toWorking(value.startLocation), doc: present, view: view)
                }
                guard let gesture = box.gesture else { return }
                preview = apply(gesture, doc: present, point: view.toWorking(value.location), scale: view.scale)
            }
            .onEnded { value in
                defer {
                    box.began = false
                    box.gesture = nil
                }
                guard let present = history?.present, let gesture = box.gesture else {
                    preview = nil
                    return
                }
                let next = apply(gesture, doc: present, point: view.toWorking(value.location), scale: view.scale)
                if case let .draw(layer) = box.gesture, editorIsDegenerate(layer) {
                    preview = nil
                    return
                }
                commit(next)
            }
    }

    private func begin(at start: EditorPoint, doc: EditorDoc, view: EditorView) -> EditorGesture? {
        let slack = 28 / view.scale
        let image = doc.working
        switch tool {
        case .crop:
            if let handle = editorCropHandles(doc.crop).first(where: { $0.1.distance(to: start) <= slack })?.0 {
                return .crop(handle, start: start, crop: doc.crop)
            }
            return doc.crop.contains(start) ? .crop(.move, start: start, crop: doc.crop) : nil
        case .select:
            if let id = selectedID, case let .twoPoint(shape)? = doc.layers.first(where: { $0.id == id }) {
                if shape.to.distance(to: start) <= slack { return .end(shape, toEnd: true) }
                if shape.from.distance(to: start) <= slack { return .end(shape, toEnd: false) }
            }
            let hit = editorLayerAt(doc.layers, start, image, slack: slack, measure: EditorRender.measure)
            selectedID = hit?.id
            return hit.map { .move($0, start: start) }
        case .text:
            textAt = start
            text = ""
            return nil
        case .marker:
            let marker = EditorLayer.marker(.init(id: Self.newID(), at: start, number: editorNextMarker(doc.layers),
                                                  color: color, size: size))
            commit(doc.adding(marker))
            BentoHaptics.perform(.segmentTick)
            return nil
        case .pen, .highlighter:
            return .draw(.stroke(.init(id: Self.newID(), highlighter: tool == .highlighter, points: [start],
                                       color: color, size: size)))
        case .arrow, .line, .rect, .ellipse, .redact:
            return .draw(.twoPoint(.init(id: Self.newID(), kind: tool, from: start, to: start, color: color, size: size,
                                         filled: filled && (tool == .rect || tool == .ellipse), redact: redact)))
        }
    }

    private func apply(_ gesture: EditorGesture, doc: EditorDoc, point: EditorPoint, scale: CGFloat) -> EditorDoc {
        switch gesture {
        case let .crop(handle, start, crop):
            var next = doc
            next.crop = editorDragCrop(crop, handle: handle, delta: point - start, bounds: doc.working,
                                       ratio: handle == .move ? nil : doc.aspectValue(aspect))
            return next
        case let .move(layer, start):
            return doc.replacing(layer.moved(point - start))
        case let .end(shape, toEnd):
            var moved = shape
            if toEnd { moved.to = point } else { moved.from = point }
            return doc.replacing(.twoPoint(moved))
        case let .draw(layer):
            let drawn: EditorLayer
            switch layer {
            case var .stroke(stroke):
                if let last = stroke.points.last, last.distance(to: point) * scale >= 2 { stroke.points.append(point) }
                drawn = .stroke(stroke)
            case var .twoPoint(shape):
                shape.to = point
                drawn = .twoPoint(shape)
            default:
                drawn = layer
            }
            box.gesture = .draw(drawn)
            return doc.adding(drawn)
        }
    }

    private func addText() {
        defer { textAt = nil }
        guard let at = textAt, let present = history?.present else { return }
        let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else { return }
        commit(present.adding(.text(.init(id: Self.newID(), at: at, text: value, color: color, size: size))))
    }

    private static func newID() -> String { "layer-\(UUID().uuidString)" }

    // MARK: Bars

    private var bars: some View {
        VStack(spacing: BentoSpacing.s3) {
            options
                .frame(minHeight: 44)
                .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: tool)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: BentoSpacing.s1) {
                    ForEach(Self.tools, id: \.self) { item in
                        Button {
                            BentoHaptics.perform(.segmentTick)
                            withBentoAnimation(.state) {
                                tool = item
                                if item != .select { selectedID = nil }
                            }
                        } label: {
                            Image(systemName: Self.symbol(item))
                                .font(.system(size: 19, weight: .medium))
                                .frame(width: 48, height: 48)
                                .foregroundStyle(tool == item ? BentoColor.black : BentoColor.white)
                                .background(tool == item ? BentoColor.white : BentoColor.white.opacity(0.08),
                                            in: BentoShape.rounded(BentoRadius.md))
                        }
                        .buttonStyle(BentoPressStyle(scale: 0.92))
                        .accessibilityLabel(Text(Self.label(item)))
                        .accessibilityAddTraits(tool == item ? .isSelected : [])
                    }
                }
                .padding(.horizontal, BentoSpacing.s4)
            }
        }
        .padding(.vertical, BentoSpacing.s3)
        .background(BentoColor.black)
    }

    @ViewBuilder
    private var options: some View {
        if tool == .crop {
            HStack(spacing: BentoSpacing.s2) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: BentoSpacing.s2) {
                        ForEach(EditorAspect.allCases, id: \.self) { item in
                            chip(Self.aspectLabel(item), active: aspect == item) { setAspect(item) }
                        }
                        chip("Restablecer", active: false) {
                            if let present = history?.present {
                                aspect = .free
                                commit({ var next = present; next.crop = present.cropFor(nil); return next }())
                            }
                        }
                    }
                }
                iconButton("rotate.left", "Girar a la izquierda") { turn(-1) }
                iconButton("rotate.right", "Girar a la derecha") { turn(1) }
                iconButton("arrow.left.and.right.righttriangle.left.righttriangle.right", "Voltear") {
                    if let present = history?.present { commit(present.flip()) }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
        } else if tool == .select {
            if let id = selectedID, let layer = history?.present.layers.first(where: { $0.id == id }) {
                HStack(spacing: BentoSpacing.s3) {
                    colorRow { index in
                        if let present = history?.present {
                            commit(present.replacing(layer.restyled(color: editorColors[index])))
                        }
                    }
                    Button(role: .destructive) {
                        if let present = history?.present {
                            commit(present.removing(id))
                            selectedID = nil
                        }
                    } label: {
                        Label("Quitar", systemImage: "trash").labelStyle(.iconOnly).frame(width: 44, height: 44)
                    }
                    .accessibilityLabel(Text("Quitar"))
                }
                .padding(.horizontal, BentoSpacing.s4)
            } else {
                Text("Seleccionar y mover").bentoFont(.label).foregroundStyle(BentoColor.white.opacity(0.7))
            }
        } else if tool == .redact {
            HStack(spacing: BentoSpacing.s2) {
                chip("Bloque", active: redact == .solid) { redact = .solid }
                chip("Pixelar", active: redact == .pixelate) { redact = .pixelate }
            }
        } else {
            HStack(spacing: BentoSpacing.s3) {
                colorRow { colorIndex = $0 }
                Divider().frame(height: 24).overlay(BentoColor.white.opacity(0.3))
                ForEach(0..<3, id: \.self) { index in
                    Button { size = index } label: {
                        Circle()
                            .fill(BentoColor.white)
                            .frame(width: CGFloat(6 + index * 5), height: CGFloat(6 + index * 5))
                            .frame(width: 36, height: 36)
                            .background(size == index ? BentoColor.white.opacity(0.2) : .clear, in: Circle())
                    }
                    .accessibilityLabel(Text(Self.sizeLabel(index)))
                    .accessibilityAddTraits(size == index ? .isSelected : [])
                }
                if tool == .rect || tool == .ellipse {
                    chip("Relleno", active: filled) { filled.toggle() }
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
        }
    }

    private func colorRow(_ pick: @escaping (Int) -> Void) -> some View {
        HStack(spacing: 6) {
            ForEach(editorColors.indices, id: \.self) { index in
                Button { pick(index) } label: {
                    Circle()
                        .fill(Color(uiColor: EditorRender.color(editorColors[index])))
                        .frame(width: 24, height: 24)
                        .overlay { Circle().strokeBorder(BentoColor.white.opacity(0.5), lineWidth: 1) }
                        .padding(3)
                        .overlay {
                            if colorIndex == index { Circle().strokeBorder(BentoColor.white, lineWidth: 2) }
                        }
                }
                .accessibilityLabel(Text(Self.colorLabel(index)))
                .accessibilityAddTraits(colorIndex == index ? .isSelected : [])
            }
        }
    }

    private func chip(_ title: LocalizedStringKey, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .bentoFont(.labelStrong)
                .padding(.horizontal, 14)
                .frame(height: 36)
                .foregroundStyle(active ? BentoColor.black : BentoColor.white)
                .background(active ? BentoColor.white : BentoColor.white.opacity(0.1), in: Capsule())
        }
        .buttonStyle(BentoPressStyle())
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private func iconButton(_ symbol: String, _ label: LocalizedStringKey, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 18, weight: .medium))
                .foregroundStyle(BentoColor.white)
                .frame(width: 44, height: 44)
        }
        .buttonStyle(BentoPressStyle(scale: 0.9))
        .accessibilityLabel(Text(label))
    }

    private func setAspect(_ next: EditorAspect) {
        aspect = next
        guard let present = history?.present else { return }
        var doc = present
        doc.crop = present.cropFor(present.aspectValue(next))
        commit(doc)
    }

    private func turn(_ direction: Int) {
        guard let present = history?.present else { return }
        BentoHaptics.perform(.segmentTick)
        withBentoAnimation(.settle) { commit(present.rotate(direction)) }
    }

    // MARK: Labels

    private static func symbol(_ tool: EditorTool) -> String {
        switch tool {
        case .select: "cursorarrow"
        case .crop: "crop.rotate"
        case .arrow: "arrow.up.right"
        case .line: "line.diagonal"
        case .rect: "rectangle"
        case .ellipse: "circle"
        case .pen: "scribble"
        case .highlighter: "highlighter"
        case .text: "textformat"
        case .marker: "1.circle"
        case .redact: "eye.slash"
        }
    }

    private static func label(_ tool: EditorTool) -> LocalizedStringKey {
        switch tool {
        case .select: "Seleccionar y mover"
        case .crop: "Recortar y girar"
        case .arrow: "Flecha"
        case .line: "Línea"
        case .rect: "Rectángulo"
        case .ellipse: "Elipse"
        case .pen: "Trazo libre"
        case .highlighter: "Resaltador"
        case .text: "Texto"
        case .marker: "Número"
        case .redact: "Tapar"
        }
    }

    private static func aspectLabel(_ aspect: EditorAspect) -> LocalizedStringKey {
        switch aspect {
        case .free: "Libre"
        case .original: "Original"
        case .square: "Cuadrado"
        case .fourThree: "4:3"
        case .sixteenNine: "16:9"
        }
    }

    private static func colorLabel(_ index: Int) -> LocalizedStringKey {
        ["Rojo", "Naranja", "Amarillo", "Verde", "Azul", "Blanco", "Negro"][index]
    }

    private static func sizeLabel(_ index: Int) -> LocalizedStringKey {
        ["Fino", "Medio", "Grueso"][index]
    }

    // MARK: Loading and saving

    private func load() async {
        failed = false
        let binary = services.binary
        let id = asset.id
        var data = try? await binary.originalBytes(id)
        var image = data.flatMap { EditorRender.decode($0) }
        if image == nil {
            data = try? await binary.previewBytes(id)
            image = data.flatMap { EditorRender.decode($0) }
        }
        guard let image else {
            failed = true
            return
        }
        let turns = MediaRotation.degrees(asset) / 90
        initialTurns = turns
        source = image
        history = EditorHistory(EditorDoc.start(EditorSize(width: image.width, height: image.height), turns: turns))
    }

    private func save() async {
        guard let source, let present = history?.present else { return }
        saving = true
        defer { saving = false }
        let mime = editorOutputMime(asset.mimeType)
        let name = editorFilename(asset.filename, suffix: String(localized: "editada"), mime: mime)
        guard let data = EditorRender.export(source, present, mime: mime) else {
            saveFailed = true
            return
        }
        do {
            _ = try await services.binary.uploadEditedCopy(originalID: asset.id, fileName: name, mimeType: mime,
                                                           data: data)
            services.invalidations.invalidate(.timeline, .search)
            BentoHaptics.perform(.confirm)
            onClose(true)
        } catch {
            saveFailed = true
        }
    }
}

#Preview("Editor model") {
    let doc = EditorDoc.start(EditorSize(width: 4000, height: 3000), turns: 1)
    return Text(verbatim: "\(doc.working.width)×\(doc.working.height) · \(editorFilename("IMG_0042.HEIC", suffix: "editada", mime: "image/jpeg"))")
        .padding()
}
