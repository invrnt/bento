import BentoFFI
import Foundation
import Network
import UIKit

/// Bridge `conditions`: network, power, heat and free space as the engine's `DeviceConditions` JSON
/// (`api/android-endpoints.md` §2). Values are cached and refreshed by system notifications; every change is pushed
/// to the engine with `on_event("conditions", snapshot)` so backups pause and resume without polling.
public final class IOSDeviceConditions: BentoFFI.DeviceConditions, @unchecked Sendable {
    public struct Snapshot: Equatable, Sendable {
        public var online = true
        public var expensive = false
        public var constrained = false
        public var charging = false
        public var batteryPercent = 100
        public var lowPowerMode = false
        public var thermal: ProcessInfo.ThermalState = .nominal
    }

    private let lock = NSLock()
    private var current = Snapshot()
    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "dev.bento.conditions")
    private var observers: [NSObjectProtocol] = []
    private let volume: URL
    private var onChange: (@Sendable (String) -> Void)?

    public init(volume: URL = URL(fileURLWithPath: NSHomeDirectory())) {
        self.volume = volume
    }

    /// Starts observing; `onChange` receives each new snapshot JSON.
    @MainActor
    public func start(onChange: @escaping @Sendable (String) -> Void) {
        lock.withLock { self.onChange = onChange }
        UIDevice.current.isBatteryMonitoringEnabled = true
        readPower()
        monitor.pathUpdateHandler = { [weak self] path in
            self?.update {
                $0.online = path.status == .satisfied
                $0.expensive = path.isExpensive
                $0.constrained = path.isConstrained
            }
        }
        monitor.start(queue: queue)
        let center = NotificationCenter.default
        for name in [UIDevice.batteryStateDidChangeNotification, UIDevice.batteryLevelDidChangeNotification,
                     Notification.Name.NSProcessInfoPowerStateDidChange, ProcessInfo.thermalStateDidChangeNotification] {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.readPower() }
            })
        }
    }

    @MainActor
    public func stop() {
        monitor.cancel()
        observers.forEach(NotificationCenter.default.removeObserver)
        observers.removeAll()
    }

    @MainActor
    private func readPower() {
        let device = UIDevice.current
        let level = device.batteryLevel
        let state = device.batteryState
        update {
            $0.charging = state == .charging || state == .full
            // The simulator reports -1 (unknown): treat it as a full battery.
            $0.batteryPercent = level < 0 ? 100 : Int((level * 100).rounded())
            $0.lowPowerMode = ProcessInfo.processInfo.isLowPowerModeEnabled
            $0.thermal = ProcessInfo.processInfo.thermalState
        }
    }

    private func update(_ change: (inout Snapshot) -> Void) {
        let (changed, callback): (Bool, (@Sendable (String) -> Void)?) = lock.withLock {
            var next = current
            change(&next)
            defer { current = next }
            return (next != current, onChange)
        }
        if changed, let callback, let json = try? snapshot() { callback(json) }
    }

    public func snapshot() throws -> String {
        let value = lock.withLock { current }
        let free = try? volume.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey,
                                                        .volumeTotalCapacityKey])
        var object: [String: Any] = [
            "online": value.online,
            "metered": value.online && value.expensive,
            "unmetered": value.online && !value.expensive,
            "charging": value.charging,
            "battery_pct": value.batteryPercent,
            "power_save": value.lowPowerMode,
            "data_saver": value.constrained,
            "thermal": Self.thermalName(value.thermal),
        ]
        if let bytes = free?.volumeAvailableCapacityForImportantUsage { object["storage_free_bytes"] = bytes }
        if let bytes = free?.volumeTotalCapacity { object["storage_total_bytes"] = bytes }
        do {
            return try BridgeJSON.encode(object)
        } catch {
            throw BridgeFailure.error("io")
        }
    }

    public func timeZoneId() throws -> String { TimeZone.current.identifier }

    static func thermalName(_ state: ProcessInfo.ThermalState) -> String {
        switch state {
        case .nominal: "none"
        case .fair: "light"
        case .serious: "moderate"
        case .critical: "severe"
        @unknown default: "none"
        }
    }
}
