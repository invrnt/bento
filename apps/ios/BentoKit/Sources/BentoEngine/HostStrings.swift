import Foundation

/// The host's own user-facing words (notifications, the names of the photo buckets), from the BentoEngine String
/// Catalog (`Resources/Localizable.xcstrings`, Spanish source, English). The engine sends no user strings.
public struct HostStrings: Sendable {
    private let localization: String?

    /// `localization` nil follows the device language; `es`/`en` pick one (tests).
    public init(localization: String? = nil) {
        self.localization = localization
    }

    private var bundle: Bundle {
        guard let localization, let path = Bundle.module.path(forResource: localization, ofType: "lproj"),
              let bundle = Bundle(path: path) else { return .module }
        return bundle
    }

    private var locale: Locale { localization.map(Locale.init(identifier:)) ?? .current }

    func text(_ key: String) -> String {
        bundle.localizedString(forKey: key, value: nil, table: nil)
    }

    /// A string with `%@` arguments.
    func format(_ key: String, _ arguments: String...) -> String {
        String(format: text(key), locale: locale, arguments: arguments.map { $0 as CVarArg })
    }

    /// A plural string (`%lld`): the catalog's plural variations pick the form for `count`.
    func plural(_ key: String, _ count: Int) -> String {
        String(format: text(key), locale: locale, arguments: [count])
    }
}
