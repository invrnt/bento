import BentoDesign
import SwiftUI

/// Buscar: full screen, opened from the search pill (zooms out of it on iOS 18). Recents stay on this phone; results
/// arrive with the library in stage 4.
struct SearchScreen: View {
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var photos = false
    @State private var videos = false
    @State private var documents = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: BentoSpacing.s1) {
                BentoTextField("Buscar en Bento", text: $query, prompt: "Fotos, archivos, texto en imágenes…",
                               icon: .search, hideLabel: true, submitLabel: .search, autofocus: true)
                    .accessibilityIdentifier("search-field")
                BentoTextAction("Cancelar") { dismiss() }
            }
            .bentoGutters(.leading)
            .padding(.trailing, BentoSpacing.s1)
            .padding(.top, BentoSpacing.s2)

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: BentoSpacing.s2) {
                    BentoFilterChip("Fotos", icon: .image, isOn: $photos)
                    BentoFilterChip("Videos", icon: .video, isOn: $videos)
                    BentoFilterChip("Documentos", icon: .document, isOn: $documents)
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s2)
            }

            ScrollView {
                Group {
                    if query.trimmingCharacters(in: .whitespaces).isEmpty {
                        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                            BentoSectionHeader("Búsquedas recientes").padding(.horizontal, -BentoSpacing.s4 + 4)
                            BentoCallout(message: "Solo se guardan en este teléfono.", icon: .lock)
                        }
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                    } else {
                        BentoEmptyState("Sin resultados para «\(query)»",
                                        message: "La búsqueda llegará con tu biblioteca a esta app.",
                                        icon: .search, compact: true)
                            .transition(.opacity)
                    }
                }
                .bentoGutters()
                .padding(.vertical, BentoSpacing.s3)
                .bentoAnimation(.state, value: query.isEmpty)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .background(BentoColor.tray.ignoresSafeArea())
    }
}
