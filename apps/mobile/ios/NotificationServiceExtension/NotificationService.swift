import UserNotifications

/// Lightweight Notification Service Extension (`dev.botseat.mobile.notifications`, `design.md` §3.3.3).
/// Never launches a Flutter Engine; enriches rich BotSeat push payloads within the OS time budget.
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

    let userInfo = request.content.userInfo
    if let botName = userInfo["botName"] as? String, !botName.isEmpty, mutable.title.isEmpty {
      mutable.title = botName
    }
    if let spaceName = userInfo["spaceName"] as? String, !spaceName.isEmpty, mutable.subtitle.isEmpty {
      mutable.subtitle = spaceName
    }
    if let channelId = userInfo["channelId"] as? String, !channelId.isEmpty {
      mutable.threadIdentifier = "botseat-channel-\(channelId)"
    } else if let outcomeId = userInfo["outcomeId"] as? String, !outcomeId.isEmpty {
      mutable.threadIdentifier = "botseat-outcome-\(outcomeId)"
    }

    contentHandler(mutable)
  }

  override func serviceExtensionTimeWillExpire() {
    if let contentHandler, let bestAttemptContent {
      contentHandler(bestAttemptContent)
    }
  }
}
