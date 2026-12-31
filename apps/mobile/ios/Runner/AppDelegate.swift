import AVFoundation
import AuthenticationServices
import Flutter
import UIKit
import UniformTypeIdentifiers
import UserNotifications
import WebKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate, ASWebAuthenticationPresentationContextProviding {
  private let keychainBridge = KeychainBridge()
  private let migrationBridge = LegacyStoreMigrationBridge()
  private let hapticsBridge = HapticsBridge()
  private let composerMediaBridge = ComposerMediaBridge()
  private var apnsDeviceTokenHex: String?
  private var activeAuthSession: ASWebAuthenticationSession?
  private static let appGroupId = "group.dev.botseat.mobile"
  private static let apnsTokenDefaultsKey = "botseat_apns_token_hex"
  private static var pendingDeepLink: String?
  private static weak var pushAndShareChannel: FlutterMethodChannel?

  static func handleIncomingDeepLink(_ url: URL) {
    let raw = url.absoluteString
    guard !raw.isEmpty else { return }
    DispatchQueue.main.async {
      if let channel = pushAndShareChannel {
        // Channel is attached (warm start): deliver directly without leaving
        // pendingDeepLink set so resumed lifecycle does not push a duplicate route.
        pendingDeepLink = nil
        channel.invokeMethod("onDeepLink", arguments: raw)
      } else {
        // Cold start before Flutter engine attaches: queue for consumePendingDeepLink.
        pendingDeepLink = raw
      }
    }
  }

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    apnsDeviceTokenHex = UserDefaults.standard.string(forKey: Self.apnsTokenDefaultsKey)
    if let launchUrl = launchOptions?[.url] as? URL {
      Self.pendingDeepLink = launchUrl.absoluteString
    }
    UNUserNotificationCenter.current().getNotificationSettings { settings in
      if settings.authorizationStatus == .authorized || settings.authorizationStatus == .provisional {
        DispatchQueue.main.async {
          application.registerForRemoteNotifications()
        }
      }
    }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  override func application(
    _ app: UIApplication,
    open url: URL,
    options: [UIApplication.OpenURLOptionsKey: Any] = [:]
  ) -> Bool {
    Self.handleIncomingDeepLink(url)
    return true
  }

  override func application(
    _ application: UIApplication,
    didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data
  ) {
    let hex = deviceToken.map { String(format: "%02x", $0) }.joined()
    apnsDeviceTokenHex = hex
    UserDefaults.standard.set(hex, forKey: Self.apnsTokenDefaultsKey)
    DispatchQueue.main.async {
      Self.pushAndShareChannel?.invokeMethod("onPushToken", arguments: hex)
    }
  }

  /// Notification tap: open the decrypted deep link (`deepLink` userInfo written by the NSE).
  override func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    let info = response.notification.request.content.userInfo
    if let raw = info["deepLink"] as? String, let url = URL(string: raw) {
      Self.handleIncomingDeepLink(url)
    }
    super.userNotificationCenter(center, didReceive: response, withCompletionHandler: completionHandler)
  }

  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    let window = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap { $0.windows }
      .first { $0.isKeyWindow }
    return window ?? ASPresentationAnchor()
  }

  private func openAuthUrl(_ rawUrl: String, result: @escaping FlutterResult) {
    guard let url = URL(string: rawUrl.trimmingCharacters(in: .whitespacesAndNewlines)),
          let scheme = url.scheme?.lowercased(),
          scheme == "https" || (scheme == "http" && ["localhost", "127.0.0.1", "::1"].contains(url.host?.lowercased() ?? ""))
    else {
      result(false)
      return
    }
    DispatchQueue.main.async {
      let session = ASWebAuthenticationSession(
        url: url,
        callbackURLScheme: "botseat"
      ) { [weak self] callbackURL, _ in
        self?.activeAuthSession = nil
        if let callbackURL {
          Self.handleIncomingDeepLink(callbackURL)
        }
      }
      session.presentationContextProvider = self
      session.prefersEphemeralWebBrowserSession = false
      self.activeAuthSession = session
      if session.start() {
        result(true)
      } else {
        self.activeAuthSession = nil
        UIApplication.shared.open(url, options: [:]) { ok in
          result(ok)
        }
      }
    }
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    engineBridge.applicationRegistrar.register(
      HtmlPreviewPlatformViewFactory(messenger: engineBridge.applicationRegistrar.messenger()),
      withId: "com.botseat.mobile/html_preview"
    )
    let hapticsChannel = FlutterMethodChannel(
      name: HapticsBridge.channelName,
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    hapticsChannel.setMethodCallHandler { [weak self] call, result in
      guard let self else {
        result(FlutterError(code: "disposed", message: "AppDelegate released", details: nil))
        return
      }
      self.hapticsBridge.handle(call, result: result)
    }
    let thumbnailChannel = FlutterMethodChannel(
      name: VideoThumbnailBridge.channelName,
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    thumbnailChannel.setMethodCallHandler { call, result in
      VideoThumbnailBridge.handle(call, result: result)
    }
    let composerMediaChannel = FlutterMethodChannel(
      name: ComposerMediaBridge.channelName,
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    composerMediaChannel.setMethodCallHandler { [weak self] call, result in
      guard let self else {
        result(FlutterError(code: "disposed", message: "AppDelegate released", details: nil))
        return
      }
      self.composerMediaBridge.handle(call, result: result)
    }
    let pushAndShareChannel = FlutterMethodChannel(
      name: "com.botseat.mobile/push_and_share",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    Self.pushAndShareChannel = pushAndShareChannel
    pushAndShareChannel.setMethodCallHandler { [weak self] call, result in
      guard let self else {
        result(FlutterError(code: "disposed", message: "AppDelegate released", details: nil))
        return
      }
      switch call.method {
      case "getPushToken":
        result(self.apnsDeviceTokenHex ?? UserDefaults.standard.string(forKey: Self.apnsTokenDefaultsKey))
      case "getPayloadKey":
        // Per-scope payload key shared with the Notification Service Extension (Spec 014.1).
        let args = call.arguments as? [String: Any]
        let scope = (args?["scope"] as? String) ?? ""
        guard !scope.isEmpty else {
          result(FlutterError(code: "invalid_scope", message: "scope required", details: nil))
          return
        }
        do {
          let entry = try PushPayloadKeychain().getOrCreateCurrent(scope: scope)
          result(["version": entry.version, "key": entry.key.base64EncodedString()])
        } catch {
          result(FlutterError(code: "keychain_error", message: error.localizedDescription, details: nil))
        }
      case "requestPushPermission":
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .badge, .sound]) { granted, _ in
          if granted {
            DispatchQueue.main.async {
              UIApplication.shared.registerForRemoteNotifications()
            }
          }
          result(granted)
        }
      case "getPendingSharePayload":
        result(self.readPendingAppGroupShare())
      case "clearPendingSharePayload":
        self.clearPendingAppGroupShare()
        result(true)
      case "consumePendingDeepLink":
        let link = Self.pendingDeepLink
        Self.pendingDeepLink = nil
        result(link)
      case "openAuthUrl":
        let args = call.arguments as? [String: Any]
        let url = (args?["url"] as? String) ?? ""
        self.openAuthUrl(url, result: result)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    let brandingIconChannel = FlutterMethodChannel(
      name: "com.botseat.mobile/branding_icon",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    brandingIconChannel.setMethodCallHandler { call, result in
      switch call.method {
      case "supportsAlternateIcons":
        result(UIApplication.shared.supportsAlternateIcons)
      case "setAlternateIcon":
        guard UIApplication.shared.supportsAlternateIcons else {
          result(false)
          return
        }
        let args = call.arguments as? [String: Any]
        let iconName = args?["iconName"] as? String
        DispatchQueue.main.async {
          UIApplication.shared.setAlternateIconName(iconName) { err in
            result(err == nil)
          }
        }
      case "openWebClipInstallUrl":
        let args = call.arguments as? [String: Any]
        let raw = (args?["url"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard let url = URL(string: raw),
              let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http"
        else {
          result(false)
          return
        }
        DispatchQueue.main.async {
          UIApplication.shared.open(url, options: [:]) { ok in
            result(ok)
          }
        }
      case "updateTaskAppearance", "resetTaskAppearance", "pinEnterpriseShortcut":
        result(true)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    let channel = FlutterMethodChannel(
      name: "com.botseat.mobile/platform_security",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self else {
        result(FlutterError(code: "disposed", message: "AppDelegate released", details: nil))
        return
      }
      switch call.method {
      case "getOrCreateMasterKey":
        do {
          let keyData = try self.keychainBridge.getOrCreateMasterKey()
          result(FlutterStandardTypedData(bytes: keyData))
        } catch {
          result(FlutterError(code: "keychain_error", message: error.localizedDescription, details: nil))
        }
      case "getRawHardwareId":
        result(self.keychainBridge.getRawHardwareId())
      case "getAppSupportDir":
        do {
          var dir = try FileManager.default.url(
            for: .applicationSupportDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: true
          )
          var values = URLResourceValues()
          values.isExcludedFromBackup = true
          try? dir.setResourceValues(values)
          result(dir.path)
        } catch {
          result(FlutterError(code: "app_dir_error", message: error.localizedDescription, details: nil))
        }
      case "exportLegacyIosStores":
        result(self.migrationBridge.exportLegacyIosStoresInMemory())
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  private func readPendingAppGroupShare() -> [String: Any]? {
    guard
      let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: Self.appGroupId)
    else { return nil }
    let manifestUrl = container.appendingPathComponent("PendingShare/manifest.json")
    guard
      let data = try? Data(contentsOf: manifestUrl),
      let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    else { return nil }
    return json
  }

  private func clearPendingAppGroupShare() {
    guard
      let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: Self.appGroupId)
    else { return }
    let dir = container.appendingPathComponent("PendingShare", isDirectory: true)
    try? FileManager.default.removeItem(at: dir)
  }
}

/// Native side of the `com.botseat.mobile/media_thumbnail` channel.
enum VideoThumbnailBridge {
  static let channelName = "com.botseat.mobile/media_thumbnail"

  static func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    guard call.method == "extractVideoFrame" else {
      result(FlutterMethodNotImplemented)
      return
    }
    guard
      let args = call.arguments as? [String: Any],
      let typed = args["bytes"] as? FlutterStandardTypedData,
      !typed.data.isEmpty
    else {
      result(nil)
      return
    }
    let maxDim = CGFloat(min(max((args["maxDim"] as? Int) ?? 480, 64), 1024))
    let rawExt = ((args["ext"] as? String) ?? "mp4").lowercased().filter { $0.isLetter || $0.isNumber }
    let ext = rawExt.isEmpty ? "mp4" : rawExt
    let videoData = typed.data

    DispatchQueue.global(qos: .userInitiated).async {
      let tempUrl = FileManager.default.temporaryDirectory
        .appendingPathComponent("vthumb_\(UUID().uuidString).\(ext)")
      defer { try? FileManager.default.removeItem(at: tempUrl) }
      do {
        try videoData.write(to: tempUrl, options: .atomic)
        let asset = AVURLAsset(url: tempUrl)
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: maxDim, height: maxDim)
        let cgImage = try generator.copyCGImage(at: .zero, actualTime: nil)
        let jpeg = UIImage(cgImage: cgImage).jpegData(compressionQuality: 0.8)
        DispatchQueue.main.async {
          result(jpeg.map { FlutterStandardTypedData(bytes: $0) })
        }
      } catch {
        DispatchQueue.main.async { result(nil) }
      }
    }
  }
}

/// Native side of the `com.botseat.mobile/haptics` channel (design.md §3.2.7).
/// Kept in AppDelegate.swift so no extra Xcode project membership is needed.
final class HapticsBridge {
  static let channelName = "com.botseat.mobile/haptics"

  private let selection = UISelectionFeedbackGenerator()
  private let notification = UINotificationFeedbackGenerator()
  private lazy var impacts: [UIImpactFeedbackGenerator.FeedbackStyle: UIImpactFeedbackGenerator] = [:]

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    guard call.method == "play" else {
      result(FlutterMethodNotImplemented)
      return
    }
    guard
      let args = call.arguments as? [String: Any],
      let effect = args["effect"] as? String
    else {
      result(FlutterError(code: "invalid_effect", message: "Missing haptic effect name", details: nil))
      return
    }
    DispatchQueue.main.async {
      if self.play(effect) {
        result(true)
      } else {
        result(FlutterError(code: "invalid_effect", message: "Unknown haptic effect: \(effect)", details: nil))
      }
    }
  }

  private func impact(_ style: UIImpactFeedbackGenerator.FeedbackStyle) {
    let generator = impacts[style] ?? UIImpactFeedbackGenerator(style: style)
    impacts[style] = generator
    generator.impactOccurred()
  }

  private func play(_ effect: String) -> Bool {
    switch effect {
    case "selection":
      selection.selectionChanged()
    case "drawerSnap":
      impact(.soft)
    case "lightTap":
      impact(.light)
    case "voicePulse":
      impact(.rigid)
    case "mediumImpact":
      impact(.medium)
    case "heavyImpact":
      impact(.heavy)
    case "success":
      notification.notificationOccurred(.success)
    case "warning":
      notification.notificationOccurred(.warning)
    case "error":
      notification.notificationOccurred(.error)
    default:
      return false
    }
    return true
  }
}

/// Sandboxed WKWebView PlatformView for Spec 016 `html-preview` / `html` blocks.
final class HtmlPreviewPlatformViewFactory: NSObject, FlutterPlatformViewFactory {
  private let messenger: FlutterBinaryMessenger

  init(messenger: FlutterBinaryMessenger) {
    self.messenger = messenger
    super.init()
  }

  func createArgsCodec() -> FlutterMessageCodec & NSObjectProtocol {
    FlutterStandardMessageCodec.sharedInstance()
  }

  func create(withFrame frame: CGRect, viewIdentifier viewId: Int64, arguments args: Any?) -> FlutterPlatformView {
    HtmlPreviewPlatformView(frame: frame, viewId: viewId, args: args as? [String: Any] ?? [:], messenger: messenger)
  }
}

final class HtmlPreviewPlatformView: NSObject, FlutterPlatformView, WKScriptMessageHandler, WKNavigationDelegate {
  private let webView: WKWebView
  private let channel: FlutterMethodChannel

  init(frame: CGRect, viewId: Int64, args: [String: Any], messenger: FlutterBinaryMessenger) {
    self.channel = FlutterMethodChannel(name: "com.botseat.mobile/html_preview_\(viewId)", binaryMessenger: messenger)
    let config = WKWebViewConfiguration()
    let userController = WKUserContentController()
    config.userContentController = userController
    config.websiteDataStore = .nonPersistent()
    self.webView = WKWebView(frame: frame, configuration: config)
    super.init()

    userController.add(self, name: "BotSeatPreview")
    webView.navigationDelegate = self
    webView.isOpaque = false
    webView.backgroundColor = .clear
    webView.scrollView.backgroundColor = .clear
    webView.scrollView.isScrollEnabled = false

    let rawHtml = args["html"] as? String ?? ""
    let themeCss = args["themeCss"] as? String ?? ""
    let isDark = args["isDark"] as? Bool ?? false
    webView.loadHTMLString(Self.wrap(rawHtml: rawHtml, themeCss: themeCss, isDark: isDark), baseURL: nil)
  }

  func view() -> UIView { webView }

  func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
    if let h = message.body as? NSNumber {
      channel.invokeMethod("onHeight", arguments: h.doubleValue)
    }
  }

  func webView(
    _ webView: WKWebView,
    decidePolicyFor navigationAction: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    if navigationAction.navigationType == .other {
      decisionHandler(.allow)
    } else {
      decisionHandler(.cancel)
    }
  }

  private static func wrap(rawHtml: String, themeCss: String, isDark: Bool) -> String {
    let scheme = isDark ? "dark" : "light"
    let fallbackFg = isDark ? "#f5f5f5" : "#1c1c1c"
    let head = """
    <meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
    <style>
      :root { \(themeCss) color-scheme: \(scheme); }
      html, body { margin: 0; padding: 10px; background: transparent; color: var(--text-primary, \(fallbackFg)); font-family: -apple-system, sans-serif; font-size: 14px; line-height: 1.5; box-sizing: border-box; }
      *, *::before, *::after { box-sizing: border-box; }
      img, svg, canvas, table { max-width: 100%; }
    </style>
    """
    let script = """
    <script>
      (function(){
        function send(){
          var h = Math.max(document.body ? document.body.scrollHeight : 0, document.documentElement ? document.documentElement.scrollHeight : 0);
          if (h > 0 && window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.BotSeatPreview) {
            window.webkit.messageHandlers.BotSeatPreview.postMessage(h);
          }
        }
        window.addEventListener('load', send);
        if (typeof ResizeObserver !== 'undefined' && document.body) { new ResizeObserver(send).observe(document.body); }
        setTimeout(send, 80);
      })();
    </script>
    """
    let trimmed = rawHtml.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.lowercased().hasPrefix("<!doctype") || trimmed.lowercased().hasPrefix("<html") {
      return "\(head)\(trimmed)\(script)"
    }
    return "<!doctype html><html><head><meta charset=\"utf-8\">\(head)</head><body>\(trimmed)\(script)</body></html>"
  }
}

/// Native side of `com.botseat.mobile/composer_media`: system document picker + 16 kHz mono WAV recorder.
final class ComposerMediaBridge: NSObject, UIDocumentPickerDelegate {
  static let channelName = "com.botseat.mobile/composer_media"

  private var pendingFileResult: FlutterResult?
  private var pendingFileMaxBytes: Int = 25 * 1024 * 1024
  private var recorder: AVAudioRecorder?
  private var recordingUrl: URL?
  private var recordStartedAt: Date?

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    switch call.method {
    case "pickFiles":
      let args = call.arguments as? [String: Any]
      let allowMultiple = (args?["allowMultiple"] as? Bool) ?? true
      let maxBytes = min(max((args?["maxBytes"] as? Int) ?? (25 * 1024 * 1024), 1024), 50 * 1024 * 1024)
      DispatchQueue.main.async {
        self.presentDocumentPicker(allowMultiple: allowMultiple, maxBytes: maxBytes, result: result)
      }
    case "startRecording":
      startRecording(result: result)
    case "getAmplitude":
      guard let rec = recorder, rec.isRecording else {
        result(0.0)
        return
      }
      rec.updateMeters()
      let power = rec.averagePower(forChannel: 0)
      let normalized = max(0.0, min(1.0, Double((power + 50.0) / 50.0)))
      result(normalized)
    case "stopRecording":
      stopRecording(result: result)
    case "cancelRecording":
      cancelRecording()
      result(true)
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func topViewController() -> UIViewController? {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let root = scenes.flatMap(\.windows).first(where: \.isKeyWindow)?.rootViewController
    var current = root
    while let presented = current?.presentedViewController {
      current = presented
    }
    return current
  }

  private func presentDocumentPicker(allowMultiple: Bool, maxBytes: Int, result: @escaping FlutterResult) {
    guard pendingFileResult == nil else {
      result(FlutterError(code: "picker_busy", message: "File picker is already active", details: nil))
      return
    }
    guard let presenter = topViewController() else {
      result(FlutterError(code: "no_presenter", message: "Unable to present document picker", details: nil))
      return
    }
    pendingFileResult = result
    pendingFileMaxBytes = maxBytes
    let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
    picker.allowsMultipleSelection = allowMultiple
    picker.delegate = self
    presenter.present(picker, animated: true)
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    let cb = pendingFileResult
    pendingFileResult = nil
    cb?([])
  }

  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    let cb = pendingFileResult
    pendingFileResult = nil
    let maxBytes = pendingFileMaxBytes
    DispatchQueue.global(qos: .userInitiated).async {
      var out: [[String: Any]] = []
      for url in urls {
        let accessed = url.startAccessingSecurityScopedResource()
        defer { if accessed { url.stopAccessingSecurityScopedResource() } }
        do {
          let data = try Data(contentsOf: url)
          if data.count > maxBytes {
            DispatchQueue.main.async {
              cb?(FlutterError(code: "file_too_large", message: "\(url.lastPathComponent) exceeds size limit", details: nil))
            }
            return
          }
          let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
          out.append([
            "name": url.lastPathComponent,
            "mimeType": mime,
            "byteSize": data.count,
            "bytes": FlutterStandardTypedData(bytes: data),
          ])
        } catch {
          DispatchQueue.main.async {
            cb?(FlutterError(code: "file_read_failed", message: error.localizedDescription, details: nil))
          }
          return
        }
      }
      DispatchQueue.main.async { cb?(out) }
    }
  }

  private func startRecording(result: @escaping FlutterResult) {
    let session = AVAudioSession.sharedInstance()
    session.requestRecordPermission { [weak self] granted in
      DispatchQueue.main.async {
        guard let self else { return }
        guard granted else {
          result(FlutterError(code: "permission_denied", message: "Microphone permission denied", details: nil))
          return
        }
        self.cancelRecording()
        do {
          try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker])
          try session.setActive(true)
          let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("voice_\(UUID().uuidString).wav")
          let settings: [String: Any] = [
            AVFormatIDKey: Int(kAudioFormatLinearPCM),
            AVSampleRateKey: 16_000.0,
            AVNumberOfChannelsKey: 1,
            AVLinearPCMBitDepthKey: 16,
            AVLinearPCMIsBigEndianKey: false,
            AVLinearPCMIsFloatKey: false,
          ]
          let rec = try AVAudioRecorder(url: url, settings: settings)
          rec.isMeteringEnabled = true
          guard rec.record() else {
            result(FlutterError(code: "audio_start_failed", message: "Failed to start audio recording", details: nil))
            return
          }
          self.recorder = rec
          self.recordingUrl = url
          self.recordStartedAt = Date()
          result(true)
        } catch {
          result(FlutterError(code: "audio_init_failed", message: error.localizedDescription, details: nil))
        }
      }
    }
  }

  private func stopRecording(result: @escaping FlutterResult) {
    guard let rec = recorder, let url = recordingUrl else {
      result(FlutterError(code: "not_recording", message: "No active recording session", details: nil))
      return
    }
    let durationMs = Int(max(0, Date().timeIntervalSince(recordStartedAt ?? Date()) * 1000))
    rec.stop()
    recorder = nil
    recordingUrl = nil
    recordStartedAt = nil
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    defer { try? FileManager.default.removeItem(at: url) }
    do {
      let data = try Data(contentsOf: url)
      result([
        "bytes": FlutterStandardTypedData(bytes: data),
        "mimeType": "audio/wav",
        "durationMs": durationMs,
      ])
    } catch {
      result(FlutterError(code: "audio_read_failed", message: error.localizedDescription, details: nil))
    }
  }

  private func cancelRecording() {
    recorder?.stop()
    recorder = nil
    if let url = recordingUrl {
      try? FileManager.default.removeItem(at: url)
      recordingUrl = nil
    }
    recordStartedAt = nil
  }
}
