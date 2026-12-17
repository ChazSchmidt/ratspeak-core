import Darwin
import Foundation
import os

/// The tunnel's own memory: iOS ends it when `footprint` reaches its limit (50 MiB on an iPhone 17 Pro).
enum Memory {
    /// `phys_footprint` and its peak, as jetsam counts them, and what `os_proc_available_memory` leaves.
    static func read() -> (footprint: UInt64, peak: UInt64, available: UInt64) {
        let available = UInt64(os_proc_available_memory())
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(
            MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let result = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        guard result == KERN_SUCCESS else { return (0, 0, available) }
        return (info.phys_footprint, UInt64(max(info.ledger_phys_footprint_peak, 0)), available)
    }
}

/// One JSON line per event in `<group>/Library/ratspeak-ne.jsonl`, each with the tunnel's memory. A memory
/// kill writes nothing, so a run that ends without a `stop` line was ended by iOS. Test builds only
/// (`RATSPEAK_MEMORY_LOG`, which only ios/build-device.sh turns on): any other build never writes it.
final class MemoryLog {
    #if RATSPEAK_MEMORY_LOG
    static let enabled = true
    private let queue = DispatchQueue(label: "org.ratspeak.core.memory-log")
    private let url = RatspeakShared.library?.appendingPathComponent("ratspeak-ne.jsonl")
    private var handle: FileHandle?
    private let rotateAt: UInt64 = 8 << 20

    func record(_ event: String, _ fields: [String: Any] = [:]) {
        let memory = Memory.read()
        var line = fields
        line["ev"] = event
        line["t"] = Int64(Date().timeIntervalSince1970 * 1000)
        line["pid"] = Int(getpid())
        line["footprint"] = memory.footprint
        line["peak"] = memory.peak
        line["available"] = memory.available
        queue.async { self.write(line) }
    }

    private func write(_ line: [String: Any]) {
        guard let url, JSONSerialization.isValidJSONObject(line),
              var data = try? JSONSerialization.data(withJSONObject: line, options: [.sortedKeys])
        else { return }
        data.append(0x0A)
        if handle == nil {
            try? FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            if !FileManager.default.fileExists(atPath: url.path) {
                FileManager.default.createFile(atPath: url.path, contents: nil)
            }
            handle = try? FileHandle(forWritingTo: url)
            _ = try? handle?.seekToEnd()
        }
        try? handle?.write(contentsOf: data)
        if let size = try? handle?.offset(), size > rotateAt {
            try? handle?.close()
            handle = nil
            let old = url.appendingPathExtension("1")
            try? FileManager.default.removeItem(at: old)
            try? FileManager.default.moveItem(at: url, to: old)
        }
    }
    #else
    static let enabled = false
    @inline(__always) func record(_ event: String, _ fields: [String: Any] = [:]) {}
    #endif
}
