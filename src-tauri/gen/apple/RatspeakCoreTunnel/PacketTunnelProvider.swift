import Foundation
import NetworkExtension

/// Ratspeak Core's packet tunnel. It runs the host (`libratspeak_host_ios.a`) that every app on the
/// phone reaches over the App Group's socket, Ratspeak Core's app with the run's token, posts the alerts
/// the host makes for apps that cannot post their own (`ClientAlerts`), and routes only the bridge's
/// prefix, whose packets the host's bridge answers (Your devices). No IPv4, no default route, no DNS.
/// A test build (`RATSPEAK_MEMORY_LOG`) also records its memory and the host's counters every 10 s and on
/// every memory-pressure event, and each call audio summary the host makes (`call`).
final class PacketTunnelProvider: NEPacketTunnelProvider {
    /// The bridge's range (`ratspeak_bridge::addr`): the phone, the route and the stack's own address.
    private static let bridgeAddress = "fdce:b51e:968f::2"
    private static let bridgeRoute = "fdce:b51e:968f::"
    private static let bridgeGateway = "fdce:b51e:968f::1"
    private static let bridgePrefix = 48
    private static let mtu = 1280
    private static let writeBatch = 64
    private static let sampleEvery = 10
    /// Ratspeak's offline host, if it holds the profile, gives it back on this; the host retries the lock meanwhile.
    private static let hostYield = "org.ratspeak.core.host.yield"

    private let queue = DispatchQueue(label: "org.ratspeak.core.tunnel")
    private let memoryLog = MemoryLog()
    private var ticker: DispatchSourceTimer?
    private var pressure: DispatchSourceMemoryPressure?
    private var pendingStart: DispatchWorkItem?
    private var ticks = 0
    private var servingTicks = 0
    private var slowTicks = false
    private var packets = 0
    private var callAudioSeq: UInt64 = 0
    private var published: (Int32, String?)?
    private var stopped = false

    override func startTunnel(
        options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void
    ) {
        // No Connect On Demand: every start is the person's (Settings, Core) or Core's app reopening.
        RatspeakShared.clearUserStop()
        let delay = Restarts.delay()
        memoryLog.record(
            "start", ["by_app": (options?["by"] as? String) == "app", "delay_s": delay])
        RatspeakShared.publishHost(.starting, failure: nil, build: Self.build)
        ClientAlerts.install()
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: Self.bridgeGateway)
        let ipv6 = NEIPv6Settings(addresses: [Self.bridgeAddress], networkPrefixLengths: [128])
        ipv6.includedRoutes = [
            NEIPv6Route(
                destinationAddress: Self.bridgeRoute,
                networkPrefixLength: NSNumber(value: Self.bridgePrefix))
        ]
        settings.ipv6Settings = ipv6
        settings.mtu = NSNumber(value: Self.mtu)
        setTunnelNetworkSettings(settings) { [weak self] error in
            guard let self else { return }
            completionHandler(error)
            if let error {
                self.memoryLog.record("settings_failed", ["error": "\(error)"])
                return
            }
            self.queue.async { self.begin(after: delay) }
        }
    }

    override func stopTunnel(
        with reason: NEProviderStopReason, completionHandler: @escaping () -> Void
    ) {
        memoryLog.record("stop", ["reason": reason.rawValue])
        Restarts.stopped(by: reason)
        if reason == .userInitiated { RatspeakShared.noteUserStop(by: .settings) }
        // Another VPN took the one slot iOS gives; the apps say so, not just "off".
        let superseded = reason == .superceded || reason == .configurationDisabled
        queue.async {
            self.stopped = true
            self.pendingStart?.cancel()
            self.ticker?.cancel()
            self.pressure?.cancel()
            ratspeak_host_ios_bridge_set_wake(nil, nil)
            ratspeak_host_ios_stop()
            if superseded {
                RatspeakShared.publishHost(.stopped, failure: RatspeakShared.superseded, build: Self.build)
                self.memoryLog.record("state", ["state": HostPhase.stopped.rawValue, "failure": RatspeakShared.superseded])
            } else {
                self.publish(force: true)
            }
            completionHandler()
        }
    }

    override func sleep(completionHandler: @escaping () -> Void) {
        memoryLog.record("sleep")
        completionHandler()
    }

    override func wake() {
        memoryLog.record("wake")
    }

    /// From Ratspeak Core's app only (`sendProviderMessage`): start, restart, the run's token, and an
    /// action on a posted alert (`alert:<id>:<action>`).
    override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        let command = String(decoding: messageData, as: UTF8.self)
        if command == "token" {
            // Answered at once and never recorded; empty while no host serves.
            completionHandler?(Self.token())
            return
        }
        if let alert = Self.alertAction(command) {
            // Waits for the host, so off the tunnel's queue.
            DispatchQueue.global(qos: .userInitiated).async {
                let result = ratspeak_host_ios_alert_action(alert.id, alert.action)
                completionHandler?(Data(String(result).utf8))
            }
            return
        }
        queue.async {
            self.memoryLog.record("command", ["command": command])
            switch command {
            case "start":
                if ratspeak_host_ios_state() != RATSPEAK_HOST_SERVING { self.startHost() }
            case "restart":
                ratspeak_host_ios_stop()
                self.startHost()
            default:
                break
            }
            completionHandler?(Data(self.sample().utf8))
        }
    }

    /// This build's version, newest schema and API, as Ratspeak reads them from `host-state.json`.
    private static let build: [String: Any] = {
        var buffer = [CChar](repeating: 0, count: 128)
        let length = ratspeak_host_ios_build(&buffer, buffer.count)
        var build = (length > 0
            ? (try? JSONSerialization.jsonObject(with: Data(bytes: buffer, count: length))) as? [String: Any]
            : nil) ?? [:]
        build["version"] = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        return build
    }()

    private static func token() -> Data {
        var buffer = [CChar](repeating: 0, count: 65)
        let length = ratspeak_host_ios_app_token(&buffer, buffer.count)
        defer { for index in buffer.indices { buffer[index] = 0 } }
        return Data(bytes: buffer, count: length)
    }

    /// `alert:<id>:<action>`; an id never holds a colon.
    static func alertAction(_ command: String) -> (id: String, action: String)? {
        guard command.hasPrefix("alert:") else { return nil }
        let rest = command.dropFirst("alert:".count)
        guard let colon = rest.lastIndex(of: ":") else { return nil }
        let id = String(rest[..<colon])
        let action = String(rest[rest.index(after: colon)...])
        return id.isEmpty || action.isEmpty ? nil : (id, action)
    }

    // MARK: On the queue

    private func begin(after delay: TimeInterval) {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + 1, repeating: 1)
        timer.setEventHandler { [weak self] in self?.tick() }
        timer.resume()
        ticker = timer

        let source = DispatchSource.makeMemoryPressureSource(
            eventMask: [.normal, .warning, .critical], queue: queue)
        source.setEventHandler { [weak self, weak source] in
            guard let self, let event = source?.data else { return }
            let level: Int32 = event.contains(.critical) ? 2 : event.contains(.warning) ? 1 : 0
            ratspeak_host_ios_memory_pressure(level)
            if MemoryLog.enabled { self.memoryLog.record("pressure", self.fields(["level": Int(level)])) }
        }
        source.resume()
        pressure = source

        ratspeak_host_ios_bridge_set_wake(
            Self.bridgeWake, Unmanaged.passUnretained(self).toOpaque())
        readPackets()
        let start = DispatchWorkItem { [weak self] in self?.startHost() }
        pendingStart = start
        queue.asyncAfter(deadline: .now() + delay, execute: start)
    }

    private func startHost() {
        guard !stopped else { return }
        guard let root = RatspeakShared.dataRoot, let socket = RatspeakShared.socketPath else {
            memoryLog.record("host_start", ["error": "no App Group container"])
            RatspeakShared.publishHost(.failed, failure: "storage", build: Self.build)
            return
        }
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDarwinNotifyCenter(), CFNotificationName(Self.hostYield as CFString),
            nil, nil, true)
        let code = ratspeak_host_ios_start(root.path, socket, version)
        memoryLog.record("host_start", ["code": Int(code), "socket_bytes": socket.utf8.count])
        publish(force: false)
    }

    private func tick() {
        ticks += 1
        publish(force: false)
        servingTicks = ratspeak_host_ios_state() == RATSPEAK_HOST_SERVING ? servingTicks + 1 : 0
        if servingTicks == Restarts.healthyAfter { Restarts.healthy() }
        // Healthy, the state rarely changes: a 10 s tick with leeway lets iOS coalesce the
        // wakeups; leaving serving goes back to 1 s. The memory log keeps its 1 s samples.
        let calm = !MemoryLog.enabled && servingTicks >= Restarts.healthyAfter
        if calm != slowTicks {
            slowTicks = calm
            ticker?.schedule(deadline: .now() + (calm ? 10 : 1), repeating: calm ? 10 : 1,
                             leeway: calm ? .seconds(2) : .milliseconds(100))
        }
        if MemoryLog.enabled, ticks % Self.sampleEvery == 0 {
            memoryLog.record("sample", fields())
        }
        if MemoryLog.enabled { recordCallAudio() }
    }

    /// The host's call audio summaries since the last tick, one `call` line each.
    private func recordCallAudio() {
        var buffer = [CChar](repeating: 0, count: 2048)
        for _ in 0..<8 {
            var seq = callAudioSeq
            let length = ratspeak_host_ios_call_audio(callAudioSeq, &seq, &buffer, buffer.count)
            guard seq > callAudioSeq else { return }
            callAudioSeq = seq
            guard length > 0,
                  let summary = try? JSONSerialization.jsonObject(with: Data(bytes: buffer, count: length))
            else { continue }
            memoryLog.record("call", ["call": summary])
        }
    }

    /// Records and publishes the host's phase when it changed.
    private func publish(force: Bool) {
        let state = ratspeak_host_ios_state()
        let failure = ratspeak_host_ios_failure().map { String(cString: $0) }
        if !force, let published, published.0 == state, published.1 == failure { return }
        published = (state, failure)
        RatspeakShared.publishHost(
            HostPhase(rawValue: Int(state)) ?? .starting, failure: failure, build: Self.build)
        memoryLog.record("state", ["state": Int(state), "failure": failure ?? NSNull()])
    }

    private func fields(_ extra: [String: Any] = [:]) -> [String: Any] {
        var fields = extra
        fields["state"] = Int(ratspeak_host_ios_state())
        fields["packets"] = packets
        fields["host"] = counters() ?? NSNull()
        return fields
    }

    private func counters() -> Any? {
        var buffer = [CChar](repeating: 0, count: 2048)
        let length = ratspeak_host_ios_counters(&buffer, buffer.count)
        guard length > 0 else { return nil }
        return try? JSONSerialization.jsonObject(with: Data(bytes: buffer, count: length))
    }

    private func sample() -> String {
        var line = fields()
        let memory = Memory.read()
        line["footprint"] = memory.footprint
        line["available"] = memory.available
        guard let data = try? JSONSerialization.data(withJSONObject: line, options: [.sortedKeys])
        else { return "{}" }
        return String(decoding: data, as: UTF8.self)
    }

    /// Every IPv6 packet goes to the host's bridge, which answers what it may and drops the rest.
    private func readPackets() {
        packetFlow.readPackets { [weak self] received, protocols in
            guard let self else { return }
            self.queue.async {
                self.packets += received.count
                for (packet, family) in zip(received, protocols) where family.int32Value == AF_INET6 {
                    packet.withUnsafeBytes { raw in
                        _ = ratspeak_host_ios_bridge_input(
                            raw.bindMemory(to: UInt8.self).baseAddress, raw.count)
                    }
                }
                if !self.stopped { self.readPackets() }
            }
        }
    }

    /// The bridge has packets after none: drain them on the queue. The provider outlives its wake,
    /// which `stopTunnel` clears first.
    private static let bridgeWake: ratspeak_host_ios_wake_fn = { context in
        guard let context else { return }
        let provider = Unmanaged<PacketTunnelProvider>.fromOpaque(context).takeUnretainedValue()
        provider.queue.async { provider.writeBridgePackets() }
    }

    private func writeBridgePackets() {
        var buffer = [UInt8](repeating: 0, count: Self.mtu)
        var batch: [Data] = []
        while true {
            let length = ratspeak_host_ios_bridge_output(&buffer, buffer.count)
            if length > 0 { batch.append(Data(buffer[0..<length])) }
            if length == 0 || batch.count == Self.writeBatch {
                if !batch.isEmpty, !stopped {
                    let families = [NSNumber](repeating: NSNumber(value: AF_INET6), count: batch.count)
                    packetFlow.writePackets(batch, withProtocols: families)
                }
                batch.removeAll(keepingCapacity: true)
                if length == 0 { return }
            }
        }
    }
}

/// A tunnel starts again after a crash, a memory kill or a system stop, relaunched by Ratspeak Core's app or
/// from Settings; each start within the hour that follows one that did not last waits twice as long before
/// starting the host (from 1 s, at most 10 min), so a host that dies on start never loops or hammers the
/// servers it connects to. A host that served for a minute, or the user stopping the VPN (in Settings too),
/// begins again.
enum Restarts {
    private static let key = "hostStarts"
    /// How long a host serves before its start counts as good.
    static let healthyAfter = 60

    /// A crash or a memory kill never reaches `stopTunnel`, so the history it keeps stays for them.
    static func stopped(by reason: NEProviderStopReason) {
        if reason == .userInitiated { healthy() }
    }

    static func healthy() {
        UserDefaults.standard.removeObject(forKey: key)
    }

    static func delay() -> TimeInterval {
        let defaults = UserDefaults.standard
        let now = Date().timeIntervalSince1970
        var starts = (defaults.array(forKey: key) as? [Double] ?? []).filter { now - $0 < 3600 }
        let delay = starts.isEmpty ? 0 : min(pow(2, Double(starts.count - 1)), 600)
        starts.append(now)
        defaults.set(starts, forKey: key)
        return delay
    }
}
