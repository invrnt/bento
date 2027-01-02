import SwiftUI
import UIKit

/// The share extension's principal class (`NSExtensionPrincipalClass`): hosts the SwiftUI sheet and ends the request.
/// It never starts the engine and never opens the app; the app imports the batch the next time it comes to the
/// foreground (`ShareInboxStore.swift`).
final class ShareViewController: UIViewController {
    private var model: ShareExtensionModel?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        let items = (extensionContext?.inputItems ?? []).compactMap { $0 as? NSExtensionItem }
        let model = ShareExtensionModel(items: items)
        model.onFinish = { [weak self] saved in self?.finish(saved: saved) }
        self.model = model

        let host = UIHostingController(rootView: ShareExtensionView(model: model))
        host.view.backgroundColor = .clear
        addChild(host)
        host.view.frame = view.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(host.view)
        host.didMove(toParent: self)

        model.start()
    }

    private func finish(saved: Bool) {
        if saved {
            extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
        } else {
            extensionContext?.cancelRequest(withError: NSError(domain: NSCocoaErrorDomain,
                                                               code: NSUserCancelledError))
        }
    }
}
