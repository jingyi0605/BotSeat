import Foundation
import Security

/// Reads legacy iOS `Library/Application Support/BotSeat/*.json` + sibling `.attachments/`
/// and legacy Keychain services (`dev.botseat.mobile.swift.session` and
/// `dev.botseat.mobile.swift.network-provider`) in memory for one-shot idempotent migration
/// (`design.md` §2.3.6). Never deletes source files or Keychain items.
final class LegacyStoreMigrationBridge {
  private static let sessionService = "dev.botseat.mobile.swift.session"
  private static let networkProviderService = "dev.botseat.mobile.swift.network-provider"

  func exportLegacyIosStoresInMemory() -> [String: Any] {
    let sessionItems = readAllItems(service: Self.sessionService)
    var activePartitionHash: String? = nil
    var sessions: [[String: Any]] = []

    for (account, data) in sessionItems {
      if account == "active-partition" {
        let s = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let s, !s.isEmpty { activePartitionHash = s }
        continue
      }
      if account == "current" || account.hasPrefix("partition:") {
        if let jsonObj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
          var entry: [String: Any] = [
            "accountKey": account,
            "serverUrl": (jsonObj["server"] as? String) ?? (jsonObj["serverUrl"] as? String) ?? "",
            "spaceKind": (jsonObj["spaceKind"] as? String) ?? "personal",
          ]
          if let token = jsonObj["token"] as? String { entry["token"] = token }
          if let userId = (jsonObj["userID"] as? String) ?? (jsonObj["userId"] as? String) {
            entry["userId"] = userId
          }
          if let username = (jsonObj["userName"] as? String)
            ?? (jsonObj["username"] as? String)
            ?? (jsonObj["accountName"] as? String)
          {
            entry["username"] = username
          }
          if let entId = jsonObj["enterpriseId"] as? String { entry["enterpriseId"] = entId }
          if let entName = jsonObj["enterpriseName"] as? String { entry["enterpriseName"] = entName }
          if account.hasPrefix("partition:") {
            entry["partitionHash"] = String(account.dropFirst("partition:".count))
          } else if let ph = jsonObj["partitionHash"] as? String {
            entry["partitionHash"] = ph
          }
          sessions.append(entry)
        }
      }
    }

    let npItems = readAllItems(service: Self.networkProviderService)
    var machineId: String? = nil
    var credentials: [String: String] = [:]
    var consents: [String: String] = [:]

    for (account, data) in npItems {
      guard let value = String(data: data, encoding: .utf8) else { continue }
      if account == "machine-id" {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { machineId = trimmed }
      } else if account.hasPrefix("credential:") {
        credentials[account] = value
      } else if account.hasPrefix("consent:") {
        consents[account] = value
      }
    }

    var diskStores: [[String: Any]] = []
    if let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
      let botseatDir = appSupport.appendingPathComponent("BotSeat", isDirectory: true)
      if let urls = try? FileManager.default.contentsOfDirectory(
        at: botseatDir, includingPropertiesForKeys: nil
      ) {
        for url in urls where url.pathExtension == "json" {
          guard let raw = try? String(contentsOf: url, encoding: .utf8) else { continue }
          let baseName = url.deletingPathExtension().lastPathComponent
          let scopeHint = decodeLegacyBase64Scope(baseName) ?? baseName
          let attDir = url.deletingPathExtension().appendingPathExtension("attachments")
          var storeObj: [String: Any] = [
            "scopeHint": scopeHint,
            "savedStateJson": raw,
          ]
          if FileManager.default.fileExists(atPath: attDir.path) {
            storeObj["attachmentsDir"] = attDir.path
          }
          diskStores.append(storeObj)
        }
      }
    }

    var netProv: [String: Any] = [
      "credentials": credentials,
      "consents": consents,
    ]
    if let machineId { netProv["machineId"] = machineId }

    var payload: [String: Any] = [
      "sessions": sessions,
      "diskStores": diskStores,
      "networkProvider": netProv,
    ]
    if let activePartitionHash { payload["activePartitionHash"] = activePartitionHash }
    return payload
  }

  /// Reverse `Persistence.swift`'s base64 filename encoding (`/` -> `_`, `+` -> `-`, keeping `=`).
  private func decodeLegacyBase64Scope(_ filenameStem: String) -> String? {
    let std = filenameStem
      .replacingOccurrences(of: "_", with: "/")
      .replacingOccurrences(of: "-", with: "+")
    guard let data = Data(base64Encoded: std),
      let decoded = String(data: data, encoding: .utf8)
    else { return nil }
    return decoded
  }

  private func readAllItems(service: String) -> [(String, Data)] {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecReturnAttributes as String: true,
      kSecReturnData as String: true,
      kSecMatchLimit as String: kSecMatchLimitAll,
    ]
    var result: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &result)
    guard status == errSecSuccess, let items = result as? [[String: Any]] else { return [] }
    return items.compactMap { item in
      guard let account = item[kSecAttrAccount as String] as? String,
        let data = item[kSecValueData as String] as? Data
      else { return nil }
      return (account, data)
    }
  }
}
