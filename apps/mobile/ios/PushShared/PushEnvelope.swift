import CryptoKit
import Foundation
import Security

/// Decrypted push plaintext (`crates/botseat-core/src/push/envelope.rs`).
/// Compiled into both the Runner app and the Notification Service Extension.
struct PushNotificationPayload: Equatable {
  var kind: String
  var title: String
  var body: String
  var channelId: String?
  var messageId: String?
  var threadId: String?
  var outcomeId: String?
  var decisionId: String?

  init?(json: [String: Any]) {
    guard let title = json["title"] as? String, let body = json["body"] as? String else { return nil }
    self.kind = (json["kind"] as? String) ?? "message"
    self.title = title
    self.body = body
    self.channelId = Self.nonEmpty(json["channelId"])
    self.messageId = Self.nonEmpty(json["messageId"])
    self.threadId = Self.nonEmpty(json["threadId"])
    self.outcomeId = Self.nonEmpty(json["outcomeId"])
    self.decisionId = Self.nonEmpty(json["decisionId"])
  }

  private static func nonEmpty(_ value: Any?) -> String? {
    guard let s = value as? String, !s.isEmpty else { return nil }
    return s
  }

  /// `botseat://app/v1/...` link understood by the Flutter `DeepLinkRouter`.
  var deepLink: String? {
    if let channelId { return "botseat://app/v1/chat/\(channelId)" }
    if let decisionId { return "botseat://app/v1/decisions/\(decisionId)" }
    if let outcomeId { return "botseat://app/v1/outcomes/\(outcomeId)" }
    return nil
  }

  var threadIdentifier: String? {
    if let channelId { return "botseat-channel-\(channelId)" }
    if let outcomeId { return "botseat-outcome-\(outcomeId)" }
    if let decisionId { return "botseat-decision-\(decisionId)" }
    return nil
  }

  /// Fields merged into `UNNotificationContent.userInfo` so taps can deep link.
  var userInfoFields: [String: Any] {
    var out: [String: Any] = ["kind": kind]
    if let channelId { out["channelId"] = channelId }
    if let messageId { out["messageId"] = messageId }
    if let threadId { out["threadId"] = threadId }
    if let outcomeId { out["outcomeId"] = outcomeId }
    if let decisionId { out["decisionId"] = decisionId }
    return out
  }
}

enum PushEnvelopeError: Error {
  case malformed
  case keyMissing
}

/// AES-256-GCM envelope open. `enc = base64url_nopad(nonce[12] || ciphertext || tag[16])`,
/// AAD = `botseat-push-v1:<scope>:<keyVersion>`.
enum PushEnvelopeCrypto {
  static func decrypt(key: Data, scope: String, keyVersion: Int, enc: String) throws -> PushNotificationPayload {
    guard key.count == 32, let raw = base64URLDecode(enc), raw.count > 12 + 16 else {
      throw PushEnvelopeError.malformed
    }
    let nonce = try AES.GCM.Nonce(data: raw.prefix(12))
    let tag = raw.suffix(16)
    let cipher = raw.dropFirst(12).dropLast(16)
    let box = try AES.GCM.SealedBox(nonce: nonce, ciphertext: cipher, tag: tag)
    let aad = Data("botseat-push-v1:\(scope):\(keyVersion)".utf8)
    let plain = try AES.GCM.open(box, using: SymmetricKey(data: key), authenticating: aad)
    guard let obj = try JSONSerialization.jsonObject(with: plain) as? [String: Any],
          let payload = PushNotificationPayload(json: obj) else {
      throw PushEnvelopeError.malformed
    }
    return payload
  }

  static func base64URLDecode(_ s: String) -> Data? {
    var b64 = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
    while b64.count % 4 != 0 { b64.append("=") }
    return Data(base64Encoded: b64)
  }
}

/// Per-notificationScope payload keys in the shared keychain access group, readable by the
/// Notification Service Extension after the first unlock.
final class PushPayloadKeychain {
  static let service = "dev.botseat.mobile.push-payload-key"
  private let service: String

  init(service: String = PushPayloadKeychain.service) { self.service = service }

  /// Returns the current `(version, key)` for [scope], creating version 1 when absent.
  func getOrCreateCurrent(scope: String) throws -> (version: Int, key: Data) {
    if let v = currentVersion(scope: scope), let k = key(scope: scope, version: v) { return (v, k) }
    return try rotate(scope: scope)
  }

  func rotate(scope: String) throws -> (version: Int, key: Data) {
    let next = (currentVersion(scope: scope) ?? 0) + 1
    var bytes = [UInt8](repeating: 0, count: 32)
    guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else {
      throw PushEnvelopeError.keyMissing
    }
    let key = Data(bytes)
    try write(account: "\(scope):\(next)", data: key)
    try write(account: "\(scope):current", data: Data(String(next).utf8))
    return (next, key)
  }

  func currentVersion(scope: String) -> Int? {
    guard let d = read(account: "\(scope):current"), let s = String(data: d, encoding: .utf8) else { return nil }
    return Int(s)
  }

  func key(scope: String, version: Int) -> Data? {
    guard let d = read(account: "\(scope):\(version)"), d.count == 32 else { return nil }
    return d
  }

  private func baseQuery(account: String) -> [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
    ]
  }

  private func read(account: String) -> Data? {
    var query = baseQuery(account: account)
    query[kSecReturnData as String] = true
    var result: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess else { return nil }
    return result as? Data
  }

  private func write(account: String, data: Data) throws {
    let attrs: [String: Any] = [
      kSecValueData as String: data,
      kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
    ]
    let status = SecItemUpdate(baseQuery(account: account) as CFDictionary, attrs as CFDictionary)
    if status == errSecItemNotFound {
      let add = baseQuery(account: account).merging(attrs) { _, new in new }
      let addStatus = SecItemAdd(add as CFDictionary, nil)
      guard addStatus == errSecSuccess else { throw NSError(domain: "PushPayloadKeychain", code: Int(addStatus)) }
    } else if status != errSecSuccess {
      throw NSError(domain: "PushPayloadKeychain", code: Int(status))
    }
  }
}
