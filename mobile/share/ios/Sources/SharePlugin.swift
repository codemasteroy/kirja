import SwiftRs
import Tauri
import UIKit

struct ShareArgs: Decodable {
  let paths: [String]
}

struct ReadTextArgs: Decodable {
  let path: String
}

struct ReadTextResult: Encodable {
  let pieces: [TextPiece]
}

class SharePlugin: Plugin {
  @objc public func readText(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ReadTextArgs.self)
    DispatchQueue.global(qos: .userInitiated).async {
      do {
        let pieces = try kirjaReadText(at: URL(fileURLWithPath: args.path))
        invoke.resolve(ReadTextResult(pieces: pieces))
      } catch {
        invoke.reject(error.localizedDescription)
      }
    }
  }

  @objc public func share(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ShareArgs.self)
    let urls = args.paths.map { URL(fileURLWithPath: $0) }
    DispatchQueue.main.async {
      guard let controller = self.manager.viewController else {
        invoke.reject("no view to show the share sheet in")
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
}

@_cdecl("init_plugin_kirja_share")
func initPlugin() -> Plugin {
  return SharePlugin()
}
