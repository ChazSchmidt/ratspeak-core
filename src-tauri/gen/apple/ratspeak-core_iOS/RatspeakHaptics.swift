import UIKit

/// The page's taps and gestures felt (Settings › Vibration): this app has no haptics plugin. The shell
/// (`ratspeak_shell::ios_host`) calls `play(_:)` by name on the main thread.
@objc(RatspeakHaptics)
final class RatspeakHaptics: NSObject {
    /// `light`, `medium`, `heavy`, `success`, `warning`, `error`, or `selection` for anything else.
    @objc static func play(_ kind: String) {
        switch kind {
        case "light": UIImpactFeedbackGenerator(style: .light).impactOccurred()
        case "medium": UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        case "heavy": UIImpactFeedbackGenerator(style: .heavy).impactOccurred()
        case "success": UINotificationFeedbackGenerator().notificationOccurred(.success)
        case "warning": UINotificationFeedbackGenerator().notificationOccurred(.warning)
        case "error": UINotificationFeedbackGenerator().notificationOccurred(.error)
        default: UISelectionFeedbackGenerator().selectionChanged()
        }
    }
}
