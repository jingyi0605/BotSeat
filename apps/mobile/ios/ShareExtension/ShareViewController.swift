import UIKit
import UniformTypeIdentifiers

/// Lightweight Share Extension (`dev.botseat.mobile.share`, `design.md` §3.3.3).
/// Streams shared text, URLs, and files into the App Group `PendingShare/`
/// directory without ever launching a Flutter Engine inside the extension,
/// then hands off to the host app via `botseat://app/v1/share`.
final class ShareViewController: UIViewController {
  private static let appGroupId = "group.dev.botseat.mobile"
  private static let maxSharedFileBytes: Int64 = 100 * 1024 * 1024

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
            guard let url = value as? URL else { return }
            if url.isFileURL {
              // Perform streaming disk copy OUTSIDE the lock to avoid blocking concurrent providers.
              if let entry = Self.copyFileStreaming(from: url, into: dir) {
                lock.lock()
                stagedFiles.append(entry)
                lock.unlock()
              }
            } else {
              lock.lock()
              if firstUrl == nil {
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
      // Never put Swift Optional.none (`firstUrl as Any`) into JSONSerialization!
      var manifest: [String: Any] = [
        "text": texts.joined(separator: "\n"),
        "files": stagedFiles,
      ]
      if let url = firstUrl {
        manifest["url"] = url
      }
      if JSONSerialization.isValidJSONObject(manifest),
         let data = try? JSONSerialization.data(withJSONObject: manifest, options: []) {
        let manifestUrl = dir.appendingPathComponent("manifest.json")
        try? data.write(to: manifestUrl, options: .atomic)
      }
      if let handoffUrl = URL(string: "botseat://app/v1/share") {
        self.openHostAppAndComplete(url: handoffUrl)
      } else {
        self.extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
      }
    }
  }

  /// Walk the UIResponder chain to find `UIApplication` and invoke the iOS 18-compatible
  /// 3-argument `openURL:options:completionHandler:` via Objective-C IMP (avoiding
  /// `UIApplication.shared` which is disallowed under `APPLICATION_EXTENSION_API_ONLY`),
  /// completing the extension request ONLY inside the completion handler or a 1.5s
  /// fallback timeout so `manifest.json` remains intact for the host app on next resume.
  private func openHostAppAndComplete(url: URL) {
    var finished = false
    let finishOnce: () -> Void = { [weak self] in
      DispatchQueue.main.async {
        guard !finished else { return }
        finished = true
        self?.extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
      }
    }

    // Timeout fallback: if iOS 18 blocks or stalls the responder-chain open,
    // still dismiss the extension while leaving manifest.json in the App Group.
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
      finishOnce()
    }

    let selector = NSSelectorFromString("openURL:options:completionHandler:")
    var responder: UIResponder? = self
    while let current = responder {
      if current is UIApplication, current.responds(to: selector) {
        let imp = current.method(for: selector)
        typealias OpenURLIMP = @convention(c) (
          AnyObject,
          Selector,
          NSURL,
          NSDictionary,
          (@convention(block) (Bool) -> Void)?
        ) -> Void
        let fn = unsafeBitCast(imp, to: OpenURLIMP.self)
        let completion: @convention(block) (Bool) -> Void = { _ in
          finishOnce()
        }
        fn(current, selector, url as NSURL, NSDictionary(), completion)
        return
      }
      responder = current.next
    }

    // No UIApplication in responder chain: keep manifest.json intact in App Group
    // so the host app picks it up on next foreground resume, then complete.
    finishOnce()
  }

  /// Chunked 64 KiB streaming copy bounded at 100 MiB (stays well under iOS Share Extension memory cap).
  private static func copyFileStreaming(from source: URL, into dir: URL) -> [String: Any]? {
    let accessed = source.startAccessingSecurityScopedResource()
    defer {
      if accessed { source.stopAccessingSecurityScopedResource() }
    }
    let name = source.lastPathComponent.isEmpty ? "shared_item" : source.lastPathComponent
    let dest = dir.appendingPathComponent("\(Int(Date().timeIntervalSince1970 * 1000))_\(name)")
    do {
      if FileManager.default.fileExists(atPath: dest.path) {
        try FileManager.default.removeItem(at: dest)
      }
      FileManager.default.createFile(atPath: dest.path, contents: nil, attributes: nil)
      let inHandle = try FileHandle(forReadingFrom: source)
      defer { try? inHandle.close() }
      let outHandle = try FileHandle(forWritingTo: dest)
      defer { try? outHandle.close() }

      var totalBytes: Int64 = 0
      while true {
        let chunk = try inHandle.read(upToCount: 64 * 1024) ?? Data()
        if chunk.isEmpty { break }
        totalBytes += Int64(chunk.count)
        if totalBytes > maxSharedFileBytes {
          try? outHandle.close()
          try? FileManager.default.removeItem(at: dest)
          return nil
        }
        try outHandle.write(contentsOf: chunk)
      }
      let mime = UTType(filenameExtension: source.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
      return [
        "path": dest.path,
        "name": name,
        "mimeType": mime,
        "byteSize": totalBytes,
      ]
    } catch {
      try? FileManager.default.removeItem(at: dest)
      return nil
    }
  }
}
