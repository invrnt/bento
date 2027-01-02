import BentoDesign
import SwiftUI

extension BentoSnackbarCenter {
    /// Placeholder actions of the stage 2 shell say plainly that the feature is not on iPhone yet.
    func showComingSoon() {
        show(String(localized: "Esto llega pronto a la app de iPhone."))
    }
}

/// Fotos: the library grid lands in stage 4; until then the honest empty state with the two ways to start.
struct PhotosScreen: View {
    @Environment(BentoSnackbarCenter.self) private var snackbar

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoPageHeader("Fotos")
                .bentoAppear(order: 0)
            BentoEmptyState("Tus fotos aparecerán aquí",
                            message: "Respalda las fotos de este teléfono o sube algunas para empezar.",
                            icon: .photos) {
                BentoButton("Respaldar fotos del teléfono", icon: .cloudUpload, variant: .primary) {
                    snackbar.showComingSoon()
                }
                BentoButton("Subir fotos", icon: .upload, variant: .ghost) { snackbar.showComingSoon() }
            }
            .bentoAppear(order: 1)
        }
    }
}

/// Archivos: list by default (grid from the view switch), folders first. `+ Nuevo` floats above the tab bar
/// (`AppShell`).
struct FilesScreen: View {
    enum Layout: String, Hashable { case list, grid }

    @Environment(BentoSnackbarCenter.self) private var snackbar
    @AppStorage("bento.files.layout") private var layout: Layout = .list

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoPageHeader("Archivos") {
                BentoSegmentedControl([
                    BentoSegment(Layout.list, title: "Lista", icon: .list),
                    BentoSegment(Layout.grid, title: "Cuadrícula", icon: .grid),
                ], selection: $layout, iconOnly: true, tickHaptic: true)
                .frame(width: 112)
            }
            .bentoAppear(order: 0)
            HStack(spacing: BentoSpacing.s2) {
                BentoChip("Nombre", icon: .sort, trailingIcon: .chevronDown) { snackbar.showComingSoon() }
                BentoChip("Carpetas primero", icon: .folder) { snackbar.showComingSoon() }
            }
            .bentoAppear(order: 1)
            BentoEmptyState("Esta carpeta está vacía", message: "Sube archivos o crea una carpeta con «Nuevo».",
                            icon: .files)
                .bentoAppear(order: 2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 72)
    }
}

/// `+ Nuevo`: the ways to add something to the current folder.
struct NewItemSheet: View {
    let onClose: () -> Void
    @Environment(BentoSnackbarCenter.self) private var snackbar

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BentoSheetHeader("Nuevo", onClose: onClose)
            VStack(spacing: 0) {
                row("Subir archivos", summary: "Desde Archivos o iCloud Drive", icon: .upload)
                BentoRowDivider(inset: 66)
                row("Subir fotos o videos", summary: "Desde tu fototeca", icon: .photos)
                BentoRowDivider(inset: 66)
                row("Escanear documento", summary: "Con la cámara, como PDF", icon: .scan)
                BentoRowDivider(inset: 66)
                row("Nueva carpeta", summary: nil, icon: .newFolder)
            }
            Spacer(minLength: 0)
        }
        .bentoSheetStyle(detents: [.medium])
    }

    private func row(_ title: LocalizedStringKey, summary: LocalizedStringKey?, icon: BentoIcon) -> some View {
        BentoListRow(title, supporting: summary, action: {
            onClose()
            snackbar.showComingSoon()
        }) {
            BentoRowIcon(icon, tint: BentoColor.ink)
        }
    }
}

/// Colecciones: Biblioteca (smart collections) and Álbumes.
struct CollectionsScreen: View {
    @Environment(BentoSnackbarCenter.self) private var snackbar

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s5) {
            BentoPageHeader("Colecciones")
                .bentoAppear(order: 0)
            BentoSection("Biblioteca") {
                ForEach(Array(CollectionKind.allCases.enumerated()), id: \.element) { index, kind in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    NavigationLink(value: AppRoute.collection(kind)) {
                        CollectionRow(kind: kind)
                    }
                    .buttonStyle(CollectionRowStyle())
                }
            }
            .bentoAppear(order: 1)
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSectionHeader("Álbumes", actionTitle: "Nuevo álbum") { snackbar.showComingSoon() }
                    .padding(.horizontal, -BentoSpacing.s4 + 4)
                BentoEmptyState("Aún no tienes álbumes",
                                message: "Agrupa fotos de cualquier fecha en un álbum. Las fotos no se mueven.",
                                icon: .albums, compact: true)
            }
            .bentoAppear(order: 2)
        }
    }
}

/// The smart collections of Colecciones › Biblioteca.
enum CollectionKind: String, CaseIterable, Hashable {
    case favorites, videos, screenshots, documents, telegram, trash

    var title: LocalizedStringKey {
        switch self {
        case .favorites: "Favoritos"
        case .videos: "Videos"
        case .screenshots: "Capturas"
        case .documents: "Documentos"
        case .telegram: "Importado de Telegram"
        case .trash: "Papelera"
        }
    }

    var summary: LocalizedStringKey {
        switch self {
        case .favorites: "Las fotos que marcas con el corazón"
        case .videos: "Todos tus videos"
        case .screenshots: "Capturas de pantalla de tus dispositivos"
        case .documents: "PDF, documentos y hojas de cálculo"
        case .telegram: "Fotos y archivos traídos de tus chats"
        case .trash: "Se vacía sola a los 30 días"
        }
    }

    var icon: BentoIcon {
        switch self {
        case .favorites: .favorites
        case .videos: .videos
        case .screenshots: .screenshots
        case .documents: .documents
        case .telegram: .telegram
        case .trash: .trash
        }
    }

    var emptyTitle: LocalizedStringKey {
        switch self {
        case .favorites: "Aún no tienes favoritos"
        case .videos: "Aún no hay videos"
        case .screenshots: "Aún no hay capturas"
        case .documents: "Aún no hay documentos"
        case .telegram: "Nada importado todavía"
        case .trash: "La Papelera está vacía"
        }
    }

    var emptyMessage: LocalizedStringKey {
        switch self {
        case .favorites: "Toca el corazón en una foto para guardarla aquí."
        case .videos: "Los videos que respaldes o subas aparecerán aquí."
        case .screenshots: "Las capturas de tus dispositivos se reúnen aquí solas."
        case .documents: "Los PDF, documentos y hojas de cálculo aparecerán aquí."
        case .telegram: "Trae fotos y archivos de tus chats de Telegram."
        case .trash: "Lo que elimines se queda aquí 30 días antes de borrarse."
        }
    }
}

private struct CollectionRow: View {
    let kind: CollectionKind

    var body: some View {
        HStack(spacing: 14) {
            BentoRowIcon(kind.icon, tint: kind == .favorites ? BentoColor.shu : BentoColor.inkMuted)
            VStack(alignment: .leading, spacing: 2) {
                Text(kind.title).bentoFont(.body).foregroundStyle(BentoColor.ink)
                Text(kind.summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            BentoSymbol(.chevronRight, size: .dense, weight: .semibold).foregroundStyle(BentoColor.inkSubtle)
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: 72)
        .contentShape(Rectangle())
    }
}

/// Pressed highlight for navigation links shaped like list rows.
private struct CollectionRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(configuration.isPressed ? BentoColor.pressed : .clear)
            .animation(.easeOut(duration: BentoDuration.fast), value: configuration.isPressed)
    }
}

/// A smart collection opened from Colecciones.
struct CollectionDetailScreen: View {
    let kind: CollectionKind

    var body: some View {
        ScrollView {
            BentoEmptyState(kind.emptyTitle, message: kind.emptyMessage, icon: kind.icon)
                .bentoAppear()
                .bentoGutters()
                .padding(.top, BentoSpacing.s4)
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle(kind.title)
        .navigationBarTitleDisplayMode(.large)
    }
}
