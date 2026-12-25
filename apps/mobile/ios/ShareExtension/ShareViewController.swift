import UIKit
import UniformTypeIdentifiers

/// Lightweight Share Extension (`dev.botseat.mobile.share`, `design.md` §3.3.3).
/// Streams shared text, URLs, and files into the App Group `PendingShare/`
/// directory without ever launching a Flutter Engine inside the extension.
final class ShareViewController: UIViewController {
  private static let appGroupId = "group.dev.botseat.mobile"

  override func viewDidLoad() {
    super.viewDidLoad()
    stageSharedItemsAndComplete()
  }

  private func stageSharedItemsAndComplete() {
    guard let inputItems = extensionContext?.inputItems as? [NSExtensionItem] else {
      extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
      return
    }
    guard let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: Self.appGroupId) else {
      extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
      return
    }
    let dir = container.appendingPathComponent("PendingShare", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)

    let group = DispatchGroup()
    let lock = NSLock()
    var texts: [String] = []
    var firstUrl: String?
    var stagedFiles: [[String: Any]] = []

    for item in inputItems {
      for provider in item.attachments ?? [] {
        if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
          group.enter()
          provider.loadItem(forTypeIdentifier: UTType.url.identifier, options: nil) { value, _ in
            defer { group.leave() }
            if let url = value as? URL {
              lock.lock()
              if url.isFileURL {
                if let entry = Self.copyFileStreaming(from: url, into: dir) {
                  stagedFiles.append(entry)
                }
              } else if firstUrl == nil {
                firstUrl = url.absoluteString
              }
              lock.unlock()
            }
          }
        } else if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
          group.enter()
          provider.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) { value, _ in
            defer { group.leave() }
            if let text = value as? String, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
              lock.lock()
              texts.append(text)
              lock.unlock()
            }
          }
        } else if provider.hasItemConformingToTypeIdentifier(UTType.item.identifier) {
          group.enter()
          provider.loadFileRepresentation(forTypeIdentifier: UTType.item.identifier) { url, _ in
            defer { group.leave() }
            if let url, let entry = Self.copyFileStreaming(from: url, into: dir) {
              lock.lock()
              stagedFiles.append(entry)
              lock.unlock()
            }
          }
        }
      }
    }

    group.notify(queue: .main) {
      let manifest: [String: Any] = [
        "text": texts.joined(separator: "\n"),
        "url": firstUrl as Any,
        "files": stagedFiles,
      ]
      if let data = try? JSONSerialization.data(withJSONObject: manifest, options: []) {
        let manifestUrl = dir.appendingPathComponent("manifest.json")
        try? data.write(to: manifestUrl, options: .atomic)
      }
      self.extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
    }
  }

  private static func copyFileStreaming(from source: URL, into dir: URL) -> [String: Any]? {
    let name = source.lastPathComponent.isEmpty ? "shared_item" : source.lastPathComponent
    let dest = dir.appendingPathComponent("\(Int(Date().timeIntervalSince1970 * 1000))_\(name)")
    do {
      if FileManager.default.fileExists(atPath: dest.path) {
        try FileManager.default.removeItem(at: dest)
      }
      try FileManager.default.copyItem(at: source, to: dest)
      let attrs = try FileManager.default.attributesOfItem(atPath: dest.path)
      let size = (attrs[.size] as? NSNumber)?.int64Value ?? 0
      return [
        "path": dest.path,
        "name": name,
        "mimeType": "application/octet-stream",
        "byteSize": size,
      ]
    } catch {
      return nil
    }
  }
}
