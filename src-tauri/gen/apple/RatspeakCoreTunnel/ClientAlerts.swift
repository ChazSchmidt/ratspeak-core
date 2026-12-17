import Foundation
import UserNotifications

/// Shows the alerts the host posts for an app that cannot post its own (`ratspeak_host_ios_set_alert_handlers`):
/// Ratspeak's "New message!", its ringing calls and its missed calls, as Ratspeak Core. A ringing call is
/// Time Sensitive and plays the app's ringtone once; the host posts it once and withdraws it when the call
/// stops ringing, putting a missed call's alert in its place, titled with the caller and offering Call back
/// and Message. A withdrawal removes an alert, delivered or pending. Ratspeak Core's app hands a tap,
/// Answer, Decline, Call back and Message back (`RatspeakAlertHandoff`).
enum ClientAlerts {
    private static let queue = DispatchQueue(label: "org.ratspeak.core.alerts")

    /// Before the host starts, so no alert finds the handlers missing.
    static func install() {
        ClientAlertCategory.register()
        ratspeak_host_ios_set_alert_handlers(
            { json in ClientAlerts.received(json, post: true) },
            { json in ClientAlerts.received(json, post: false) })
    }

    /// Called under the host's alert lock: copy the JSON and return.
    private static func received(_ json: UnsafePointer<CChar>?, post: Bool) {
        guard let json else { return }
        let data = Data(bytes: json, count: strlen(json))
        queue.async { post ? show(data) : withdraw(data) }
    }

    private static func show(_ data: Data) {
        guard let alert = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let id = alert["id"] as? String, let text = alert["text"] as? String,
              let tap = alert["tap"] as? String
        else { return }
        let answer = alert["answer"] as? String
        let callBack = alert["call_back"] as? String
        let message = alert["message"] as? String
        var info: [String: Any] = [ClientAlertCategory.alertIdKey: id, ClientAlertCategory.tapKey: tap]
        if let answer { info[ClientAlertCategory.answerKey] = answer }
        if let callBack { info[ClientAlertCategory.callBackKey] = callBack }
        if let message { info[ClientAlertCategory.messageKey] = message }

        let content = UNMutableNotificationContent()
        // A call's hint is its second line under its text; any other alert is titled with its app's name.
        if let hint = alert["hint"] as? String, !hint.isEmpty {
            content.title = text
            content.body = hint
        } else {
            content.title = alert["title"] as? String ?? alert["app_name"] as? String ?? ""
            content.body = text
        }
        content.userInfo = info
        content.threadIdentifier = alert["app"] as? String ?? ""
        switch alert["kind"] as? String {
        case "call":
            content.categoryIdentifier = ClientAlertCategory.forCall(
                answer: answer != nil, decline: alert["decline"] as? Bool ?? false
            ).rawValue
            content.interruptionLevel = .timeSensitive
            content.sound = sound(named: alert["sound"] as? String)
        case "missed":
            content.categoryIdentifier = ClientAlertCategory.forMissed(
                callBack: callBack != nil, message: message != nil
            ).rawValue
            content.sound = .default
        default:
            content.categoryIdentifier = ClientAlertCategory.message.rawValue
            content.sound = .default
        }
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: id, content: content, trigger: nil))
    }

    private static func withdraw(_ data: Data) {
        guard let ids = (try? JSONSerialization.jsonObject(with: data)) as? [String], !ids.isEmpty else { return }
        let center = UNUserNotificationCenter.current()
        center.removeDeliveredNotifications(withIdentifiers: ids)
        center.removePendingNotificationRequests(withIdentifiers: ids)
    }

    /// The app keeps its sounds in the group's `Library/Sounds`, where iOS looks for a named sound; any
    /// other name, or one not there, plays the default.
    static func sound(named name: String?) -> UNNotificationSound {
        guard let name, !name.isEmpty, !name.contains("/"),
              let sounds = RatspeakShared.library?.appendingPathComponent("Sounds", isDirectory: true),
              FileManager.default.fileExists(atPath: sounds.appendingPathComponent(name).path)
        else { return .default }
        return UNNotificationSound(named: UNNotificationSoundName(rawValue: name))
    }
}
