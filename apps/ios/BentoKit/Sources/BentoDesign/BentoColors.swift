import SwiftUI
import UIKit

/// The Laca colors the app uses so far (light / dark), from `apps/web/src/styles/tokens.css` as converted to sRGB
/// by `apps/android/scripts/generate_tokens.mjs`. Stage 2 replaces this file with a generated one.
public enum BentoColor {
    public static let tray = dynamic(light: 0xF5F2EE, dark: 0x0E0C09)
    public static let surface = dynamic(light: 0xFDFDFB, dark: 0x141210)
    public static let ink = dynamic(light: 0x221D18, dark: 0xF1ECE5)
    public static let inkMuted = dynamic(light: 0x655F59, dark: 0xAFA8A0)
    public static let lacquer = dynamic(light: 0x221D18, dark: 0x0B0906)
    public static let lacquerRaised = dynamic(light: 0x302A24, dark: 0x191511)
    public static let onLacquer = dynamic(light: 0xF1ECE5, dark: 0xF1ECE5)
    public static let onLacquerMuted = dynamic(light: 0xA49D95, dark: 0xA49D95)
    public static let primary = dynamic(light: 0x221D18, dark: 0xF1ECE5)
    public static let onPrimary = dynamic(light: 0xFBFAF7, dark: 0x1A1510)
    public static let accent = dynamic(light: 0x3857D8, dark: 0x4466E0)
    public static let shu = dynamic(light: 0xE94F13, dark: 0xF86F3C)

    static func dynamic(light: UInt32, dark: UInt32) -> Color {
        Color(UIColor { traits in
            UIColor(rgb: traits.userInterfaceStyle == .dark ? dark : light)
        })
    }
}

extension UIColor {
    convenience init(rgb: UInt32, alpha: CGFloat = 1) {
        self.init(
            red: CGFloat((rgb >> 16) & 0xFF) / 255,
            green: CGFloat((rgb >> 8) & 0xFF) / 255,
            blue: CGFloat(rgb & 0xFF) / 255,
            alpha: alpha
        )
    }
}
