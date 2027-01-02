import AVFoundation
import AuthenticationServices
import BackgroundTasks
import EventKit
import Flutter
import Security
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
  private let nativeCalendarBridge = NativeCalendarBridge()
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
    nativeCalendarBridge.registerBackgroundTask()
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
    let nativeCalendarChannel = FlutterMethodChannel(
      name: NativeCalendarBridge.channelName,
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    nativeCalendarBridge.attach(channel: nativeCalendarChannel)
    nativeCalendarChannel.setMethodCallHandler { [weak self] call, result in
      guard let self else {
        result(FlutterError(code: "disposed", message: "AppDelegate released", details: nil))
        return
      }
      self.nativeCalendarBridge.handle(call, result: result)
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

/// Native iOS EventKit bridge powering one-step two-way system calendar sync.
final class NativeCalendarBridge {
  static let channelName = "com.botseat.mobile/native_calendar"
  static let bgTaskId = "dev.botseat.mobile.calendarSync"
  private static let keychainService = "dev.botseat.mobile.calendar-sync"

  private let store = EKEventStore()
  private let queue = DispatchQueue(label: "com.botseat.mobile.native_calendar", qos: .userInitiated)
  private let suppressLock = NSLock()
  private weak var channel: FlutterMethodChannel?
  private var observerToken: NSObjectProtocol?
  private var debounceWorkItem: DispatchWorkItem?
  private var suppressObserverUntil: Date = .distantPast
  private var observingEnabled = false
  private var bgRegistered = false

  func attach(channel: FlutterMethodChannel) {
    self.channel = channel
  }

  func registerBackgroundTask() {
    guard !bgRegistered else { return }
    bgRegistered = true
    BGTaskScheduler.shared.register(forTaskWithIdentifier: Self.bgTaskId, using: nil) { [weak self] task in
      guard let refreshTask = task as? BGAppRefreshTask else {
        task.setTaskCompleted(success: false)
        return
      }
      self?.handleBackgroundRefresh(refreshTask)
    }
  }

  private func handleBackgroundRefresh(_ task: BGAppRefreshTask) {
    var completed = false
    let finish: (Bool) -> Void = { success in
      DispatchQueue.main.async {
        guard !completed else { return }
        completed = true
        task.setTaskCompleted(success: success)
      }
    }
    task.expirationHandler = {
      finish(false)
    }
    DispatchQueue.main.async { [weak self] in
      guard let self, self.observingEnabled, let channel = self.channel else {
        finish(true)
        return
      }
      self.scheduleBackgroundRefresh()
      channel.invokeMethod("onBackgroundSync", arguments: nil) { reply in
        let ok = !(reply is FlutterError) && ((reply as AnyObject?) !== FlutterMethodNotImplemented)
        finish(ok)
      }
    }
  }

  private func scheduleBackgroundRefresh() {
    let request = BGAppRefreshTaskRequest(identifier: Self.bgTaskId)
    request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
    try? BGTaskScheduler.shared.submit(request)
  }

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    switch call.method {
    case "getPermissionStatus":
      result(permissionStatusString())
    case "requestPermission":
      requestPermission(result: result)
    case "ensureCalendar":
      queue.async { [weak self] in
        self?.ensureCalendar(args: args, result: result)
      }
    case "deleteCalendar":
      queue.async { [weak self] in
        self?.deleteCalendar(args: args, result: result)
      }
    case "listEvents":
      queue.async { [weak self] in
        self?.listEvents(args: args, result: result)
      }
    case "upsertEvent":
      queue.async { [weak self] in
        self?.upsertEvent(args: args, result: result)
      }
    case "deleteEvent":
      queue.async { [weak self] in
        self?.deleteEvent(args: args, result: result)
      }
    case "saveSecret":
      queue.async { [weak self] in
        self?.saveSecret(args: args, result: result)
      }
    case "readSecret":
      queue.async { [weak self] in
        self?.readSecret(args: args, result: result)
      }
    case "deleteSecret":
      queue.async { [weak self] in
        self?.deleteSecret(args: args, result: result)
      }
    case "startObserving":
      DispatchQueue.main.async { [weak self] in
        self?.observingEnabled = true
        self?.startObserving()
        self?.scheduleBackgroundRefresh()
        result(true)
      }
    case "stopObserving":
      DispatchQueue.main.async { [weak self] in
        self?.observingEnabled = false
        self?.stopObserving()
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: Self.bgTaskId)
        result(true)
      }
    case "openSystemCalendar":
      DispatchQueue.main.async {
        guard let url = URL(string: "calshow://") else {
          result(false)
          return
        }
        UIApplication.shared.open(url, options: [:]) { ok in
          result(ok)
        }
      }
    case "openAppSettings":
      DispatchQueue.main.async {
        guard let url = URL(string: UIApplication.openSettingsURLString) else {
          result(false)
          return
        }
        UIApplication.shared.open(url, options: [:]) { ok in
          result(ok)
        }
      }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func permissionStatusString() -> String {
    let status = EKEventStore.authorizationStatus(for: .event)
    if #available(iOS 17.0, *) {
      switch status {
      case .fullAccess:
        return "granted"
      case .notDetermined:
        return "notDetermined"
      case .restricted:
        return "restricted"
      case .denied, .writeOnly:
        return "denied"
      @unknown default:
        return "denied"
      }
    } else {
      switch status {
      case .authorized:
        return "granted"
      case .notDetermined:
        return "notDetermined"
      case .restricted:
        return "restricted"
      case .denied:
        return "denied"
      default:
        return "denied"
      }
    }
  }

  private func hasFullAccess() -> Bool {
    permissionStatusString() == "granted"
  }

  private func requestPermission(result: @escaping FlutterResult) {
    if hasFullAccess() {
      queue.async { [weak self] in
        self?.store.refreshSourcesIfNecessary()
        self?.respond(result, true)
      }
      return
    }
    let finish: (Bool) -> Void = { [weak self] granted in
      guard let self else {
        DispatchQueue.main.async { result(granted) }
        return
      }
      if granted {
        // Refresh EKEventStore after first-time authorization so `sources` and
        // `defaultCalendarForNewEvents` are immediately populated.
        self.queue.async {
          self.store.reset()
          self.store.refreshSourcesIfNecessary()
          self.respond(result, true)
        }
      } else {
        self.respond(result, false)
      }
    }
    if #available(iOS 17.0, *) {
      store.requestFullAccessToEvents { granted, _ in
        finish(granted)
      }
    } else {
      store.requestAccess(to: .event) { granted, _ in
        finish(granted)
      }
    }
  }

  private func candidateWritableSources() -> [EKSource] {
    let isWritable: (EKSource) -> Bool = { source in
      switch source.sourceType {
      case .subscribed, .birthdays:
        return false
      default:
        return true
      }
    }
    var ordered: [EKSource] = []
    var seen = Set<String>()
    func appendUnique(_ src: EKSource) {
      guard isWritable(src), seen.insert(src.sourceIdentifier).inserted else { return }
      ordered.append(src)
    }

    if let defaultSource = store.defaultCalendarForNewEvents?.source {
      appendUnique(defaultSource)
    }
    let writable = store.sources.filter(isWritable)
    // Prefer iCloud CalDAV, then other CalDAV, then Local, then remaining writable sources.
    for s in writable where s.sourceType == .calDAV && s.title.localizedCaseInsensitiveContains("icloud") {
      appendUnique(s)
    }
    for s in writable where s.sourceType == .calDAV {
      appendUnique(s)
    }
    for s in writable where s.sourceType == .local {
      appendUnique(s)
    }
    for s in writable {
      appendUnique(s)
    }
    return ordered
  }

  private func ensureCalendar(args: [String: Any], result: @escaping FlutterResult) {
    guard hasFullAccess() else {
      respond(result, FlutterError(code: "permission_denied", message: "Calendar access not granted", details: nil))
      return
    }
    store.refreshSourcesIfNecessary()
    let existingId = (args["calendarId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let title = ((args["title"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 } ?? "BotSeat"
    let colorArgb = (args["colorArgb"] as? NSNumber)?.uint32Value ?? 0xFF0A84FF

    if !existingId.isEmpty, let existing = store.calendar(withIdentifier: existingId), existing.allowsContentModifications {
      if existing.title != title {
        suppressObserverBriefly()
        existing.title = title
        try? store.saveCalendar(existing, commit: true)
      }
      respond(result, [
        "calendarId": existing.calendarIdentifier,
        "title": existing.title,
        "sourceTitle": existing.source?.title ?? "",
      ])
      return
    }

    let candidates = candidateWritableSources()
    guard !candidates.isEmpty else {
      respond(result, FlutterError(code: "no_calendar_source", message: "No writable calendar account found on device", details: nil))
      return
    }

    var lastError: Error?
    for source in candidates {
      let cal = EKCalendar(for: .event, eventStore: store)
      cal.title = title
      cal.source = source
      cal.cgColor = cgColor(fromArgb: colorArgb)

      suppressObserverBriefly()
      do {
        try store.saveCalendar(cal, commit: true)
        respond(result, [
          "calendarId": cal.calendarIdentifier,
          "title": cal.title,
          "sourceTitle": cal.source?.title ?? "",
        ])
        return
      } catch {
        lastError = error
      }
    }
    respond(result, FlutterError(
      code: "create_calendar_failed",
      message: lastError?.localizedDescription ?? "Failed to create calendar on any writable source",
      details: nil
    ))
  }

  private func deleteCalendar(args: [String: Any], result: @escaping FlutterResult) {
    guard hasFullAccess() else {
      respond(result, false)
      return
    }
    let calId = (args["calendarId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !calId.isEmpty, let cal = store.calendar(withIdentifier: calId) else {
      respond(result, true)
      return
    }
    suppressObserverBriefly()
    do {
      try store.removeCalendar(cal, commit: true)
      respond(result, true)
    } catch {
      respond(result, FlutterError(code: "delete_calendar_failed", message: error.localizedDescription, details: nil))
    }
  }

  private func listEvents(args: [String: Any], result: @escaping FlutterResult) {
    guard hasFullAccess() else {
      respond(result, FlutterError(code: "permission_denied", message: "Calendar access not granted", details: nil))
      return
    }
    let calId = (args["calendarId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !calId.isEmpty, let cal = store.calendar(withIdentifier: calId) else {
      respond(result, FlutterError(code: "calendar_not_found", message: "Calendar not found", details: nil))
      return
    }
    let fromMs = (args["fromMs"] as? NSNumber)?.doubleValue ?? (Date().addingTimeInterval(-35 * 86400).timeIntervalSince1970 * 1000)
    let toMs = (args["toMs"] as? NSNumber)?.doubleValue ?? (Date().addingTimeInterval(185 * 86400).timeIntervalSince1970 * 1000)
    let fromDate = Date(timeIntervalSince1970: fromMs / 1000.0)
    let toDate = Date(timeIntervalSince1970: toMs / 1000.0)

    store.refreshSourcesIfNecessary()
    let predicate = store.predicateForEvents(withStart: fromDate, end: toDate, calendars: [cal])
    let events = store.events(matching: predicate)
    let tzCal = Calendar.current

    var seen = Set<String>()
    var out: [[String: Any]] = []
    for ev in events {
      guard let nativeId = ev.eventIdentifier, !nativeId.isEmpty else { continue }
      if !seen.insert(nativeId).inserted { continue }

      var row: [String: Any] = [
        "nativeId": nativeId,
        "title": ev.title ?? "",
        "startMs": Int64((ev.startDate.timeIntervalSince1970 * 1000.0).rounded()),
        "endMs": Int64((ev.endDate.timeIntervalSince1970 * 1000.0).rounded()),
        "allDay": ev.isAllDay,
        "dirty": false,
      ]
      if let notes = ev.notes {
        row["notes"] = notes
      }
      if let location = ev.location {
        row["location"] = location
      }
      if let url = ev.url?.absoluteString {
        row["url"] = url
      }
      if let mod = ev.lastModifiedDate {
        row["lastModifiedMs"] = Int64((mod.timeIntervalSince1970 * 1000.0).rounded())
      }
      if ev.isAllDay {
        let startDay = tzCal.startOfDay(for: ev.startDate)
        let endDay = tzCal.startOfDay(for: max(ev.startDate, ev.endDate))
        let exclusiveEnd = tzCal.date(byAdding: .day, value: 1, to: endDay) ?? startDay.addingTimeInterval(86400)
        row["allDayStartDate"] = formatLocalYmd(startDay, calendar: tzCal)
        row["allDayEndDateExclusive"] = formatLocalYmd(exclusiveEnd, calendar: tzCal)
      }
      out.append(row)
    }
    respond(result, out)
  }

  private func upsertEvent(args: [String: Any], result: @escaping FlutterResult) {
    guard hasFullAccess() else {
      respond(result, FlutterError(code: "permission_denied", message: "Calendar access not granted", details: nil))
      return
    }
    let calId = (args["calendarId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !calId.isEmpty, let cal = store.calendar(withIdentifier: calId) else {
      respond(result, FlutterError(code: "calendar_not_found", message: "Calendar not found", details: nil))
      return
    }
    let nativeId = (args["nativeId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let event: EKEvent
    if !nativeId.isEmpty, let existing = store.event(withIdentifier: nativeId), existing.calendar.calendarIdentifier == calId {
      event = existing
    } else {
      event = EKEvent(eventStore: store)
      event.calendar = cal
    }

    let title = (args["title"] as? String) ?? ""
    let notes = args["notes"] as? String
    let location = args["location"] as? String
    let urlRaw = (args["url"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let allDay = (args["allDay"] as? Bool) ?? false

    event.title = title
    event.notes = (notes?.isEmpty == false) ? notes : nil
    event.location = (location?.isEmpty == false) ? location : nil
    event.url = urlRaw.isEmpty ? nil : URL(string: urlRaw)
    event.isAllDay = allDay

    if allDay,
       let startYmd = args["allDayStartDate"] as? String,
       let startDate = parseLocalYmd(startYmd, calendar: Calendar.current) {
      let tzCal = Calendar.current
      let exclusiveEnd = (args["allDayEndDateExclusive"] as? String).flatMap { parseLocalYmd($0, calendar: tzCal) }
      let inclusiveEnd: Date
      if let exclusiveEnd, let prev = tzCal.date(byAdding: .day, value: -1, to: exclusiveEnd), prev >= startDate {
        inclusiveEnd = prev
      } else {
        inclusiveEnd = startDate
      }
      event.startDate = startDate
      event.endDate = inclusiveEnd
    } else {
      let startMs = (args["startMs"] as? NSNumber)?.doubleValue ?? (Date().timeIntervalSince1970 * 1000)
      let endMs = (args["endMs"] as? NSNumber)?.doubleValue ?? (startMs + 30 * 60 * 1000)
      let startDate = Date(timeIntervalSince1970: startMs / 1000.0)
      let endDate = Date(timeIntervalSince1970: max(endMs, startMs + 60 * 1000) / 1000.0)
      event.startDate = startDate
      event.endDate = endDate
    }

    suppressObserverBriefly()
    do {
      try store.save(event, span: .thisEvent, commit: true)
      var resp: [String: Any] = [
        "nativeId": event.eventIdentifier ?? "",
      ]
      if let mod = event.lastModifiedDate {
        resp["lastModifiedMs"] = Int64((mod.timeIntervalSince1970 * 1000.0).rounded())
      }
      respond(result, resp)
    } catch {
      respond(result, FlutterError(code: "save_event_failed", message: error.localizedDescription, details: nil))
    }
  }

  private func deleteEvent(args: [String: Any], result: @escaping FlutterResult) {
    guard hasFullAccess() else {
      respond(result, false)
      return
    }
    let nativeId = (args["nativeId"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !nativeId.isEmpty, let event = store.event(withIdentifier: nativeId) else {
      respond(result, true)
      return
    }
    suppressObserverBriefly()
    do {
      try store.remove(event, span: .thisEvent, commit: true)
      respond(result, true)
    } catch {
      respond(result, FlutterError(code: "delete_event_failed", message: error.localizedDescription, details: nil))
    }
  }

  private func saveSecret(args: [String: Any], result: @escaping FlutterResult) {
    let key = (args["key"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let value = (args["value"] as? String) ?? ""
    guard !key.isEmpty, let data = value.data(using: .utf8) else {
      respond(result, false)
      return
    }
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: Self.keychainService,
      kSecAttrAccount as String: key,
    ]
    let attrs: [String: Any] = [
      kSecValueData as String: data,
      kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
    ]
    let status = SecItemUpdate(query as CFDictionary, attrs as CFDictionary)
    if status == errSecItemNotFound {
      let addQuery = query.merging(attrs) { _, new in new }
      let addStatus = SecItemAdd(addQuery as CFDictionary, nil)
      respond(result, addStatus == errSecSuccess)
    } else {
      respond(result, status == errSecSuccess)
    }
  }

  private func readSecret(args: [String: Any], result: @escaping FlutterResult) {
    let key = (args["key"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !key.isEmpty else {
      respond(result, nil)
      return
    }
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: Self.keychainService,
      kSecAttrAccount as String: key,
      kSecReturnData as String: true,
    ]
    var item: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &item)
    if status == errSecSuccess, let data = item as? Data, let text = String(data: data, encoding: .utf8) {
      respond(result, text)
    } else {
      respond(result, nil)
    }
  }

  private func deleteSecret(args: [String: Any], result: @escaping FlutterResult) {
    let key = (args["key"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !key.isEmpty else {
      respond(result, true)
      return
    }
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: Self.keychainService,
      kSecAttrAccount as String: key,
    ]
    let status = SecItemDelete(query as CFDictionary)
    respond(result, status == errSecSuccess || status == errSecItemNotFound)
  }

  private func startObserving() {
    guard observerToken == nil else { return }
    // Deliver on `.main` so `observerToken` and `debounceWorkItem` are strictly main-thread confined.
    observerToken = NotificationCenter.default.addObserver(
      forName: .EKEventStoreChanged,
      object: store,
      queue: .main
    ) { [weak self] _ in
      guard let self, self.observingEnabled else { return }
      if self.isObserverSuppressed() {
        return
      }
      self.debounceWorkItem?.cancel()
      let item = DispatchWorkItem { [weak self] in
        guard let self, self.observingEnabled, !self.isObserverSuppressed() else { return }
        self.channel?.invokeMethod("onCalendarChanged", arguments: nil)
      }
      self.debounceWorkItem = item
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.8, execute: item)
    }
  }

  private func stopObserving() {
    debounceWorkItem?.cancel()
    debounceWorkItem = nil
    if let token = observerToken {
      NotificationCenter.default.removeObserver(token)
      observerToken = nil
    }
  }

  private func suppressObserverBriefly() {
    suppressLock.lock()
    suppressObserverUntil = Date().addingTimeInterval(2.0)
    suppressLock.unlock()
  }

  private func isObserverSuppressed() -> Bool {
    suppressLock.lock()
    let suppressed = Date() < suppressObserverUntil
    suppressLock.unlock()
    return suppressed
  }

  private func respond(_ result: @escaping FlutterResult, _ value: Any?) {
    DispatchQueue.main.async {
      result(value)
    }
  }

  private func cgColor(fromArgb argb: UInt32) -> CGColor {
    let a = CGFloat((argb >> 24) & 0xFF) / 255.0
    let r = CGFloat((argb >> 16) & 0xFF) / 255.0
    let g = CGFloat((argb >> 8) & 0xFF) / 255.0
    let b = CGFloat(argb & 0xFF) / 255.0
    return UIColor(red: r, green: g, blue: b, alpha: a).cgColor
  }

  private func formatLocalYmd(_ date: Date, calendar: Calendar) -> String {
    let comps = calendar.dateComponents([.year, .month, .day], from: date)
    return String(format: "%04d-%02d-%02d", comps.year ?? 1970, comps.month ?? 1, comps.day ?? 1)
  }

  private func parseLocalYmd(_ ymd: String, calendar: Calendar) -> Date? {
    let parts = ymd.split(separator: "-")
    guard parts.count == 3,
          let y = Int(parts[0]),
          let m = Int(parts[1]),
          let d = Int(parts[2])
    else { return nil }
    var comps = DateComponents()
    comps.year = y
    comps.month = m
    comps.day = d
    comps.hour = 0
    comps.minute = 0
    comps.second = 0
    return calendar.date(from: comps)
  }
}
