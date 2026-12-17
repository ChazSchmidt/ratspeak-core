import UIKit

/// Saves a file through the system's exporter (Save to Files), the only way one leaves this app's window:
/// WKWebView cancels a page's downloads. The shell (`ratspeak_shell::ios_host`) calls `export(path:)` by
/// name through the Objective-C runtime, off the main thread, and waits for the person's answer.
@objc(RatspeakFileExport)
final class RatspeakFileExport: NSObject, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
    /// The exporter on screen; its picker holds its delegate weakly.
    private static var current: RatspeakFileExport?
    /// How long a presentation may take before the exporter counts as not shown.
    private static let showWait: TimeInterval = 2

    private let finish: (Int) -> Void

    private init(_ finish: @escaping (Int) -> Void) {
        self.finish = finish
    }

    /// 1 once the copy is saved, 0 when the person cancels, -1 when no exporter could be shown (another is
    /// open, no window, or called on the main thread). Blocks until then.
    @objc static func export(path: String) -> Int {
        guard !Thread.isMainThread else { return -1 }
        let answered = DispatchSemaphore(value: 0)
        let reply = Reply()
        DispatchQueue.main.async {
            guard current == nil, let presenter = topController() else {
                reply.code = -1
                answered.signal()
                return
            }
            let export = RatspeakFileExport { code in
                reply.code = code
                answered.signal()
            }
            let picker = UIDocumentPickerViewController(
                forExporting: [URL(fileURLWithPath: path)], asCopy: true)
            picker.delegate = export
            picker.presentationController?.delegate = export
            current = export
            presenter.present(picker, animated: true)
            // A presentation UIKit refused never reaches the delegate.
            DispatchQueue.main.asyncAfter(deadline: .now() + showWait) { [weak picker] in
                if picker?.presentingViewController == nil { export.end(-1) }
            }
        }
        answered.wait()
        return reply.code
    }

    /// On the main thread: answers once.
    private func end(_ code: Int) {
        guard Self.current === self else { return }
        Self.current = nil
        finish(code)
    }

    private static func topController() -> UIViewController? {
        let windows = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
        var top = (windows.first(where: \.isKeyWindow) ?? windows.first)?.rootViewController
        while let presented = top?.presentedViewController, !presented.isBeingDismissed { top = presented }
        return top
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        end(urls.isEmpty ? 0 : 1)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        end(0)
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        end(0)
    }
}

/// The answer, handed from the main thread to the one waiting.
private final class Reply {
    var code = -1
}
