import Flutter
import Foundation
import Testing
import UIKit

@testable import Runner

struct RunnerTests {
  /// Shared cross-platform envelope vectors (`crates/botseat-core/tests/fixtures`).
  private func loadVectors() throws -> [[String: Any]] {
    var url = URL(fileURLWithPath: #filePath)
    for _ in 0..<5 { url.deleteLastPathComponent() }
    url.appendPathComponent("crates/botseat-core/tests/fixtures/push_envelope_vectors.json")
    let data = try Data(contentsOf: url)
    let root = try JSONSerialization.jsonObject(with: data) as? [String: Any]
    return (root?["vectors"] as? [[String: Any]]) ?? []
  }

  @Test func decryptsSharedEnvelopeVectors() throws {
    let vectors = try loadVectors()
    #expect(!vectors.isEmpty)
    for v in vectors {
      let key = try #require(Data(base64Encoded: v["keyBase64"] as! String))
      let payload = try PushEnvelopeCrypto.decrypt(
        key: key,
        scope: v["scope"] as! String,
        keyVersion: v["keyVersion"] as! Int,
        enc: v["enc"] as! String
      )
      let plain = v["plain"] as! [String: Any]
      #expect(payload.title == plain["title"] as? String)
      #expect(payload.body == plain["body"] as? String)
      #expect(payload.kind == plain["kind"] as? String)
    }
  }

  @Test func wrongScopeFailsAuthentication() throws {
    let v = try #require(try loadVectors().first)
    let key = try #require(Data(base64Encoded: v["keyBase64"] as! String))
    #expect(throws: (any Error).self) {
      try PushEnvelopeCrypto.decrypt(
        key: key, scope: String(repeating: "f", count: 64),
        keyVersion: v["keyVersion"] as! Int, enc: v["enc"] as! String)
    }
  }

  @Test func deepLinksFollowRouter() {
    let n = PushNotificationPayload(json: ["title": "t", "body": "b", "channelId": "c1"])
    #expect(n?.deepLink == "botseat://app/v1/chat/c1")
    #expect(n?.threadIdentifier == "botseat-channel-c1")
  }
}
