import Foundation
import NetworkExtension

/// Ratspeak Core's packet tunnel, where the host runs, as the window sees it. The shell
/// (`ratspeak_shell::ios_host`) calls these class methods by name through the Objective-C runtime, from
/// its own threads; every state change runs on one queue.
@objc(RatspeakTunnelControl)
final class RatspeakTunnelControl: NSObject {
    private static let queue = DispatchQueue(label: "org.ratspeak.core.tunnel-control")
    private static let tunnelBundle =
        Bundle.main.object(forInfoDictionaryKey: "RatspeakTunnelBundle") as? String
    /// How long the token waits for the tunnel; the shell asks before every connect.
    private static let tokenWait: DispatchTimeInterval = .seconds(2)
    /// How long a Decline waits for the tunnel before the action completes anyway.
    private static let actionWait: TimeInterval = 8
    private static var manager: NETunnelProviderManager?
    private static var loaded = false
    private static var loading = false
    /// Run once the configurations are read.
    private static var waiting: [() -> Void] = []
    /// When the configurations were last read and none was the tunnel's (Unix seconds), else 0.
    private static var missingSince: TimeInterval = 0
    private static var watching = false
    /// A Start is saving the configuration; the first time, iOS is asking to add the VPN.
    private static var adding = false
    /// A saved configuration from before Connect On Demand was dropped is being turned off.
    private static var migrating = false
    /// An open that found the VPN up or ending: iOS reports a tunnel it ended so for a few seconds, and
    /// it comes back once iOS says it is down, until then.
    private static var resumeUntil: Date?
    private static let resumeWait: TimeInterval = 20
    /// The VPN's name in Settings.
    private static let vpnName = "Ratspeak Core"

    @objc static func dataRootPath() -> String? { RatspeakShared.dataRoot?.path }

    @objc static func socketPath() -> String? { RatspeakShared.socketPath }

    /// The host's phase; -1 until the tunnel's configuration is read.
    @objc static func hostState() -> Int {
        queue.sync {
            guard loaded else {
                loadManager()
                return -1
            }
            return phase().rawValue
        }
    }

    /// When the window found iOS holding no configuration for the tunnel (Unix seconds), or 0. The shell
    /// then publishes `not_added` for Ratspeak's gate over any older state in the group.
    @objc static func notAddedSince() -> Double {
        queue.sync { loaded && manager == nil && !adding ? missingSince : 0 }
    }

    /// The token this run's host gives Ratspeak Core, asked of the tunnel, which answers only this app;
    /// nil while the tunnel is down or its host does not serve. Waits at most about 2 s, never on the main
    /// thread.
    @objc static func hostToken() -> String? {
        guard !Thread.isMainThread else { return nil }
        let deadline = DispatchTime.now() + tokenWait
        let found = DispatchSemaphore(value: 0)
        let session = Box<NETunnelProviderSession>()
        whenLoaded {
            session.value = connectedSession()
            found.signal()
        }
        guard found.wait(timeout: deadline) == .success, let session = session.value else { return nil }
        let answered = DispatchSemaphore(value: 0)
        let reply = Box<Data>()
        do {
            try session.sendProviderMessage(Data("token".utf8)) { data in
                reply.value = data
                answered.signal()
            }
        } catch {
            return nil
        }
        guard answered.wait(timeout: deadline) == .success, let data = reply.value, data.count == 64
        else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    /// An action on an alert the tunnel posted (`RatspeakAlertHandoff`): the tunnel asks its host, then
    /// `done` runs, also when the tunnel is down or does not answer in time.
    static func alertAction(id: String, action: String, done: @escaping () -> Void) {
        let finish = Once(done)
        whenLoaded {
            guard let session = connectedSession() else { return finish() }
            do {
                try session.sendProviderMessage(Data("alert:\(id):\(action)".utf8)) { _ in finish() }
            } catch {
                return finish()
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + actionWait) { finish() }
        }
    }

    @objc static func hostFailure() -> String? {
        queue.sync {
            switch loaded ? phase() : .starting {
            case .stopped where manager == nil: return "not_added"
            case .failed, .stopped: return RatspeakShared.publishedHost()?.failure
            case .starting, .serving: return nil
            }
        }
    }

    /// Brings the tunnel up; the first time, iOS asks to add the VPN.
    @objc static func start() -> Bool {
        guard RatspeakShared.group != nil, tunnelBundle != nil else { return false }
        queue.async {
            adding = true
            RatspeakShared.clearUserStop()
            configure(enabled: true)
        }
        return true
    }

    /// The app opened: a VPN that is added, enabled and down comes back up unless the person turned it
    /// off (`RatspeakShared.userStopHolds`), also once iOS reports down one it had just ended. Never adds
    /// the VPN, and never takes another VPN's slot.
    @objc static func resume() -> Bool {
        guard RatspeakShared.group != nil, tunnelBundle != nil else { return false }
        whenLoaded { resumeIfDown(opening: true) }
        return true
    }

    /// Takes the tunnel down until the next Start, across a reboot too.
    @objc static func stop() -> Bool {
        guard tunnelBundle != nil else { return false }
        queue.async {
            resumeUntil = nil
            RatspeakShared.noteUserStop(by: .app)
            // Off by the person now, whatever took the slot before.
            if RatspeakShared.publishedHost()?.failure == RatspeakShared.superseded {
                RatspeakShared.publishHost(.stopped, failure: nil)
            }
            configure(enabled: false)
        }
        return true
    }

    /// A running tunnel restarts its host; one that is down comes up.
    @objc static func restart() -> Bool {
        guard tunnelBundle != nil else { return false }
        queue.async {
            if let session = manager?.connection as? NETunnelProviderSession,
               session.status == .connected
            {
                try? session.sendProviderMessage(Data("restart".utf8)) { _ in }
            } else {
                configure(enabled: true)
            }
        }
        return true
    }

    // MARK: On the queue

    private static func resumeIfDown(opening: Bool) {
        guard !adding, let manager, manager.isEnabled, !RatspeakShared.userStopHolds else {
            resumeUntil = nil
            return
        }
        switch manager.connection.status {
        case .disconnected, .invalid:
            resumeUntil = nil
            try? manager.connection.startVPNTunnel(options: ["by": "app" as NSString])
        default:
            if opening { resumeUntil = Date().addingTimeInterval(resumeWait) }
        }
    }

    private static func phase() -> HostPhase {
        if adding { return .starting }
        guard let manager, manager.isEnabled else { return .stopped }
        let published = RatspeakShared.publishedHost()
        switch manager.connection.status {
        case .connected:
            return published?.phase ?? .starting
        case .connecting, .reasserting:
            return .starting
        case .disconnected, .disconnecting, .invalid:
            return published?.phase == .failed ? .failed : .stopped
        @unknown default:
            return .starting
        }
    }

    private static func loadManager() {
        guard !loading else { return }
        loading = true
        watchConfigurations()
        NETunnelProviderManager.loadAllFromPreferences { managers, _ in
            queue.async {
                loading = false
                found(matching(managers))
            }
        }
    }

    /// On the queue: the configurations were read.
    private static func found(_ current: NETunnelProviderManager?) {
        manager = current
        loaded = true
        if let current, current.isOnDemandEnabled || current.onDemandRules != nil { dropOnDemand(current) }
        if current == nil { missingSince = Date().timeIntervalSince1970 }
        let run = waiting
        waiting = []
        run.forEach { $0() }
    }

    /// Runs `work` on the queue once the configurations are read.
    private static func whenLoaded(_ work: @escaping () -> Void) {
        queue.async {
            if loaded { return work() }
            waiting.append(work)
            loadManager()
        }
    }

    /// On the queue.
    private static func connectedSession() -> NETunnelProviderSession? {
        guard let session = manager?.connection as? NETunnelProviderSession, session.status == .connected
        else { return nil }
        return session
    }

    /// A VPN removed or added in Settings changes what the window reports.
    private static func watchConfigurations() {
        guard !watching else { return }
        watching = true
        NotificationCenter.default.addObserver(
            forName: .NEVPNStatusDidChange, object: nil, queue: nil
        ) { _ in
            queue.async {
                guard let until = resumeUntil else { return }
                guard until > Date() else { return resumeUntil = nil }
                resumeIfDown(opening: false)
            }
        }
        NotificationCenter.default.addObserver(
            forName: .NEVPNConfigurationChange, object: nil, queue: nil
        ) { _ in
            queue.async {
                guard loaded, !adding else { return }
                NETunnelProviderManager.loadAllFromPreferences { managers, _ in
                    queue.async { if !adding { found(matching(managers)) } }
                }
            }
        }
    }

    private static func matching(_ managers: [NETunnelProviderManager]?) -> NETunnelProviderManager? {
        managers?.first {
            ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == tunnelBundle
        }
    }

    /// On the queue: Connect On Demand is gone: it relaunched a tunnel the person
    /// had turned off in Settings every few seconds. A configuration saved with it is saved without it,
    /// leaving the tunnel as it is.
    private static func dropOnDemand(_ current: NETunnelProviderManager) {
        guard !migrating else { return }
        migrating = true
        current.isOnDemandEnabled = false
        current.onDemandRules = nil
        current.saveToPreferences { _ in queue.async { migrating = false } }
    }

    private static func configure(enabled: Bool) {
        NETunnelProviderManager.loadAllFromPreferences { managers, _ in
            queue.async {
                let existing = matching(managers)
                guard enabled || existing != nil else {
                    adding = false
                    found(nil)
                    return
                }
                let target = existing ?? NETunnelProviderManager()
                if enabled {
                    let proto = NETunnelProviderProtocol()
                    proto.providerBundleIdentifier = tunnelBundle
                    proto.serverAddress = vpnName
                    target.protocolConfiguration = proto
                    target.localizedDescription = vpnName
                    target.isEnabled = true
                }
                target.isOnDemandEnabled = false
                target.onDemandRules = nil
                target.saveToPreferences { error in
                    queue.async {
                        guard error == nil else {
                            // Refused (the VPN prompt) or not allowed here: the host stays off.
                            adding = false
                            found(existing)
                            return
                        }
                        target.loadFromPreferences { _ in
                            queue.async {
                                adding = false
                                found(target)
                                if enabled, let session = target.connection as? NETunnelProviderSession,
                                   session.status == .connected
                                {
                                    // A client stopped its host; the tunnel stayed up.
                                    try? session.sendProviderMessage(Data("start".utf8)) { _ in }
                                } else if enabled {
                                    try? target.connection.startVPNTunnel(
                                        options: ["by": "app" as NSString])
                                } else {
                                    target.connection.stopVPNTunnel()
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A value handed from a callback to the thread waiting for it.
private final class Box<Value> {
    var value: Value?
}

/// Runs its work once, whichever caller comes first.
private final class Once {
    private let lock = NSLock()
    private var work: (() -> Void)?

    init(_ work: @escaping () -> Void) { self.work = work }

    func callAsFunction() {
        lock.lock()
        let run = work
        work = nil
        lock.unlock()
        run?()
    }
}
