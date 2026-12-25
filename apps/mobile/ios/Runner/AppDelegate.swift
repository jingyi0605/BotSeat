import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private let keychainBridge = KeychainBridge()
  private let migrationBridge = LegacyStoreMigrationBridge()
  private let hapticsBridge = HapticsBridge()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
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
