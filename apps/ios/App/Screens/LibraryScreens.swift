import BentoDesign
import SwiftUI

extension BentoSnackbarCenter {
    /// Placeholder actions of the stage 2 shell say plainly that the feature is not on iPhone yet.
    func showComingSoon() {
        show(String(localized: "Esto llega pronto a la app de iPhone."))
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
