import Foundation
import UserNotifications

/// The alerts the tunnel posts for an app that cannot post its own (Ratspeak's new messages, ringing calls
/// and missed calls), as Ratspeak Core. The tunnel posts them (`ClientAlerts`); the app acts on a tap,
/// Answer and Decline (`RatspeakAlertHandoff`). Both register the categories.
enum ClientAlertCategory: String, CaseIterable {
    case message = "message"
    case call = "call"
    /// A call alert with Decline only: Ratspeak's Hide callers registers no Answer.
    case callNoAnswer = "call-noanswer"
    /// In place of a call alert whose call rang out, with Call back and Message.
    case missed = "missed"
    /// A missed call registered without its actions; a tap is its only one, as a message's.
    case missedPlain = "missed-plain"

    static let answerAction = "answer"
    static let declineAction = "decline"
    static let callBackAction = "call_back"
    static let messageAction = "message"
    /// The person tapped or swiped away a message alert: its count starts over (`seen` to the host).
    static let seenAction = "seen"

    /// `userInfo`: the host's alert id, the link a tap opens, and Answer's, Call back's and Message's.
    static let alertIdKey = "alert_id"
    static let tapKey = "tap"
    static let answerKey = "answer"
    static let callBackKey = "call_back"
    static let messageKey = "message"

    /// A call alert's category: Answer and Decline, Decline alone, or neither.
    static func forCall(answer: Bool, decline: Bool) -> ClientAlertCategory {
        guard decline else { return .message }
        return answer ? .call : .callNoAnswer
    }

    /// A missed call's category: Call back and Message when it has both links.
    static func forMissed(callBack: Bool, message: Bool) -> ClientAlertCategory {
        callBack && message ? .missed : .missedPlain
    }

    /// Whether `notification` is one of these alerts.
    static func owns(_ notification: UNNotification) -> Bool {
        let content = notification.request.content
        return ClientAlertCategory(rawValue: content.categoryIdentifier) != nil
            && content.userInfo[alertIdKey] is String
    }

    /// Adds these categories to any the app already has. Answer, Call back and Message open Ratspeak, so
    /// they bring this app forward first; Decline runs in the background, from the lock screen too, and
    /// opens nothing.
    static func register(with center: UNUserNotificationCenter = .current()) {
        let answer = UNNotificationAction(identifier: answerAction, title: "Answer", options: [.foreground])
        let decline = UNNotificationAction(identifier: declineAction, title: "Decline", options: [.destructive])
        let callBackButton = UNNotificationAction(identifier: callBackAction, title: "Call back", options: [.foreground])
        let messageButton = UNNotificationAction(identifier: messageAction, title: "Message", options: [.foreground])
        let ours: Set<UNNotificationCategory> = [
            // A swipe that takes a message alert away reaches the app, so its count starts over.
            UNNotificationCategory(
                identifier: message.rawValue, actions: [], intentIdentifiers: [], options: [.customDismissAction]
            ),
            UNNotificationCategory(identifier: call.rawValue, actions: [answer, decline], intentIdentifiers: []),
            UNNotificationCategory(identifier: callNoAnswer.rawValue, actions: [decline], intentIdentifiers: []),
            UNNotificationCategory(identifier: missed.rawValue, actions: [callBackButton, messageButton], intentIdentifiers: []),
            UNNotificationCategory(identifier: missedPlain.rawValue, actions: [], intentIdentifiers: []),
        ]
        let identifiers = Set(ours.map(\.identifier))
        center.getNotificationCategories { existing in
            center.setNotificationCategories(existing.filter { !identifiers.contains($0.identifier) }.union(ours))
        }
    }
}
