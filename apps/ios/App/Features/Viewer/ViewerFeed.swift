import BentoAPI
import Foundation

/// What the viewer pages through: a positional timeline (items load as the person swipes toward them) or a fixed
/// list (search results, an album, the cached first screen). Closures over observable stores, so the viewer
/// follows their changes (a photo trashed elsewhere leaves, a month that loads fills its placeholders).
@MainActor
struct ViewerFeed {
    let count: () -> Int
    let item: (Int) -> AssetResponse?
    let ensure: (Int) -> Void
    let position: (String) -> Int?

    static func timeline(_ store: TimelineStore) -> ViewerFeed {
        ViewerFeed(
            count: { store.total },
            item: { store.item(at: $0)?.asset },
            ensure: { store.ensure(position: $0) },
            position: { store.position(of: $0) }
        )
    }

    /// A fixed list, with the overlay's optimistic edits and hidden (trashed) photos applied.
    static func list(_ assets: [AssetResponse], overlay: AssetOverlay) -> ViewerFeed {
        let visible = { assets.filter { !overlay.isHidden($0.id) } }
        return ViewerFeed(
            count: { visible().count },
            item: { index in
                let items = visible()
                return items.indices.contains(index) ? overlay.apply(items[index]) : nil
            },
            ensure: { _ in },
            position: { id in visible().firstIndex { $0.id == id } }
        )
    }
}

/// A request to open the viewer at `startID`.
struct ViewerRequest: Identifiable {
    let id = UUID()
    let startID: String
    let feed: ViewerFeed
    /// Bento decides whether the asset belongs to a shared space (hides actions that only the owner has).
    var allowsEditing = true
}
