import Foundation
import StoreKit
import SwiftRs
import Tauri
import UIKit
import WebKit

struct ShareArgs: Decodable {
  let paths: [String]
}

struct ReadTextArgs: Decodable {
  let path: String
}

struct SuggestDescriptionArgs: Decodable {
  let text: String
}

struct ProtectDataDirArgs: Decodable {
  let path: String
}

struct ReadTextResult: Encodable {
  let pieces: [TextPiece]
}

struct SuggestDescriptionResult: Encodable {
  let description: String?
}

class SharePlugin: Plugin {
  private var keyboardObserver: NSObjectProtocol?
  private var keyboardShownObserver: NSObjectProtocol?
  private var keyboardVisible = false

  override public func load(webview: WKWebView) {
    // CSS handles all safe-area insets via `viewport-fit=cover` and `env(safe-area-inset-*)`.
    // Disabling UIKit's automatic scroll-view insets synchronously before initial layout keeps
    // `window.innerHeight` equal to the full WebView height instead of subtracting safe areas.
    let configure = { [weak self, weak webview] in
      guard let self, let webview else { return }
      webview.scrollView.contentInsetAdjustmentBehavior = .never
      webview.setNeedsLayout()
      webview.layoutIfNeeded()
      if let existing = self.keyboardObserver {
        NotificationCenter.default.removeObserver(existing)
      }
      self.keyboardObserver = NotificationCenter.default.addObserver(
        forName: UIResponder.keyboardDidHideNotification,
        object: nil,
        queue: .main
      ) { [weak self, weak webview] _ in
        self?.keyboardVisible = false
        webview?.scrollView.setContentOffset(.zero, animated: false)
      }
      if let existing = self.keyboardShownObserver {
        NotificationCenter.default.removeObserver(existing)
      }
      self.keyboardShownObserver = NotificationCenter.default.addObserver(
        forName: UIResponder.keyboardWillShowNotification,
        object: nil,
        queue: .main
      ) { [weak self] _ in
        self?.keyboardVisible = true
      }
    }
    if Thread.isMainThread {
      configure()
    } else {
      DispatchQueue.main.async(execute: configure)
    }
  }

  deinit {
    for observer in [keyboardObserver, keyboardShownObserver].compactMap({ $0 }) {
      NotificationCenter.default.removeObserver(observer)
    }
  }

  private static func isInside(_ url: URL, directory: URL) -> Bool {
    let target = url.standardizedFileURL.resolvingSymlinksInPath().path
    let root = directory.standardizedFileURL.resolvingSymlinksInPath().path
    let prefix = root.hasSuffix("/") ? root : root + "/"
    return target.hasPrefix(prefix)
  }

  private static func isRegularFile(_ url: URL) -> Bool {
    var isDir: ObjCBool = false
    let resolved = url.standardizedFileURL.resolvingSymlinksInPath().path
    return FileManager.default.fileExists(atPath: resolved, isDirectory: &isDir) && !isDir.boolValue
  }

  /// Exclude the app's private data directory from iCloud Backup and apply
  /// `NSFileProtectionCompleteUnlessOpen` so receipts stay on-device and encrypted at rest.
  @objc public func protectDataDir(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ProtectDataDirArgs.self)
    let fm = FileManager.default
    guard let appSupport = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
      invoke.reject("could not locate application support directory")
      return
    }
    var target = URL(fileURLWithPath: args.path).standardizedFileURL.resolvingSymlinksInPath()
    let bundleId = Bundle.main.bundleIdentifier ?? "work.kirjanpito.kuitti"
    let bundleRoot = appSupport
      .appendingPathComponent(bundleId, isDirectory: true)
      .standardizedFileURL
      .resolvingSymlinksInPath()
    let bundleRootPrefix = bundleRoot.path.hasSuffix("/") ? bundleRoot.path : bundleRoot.path + "/"
    guard target.path == bundleRoot.path || target.path.hasPrefix(bundleRootPrefix) else {
      invoke.reject("invalid data directory path")
      return
    }
    do {
      var values = URLResourceValues()
      values.isExcludedFromBackup = true
      try target.setResourceValues(values)
      try fm.setAttributes([.protectionKey: FileProtectionType.completeUnlessOpen], ofItemAtPath: target.path)
      if let enumerator = fm.enumerator(at: target, includingPropertiesForKeys: nil) {
        for case var item as URL in enumerator {
          try item.setResourceValues(values)
          try fm.setAttributes([.protectionKey: FileProtectionType.completeUnlessOpen], ofItemAtPath: item.path)
        }
      }
      invoke.resolve([:])
    } catch {
      invoke.reject(error.localizedDescription)
    }
  }

  @objc public func readText(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ReadTextArgs.self)
    let fm = FileManager.default
    guard let appSupport = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
      invoke.reject("could not locate application support directory")
      return
    }
    let bundleId = Bundle.main.bundleIdentifier ?? "work.kirjanpito.kuitti"
    let draftRoot = appSupport
      .appendingPathComponent(bundleId, isDirectory: true)
      .appendingPathComponent("draft", isDirectory: true)
    let resolved = URL(fileURLWithPath: args.path).standardizedFileURL.resolvingSymlinksInPath()
    guard Self.isInside(resolved, directory: draftRoot),
          Self.isRegularFile(resolved) else {
      invoke.reject("invalid draft receipt path")
      return
    }
    DispatchQueue.global(qos: .userInitiated).async {
      do {
        let pieces = try kirjaReadText(at: resolved)
        invoke.resolve(ReadTextResult(pieces: pieces))
      } catch {
        invoke.reject(error.localizedDescription)
      }
    }
  }

  @objc public func suggestDescription(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(SuggestDescriptionArgs.self)
    let bounded = String(args.text.prefix(4000))
    Task.detached(priority: .userInitiated) {
      let description = await kirjaSuggestDescription(from: bounded)
      invoke.resolve(SuggestDescriptionResult(description: description))
    }
  }

  @objc public func share(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ShareArgs.self)
    guard !args.paths.isEmpty else {
      invoke.reject("no files to share")
      return
    }
    let fm = FileManager.default
    guard let caches = fm.urls(for: .cachesDirectory, in: .userDomainMask).first else {
      invoke.reject("could not locate caches directory")
      return
    }
    let bundleId = Bundle.main.bundleIdentifier ?? "work.kirjanpito.kuitti"
    let shareRoot = caches
      .appendingPathComponent(bundleId, isDirectory: true)
      .appendingPathComponent("share", isDirectory: true)
    var urls: [URL] = []
    for rawPath in args.paths {
      let resolved = URL(fileURLWithPath: rawPath).standardizedFileURL.resolvingSymlinksInPath()
      guard Self.isInside(resolved, directory: shareRoot),
            resolved.pathExtension == "kuitti",
            Self.isRegularFile(resolved) else {
        invoke.reject("invalid share path")
        return
      }
      urls.append(resolved)
    }
    DispatchQueue.main.async {
      guard let controller = self.manager.viewController else {
        invoke.reject("no view to show the share sheet in")
        return
      }
      guard controller.presentedViewController == nil else {
        invoke.reject("another modal is already presented")
        return
      }
      let sheet = UIActivityViewController(activityItems: urls, applicationActivities: nil)
      sheet.completionWithItemsHandler = { activity, completed, _, error in
        // Closing one activity (such as a cancelled mail) keeps the sheet open, and the
        // handler is called again when the sheet itself closes.
        if !completed && error == nil && activity != nil && sheet.presentingViewController != nil {
          return
        }
        sheet.completionWithItemsHandler = nil
        if let error = error {
          invoke.reject(error.localizedDescription)
        } else {
          invoke.resolve(["completed": completed])
        }
      }
      // iPad shows the sheet as a popover, which crashes without an anchor.
      if let popover = sheet.popoverPresentationController {
        popover.sourceView = controller.view
        popover.sourceRect = CGRect(
          x: controller.view.bounds.midX, y: controller.view.bounds.maxY - 80, width: 0, height: 0)
      }
      controller.present(sheet, animated: true)
    }
  }

  /// Ask iOS to show its rating dialog. Resolves whether it was asked. iOS decides whether the
  /// dialog appears and does not tell.
  @objc public func requestReview(_ invoke: Invoke) {
    DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
      // Not over the camera, a file picker or a share sheet opened meanwhile, or while the user
      // is typing.
      guard !self.keyboardVisible,
            let controller = self.manager.viewController,
            controller.presentedViewController == nil,
            let scene = controller.view.window?.windowScene,
            scene.activationState == .foregroundActive else {
        invoke.resolve(["asked": false])
        return
      }
      if #available(iOS 16.0, *) {
        AppStore.requestReview(in: scene)
      } else {
        SKStoreReviewController.requestReview(in: scene)
      }
      invoke.resolve(["asked": true])
    }
  }
}

@_cdecl("init_plugin_kirja_share")
func initPlugin() -> Plugin {
  return SharePlugin()
}
