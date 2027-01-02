import BentoData
import BentoDesign
import BentoEngine
import Foundation
import Observation
import SwiftUI

/// A link Bento opens (Android `DeepLinks`, android-runtime.md §9): pairing codes and invitations to a shared space,
/// as `bento://` links or the site's universal links.
enum AppLink: Equatable, Sendable {
    /// `bento://join?v=1&c=<code>`, `https://<site>/join#v=1&c=<code>` (also `/join/`). A bad or unknown code opens
    /// the join screen empty; a code only fills the field, it never joins by itself.
    case join(code: String?)
    /// `bento://invite?v=1&d=<data>`, `https://<site>/invite#v=1&d=<data>` (also `/invite/` and the English page). A
    /// well-formed one is handed over as it came (the engine reads it); anything else opens the invitation screen
    /// without a link. Opening one never asks to join.
    case invite(link: String?)
}

/// Links are untrusted input from any app or page (SEC-05, SEC-10): parsing never throws and oversize links are
/// ignored.
enum AppLinkParser {
    /// Far above a real pairing link (~60 characters).
    static let maxLinkLength = 2_048
    /// An invitation carries keys and names; the engine reads up to 8 KiB.
    static let maxInvitationLength = 8_192
    private static let maxParams = 16
    private static let codePattern = "^[0-9A-Za-z-]{4,64}$"
    private static let invitationPattern = "^[0-9A-Za-z_-]{16,8000}$"
    private static let joinPaths: Set<String> = ["/join", "/join/"]
    private static let invitePaths: Set<String> = ["/invite", "/invite/", "/en/invite", "/en/invite/"]

    static func parse(_ link: String, siteHost: String?) -> AppLink? {
        guard !link.isEmpty, link.count <= maxInvitationLength,
              let components = URLComponents(string: link) else { return nil }
        if let params = params(components, host: "invite", paths: invitePaths, siteHost: siteHost) {
            let valid = params["v"] == "1" && matches(params["d"], invitationPattern)
            return .invite(link: valid ? link : nil)
        }
        guard link.count <= maxLinkLength,
              let params = params(components, host: "join", paths: joinPaths, siteHost: siteHost) else { return nil }
        let code = params["v"] == "1" && matches(params["c"], codePattern) ? params["c"]?.uppercased() : nil
        return .join(code: code)
    }

    /// The parameters of `bento://<host>?…` or `https://<site><path>#…`; nil when the link is neither.
    private static func params(_ components: URLComponents, host: String, paths: Set<String>,
                               siteHost: String?) -> [String: String]? {
        let scheme = components.scheme?.lowercased()
        if scheme == "bento", components.host?.lowercased() == host {
            return parseParams(components.percentEncodedQuery)
        }
        if scheme == "https", let siteHost, let linkHost = components.host,
           linkHost.caseInsensitiveCompare(siteHost) == .orderedSame, paths.contains(components.percentEncodedPath) {
            return parseParams(components.percentEncodedFragment)
        }
        return nil
    }

    /// `a=1&b=2` → map; a parameter whose `%` escape is malformed is dropped.
    static func parseParams(_ raw: String?) -> [String: String] {
        var result: [String: String] = [:]
        for part in (raw ?? "").split(separator: "&").prefix(maxParams) {
            guard let equals = part.firstIndex(of: "="), equals != part.startIndex else { continue }
            let key = String(part[..<equals])
            guard let value = String(part[part.index(after: equals)...]).removingPercentEncoding else { continue }
            if result[key] == nil { result[key] = value }
        }
        return result
    }

    private static func matches(_ value: String?, _ pattern: String) -> Bool {
        guard let value else { return false }
        return value.range(of: pattern, options: .regularExpression) != nil
    }
}

/// One link waiting for the screen that opens it.
struct AppLinkRequest: Identifiable, Equatable {
    let id = UUID()
    let value: String?
}

/// Links that arrived (`.onOpenURL` in `RootView`, cold start included) and wait for the screen that can open them:
/// pairing links for the start router (they work during onboarding too), invitations for the shell (the library must
/// be on screen).
@MainActor
@Observable
final class AppLinks {
    private(set) var join: AppLinkRequest?
    private(set) var invite: AppLinkRequest?
    @ObservationIgnored let siteHost: String?

    init(siteHost: String? = BuildInfo(bundle: .main).siteURL.flatMap { URLComponents(string: $0)?.host }) {
        self.siteHost = siteHost
    }

    /// Keeps `url` for its screen; false when Bento does not open it.
    @discardableResult
    func open(_ url: URL) -> Bool {
        switch AppLinkParser.parse(url.absoluteString, siteHost: siteHost) {
        case let .join(code):
            join = AppLinkRequest(value: code)
            return true
        case let .invite(link):
            invite = AppLinkRequest(value: link)
            return true
        case nil:
            return false
        }
    }

    func takeJoin() -> AppLinkRequest? {
        defer { join = nil }
        return join
    }

    func takeInvite() -> AppLinkRequest? {
        defer { invite = nil }
        return invite
    }
}

// MARK: - Routing

/// Opens pairing links in the join flow (over the library, or in place of the welcome). Applied by `StartRoot`.
private struct AppLinkJoinRouting: ViewModifier {
    let router: StartRouter
    @Environment(AppLinks.self) private var links: AppLinks?

    func body(content: Content) -> some View {
        content.onChange(of: links?.join?.id, initial: true) { _, _ in
            guard let request = links?.takeJoin() else { return }
            router.openJoin(link: request.value)
        }
    }
}

/// Opens invitations in the join sheet of shared spaces; with shared spaces off, a short message instead (Android
/// `MainActivity.openLink`). Applied by the shell, inside its snackbar host.
private struct AppLinkInviteRouting: ViewModifier {
    let links: AppLinks
    let collections: CollectionsServices?
    let snackbar: BentoSnackbarCenter
    @State private var join: SpaceJoinStart?

    func body(content: Content) -> some View {
        content
            .onChange(of: links.invite?.id, initial: true) { _, _ in
                guard let request = links.takeInvite() else { return }
                Task { await open(request) }
            }
            .sheet(item: $join) { start in
                SpaceJoinSheet(start: start).environment(\.collections, collections)
            }
    }

    private func open(_ request: AppLinkRequest) async {
        guard let collections else {
            snackbar.show(String(localized: "Los espacios compartidos todavía no están disponibles"))
            return
        }
        collections.start()
        if collections.spaces.state == .unknown { await collections.spaces.refresh() }
        guard collections.spaces.state != .disabled else {
            snackbar.show(String(localized: "Los espacios compartidos todavía no están disponibles"))
            return
        }
        join = request.value.map { .link($0) } ?? .paste
    }
}

extension View {
    func appLinkJoins(_ router: StartRouter) -> some View {
        modifier(AppLinkJoinRouting(router: router))
    }

    func appLinkInvites(_ links: AppLinks, collections: CollectionsServices?, snackbar: BentoSnackbarCenter)
        -> some View {
        modifier(AppLinkInviteRouting(links: links, collections: collections, snackbar: snackbar))
    }
}
