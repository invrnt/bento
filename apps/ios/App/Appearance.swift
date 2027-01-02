import BentoDesign
import SwiftUI
import UIKit

/// UIKit chrome that SwiftUI does not style (navigation bar titles and the back button) in Laca type and color.
@MainActor
enum BentoAppearance {
    static func apply() {
        let ink = UIColor(BentoColor.ink)
        let bar = UINavigationBarAppearance()
        bar.configureWithOpaqueBackground()
        bar.backgroundColor = UIColor(BentoColor.tray)
        bar.shadowColor = .clear
        bar.titleTextAttributes = [
            .font: UIFontMetrics(forTextStyle: .headline).scaledFont(for: BentoFont.uiFont(.sectionTitle)),
            .foregroundColor: ink,
        ]
        let largeTitle = BentoFont.uiFont(.pageTitle, pointSize: 30)
        bar.largeTitleTextAttributes = [
            .font: UIFontMetrics(forTextStyle: .largeTitle).scaledFont(for: largeTitle),
            .foregroundColor: ink,
        ]
        let navigationBar = UINavigationBar.appearance()
        navigationBar.standardAppearance = bar
        navigationBar.compactAppearance = bar
        navigationBar.scrollEdgeAppearance = bar
        navigationBar.tintColor = ink
    }
}
