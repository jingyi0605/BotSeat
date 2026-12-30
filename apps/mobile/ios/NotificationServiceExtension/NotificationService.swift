import UserNotifications

/// Lightweight Notification Service Extension (`dev.botseat.mobile.notifications`, `design.md` §3.3.3).
/// Never launches a Flutter Engine. Decrypts the `bs` envelope with the per-scope payload key from
/// the shared keychain group and rewrites title/body/thread/userInfo. On any failure (missing key,
/// auth failure, timeout) the original payload is delivered, which carries the localized generic
/// `PUSH_GENERIC_BODY` alert text.
final class NotificationService: UNNotificationServiceExtension {
  private var contentHandler: ((UNNotificationContent) -> Void)?
  private var bestAttemptContent: UNMutableNotificationContent?

  override func didReceive(
    _ request: UNNotificationRequest,
    withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
  ) {
    self.contentHandler = contentHandler
    guard let mutable = request.content.mutableCopy() as? UNMutableNotificationContent else {
      contentHandler(request.content)
      return
    }
    bestAttemptContent = mutable

    if let payload = Self.decrypt(userInfo: request.content.userInfo) {
      mutable.title = payload.title
      mutable.body = payload.body
      if let thread = payload.threadIdentifier { mutable.threadIdentifier = thread }
      var info = request.content.userInfo
      for (k, v) in payload.userInfoFields { info[k] = v }
      if let link = payload.deepLink { info["deepLink"] = link }
      mutable.userInfo = info
    }
    contentHandler(mutable)
  }

  override func serviceExtensionTimeWillExpire() {
    if let contentHandler, let bestAttemptContent {
      contentHandler(bestAttemptContent)
    }
  }

  static func decrypt(userInfo: [AnyHashable: Any], keychain: PushPayloadKeychain = PushPayloadKeychain()) -> PushNotificationPayload? {
    guard let bs = userInfo["bs"] as? [String: Any],
          let scope = bs["sc"] as? String,
          let enc = bs["enc"] as? String else { return nil }
    let kv = (bs["kv"] as? Int) ?? (bs["kv"] as? NSNumber)?.intValue ?? 0
    guard kv >= 1, let key = keychain.key(scope: scope, version: kv) else { return nil }
    return try? PushEnvelopeCrypto.decrypt(key: key, scope: scope, keyVersion: kv, enc: enc)
  }
}
