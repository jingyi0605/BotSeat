import Foundation
import Security
import UIKit

/// Hardware-backed 32-byte master key custodian backed by iOS Keychain.
/// Accessible after first unlock on this device only; never synchronized to iCloud.
final class KeychainBridge {
  private static let service = "dev.botseat.mobile.master-key"
  private static let account = "master_key_v1"

  func getOrCreateMasterKey() throws -> Data {
    if let existing = try readRaw(), existing.count == 32, existing.contains(where: { $0 != 0 }) {
      return existing
    }
    var bytes = [UInt8](repeating: 0, count: 32)
    let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
    guard status == errSecSuccess else {
      throw NSError(domain: "KeychainBridge", code: Int(status), userInfo: [
        NSLocalizedDescriptionKey: "Failed generating 32-byte random master key",
      ])
    }
    let fresh = Data(bytes)
    try writeRaw(fresh)
    return fresh
  }

  func getRawHardwareId() -> String {
    return UIDevice.current.identifierForVendor?.uuidString ?? ""
  }

  private func readRaw() throws -> Data? {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: Self.service,
      kSecAttrAccount as String: Self.account,
      kSecReturnData as String: true,
    ]
    var result: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &result)
    if status == errSecItemNotFound { return nil }
    guard status == errSecSuccess, let data = result as? Data else {
      throw NSError(domain: "KeychainBridge", code: Int(status), userInfo: [
        NSLocalizedDescriptionKey: "Failed reading master key from Keychain",
      ])
    }
    return data
  }

  private func writeRaw(_ data: Data) throws {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: Self.service,
      kSecAttrAccount as String: Self.account,
    ]
    let attrs: [String: Any] = [
      kSecValueData as String: data,
      kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
    ]
    let status = SecItemUpdate(query as CFDictionary, attrs as CFDictionary)
    if status == errSecItemNotFound {
      let addQuery = query.merging(attrs) { _, new in new }
      let addStatus = SecItemAdd(addQuery as CFDictionary, nil)
      guard addStatus == errSecSuccess else {
        throw NSError(domain: "KeychainBridge", code: Int(addStatus), userInfo: [
          NSLocalizedDescriptionKey: "Failed storing master key in Keychain",
        ])
      }
    } else if status != errSecSuccess {
      throw NSError(domain: "KeychainBridge", code: Int(status), userInfo: [
        NSLocalizedDescriptionKey: "Failed updating master key in Keychain",
      ])
    }
  }
}
