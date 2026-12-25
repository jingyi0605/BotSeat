import UIKit

/// Lightweight Share Extension shell (`dev.botseat.mobile.share`, `design.md` §3.3.3).
/// Never launches a Flutter Engine; streams shared items via App Group in Stage 5.
final class ShareViewController: UIViewController {
  override func viewDidLoad() {
    super.viewDidLoad()
    extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
  }
}
