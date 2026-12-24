import BackgroundTasks
import Foundation
import Network
import UIKit

struct BackupProgress: Equatable {
    var running = false
    var uploaded = 0
    var failed = 0
    var current: String?
    var message: String?
}

/// One backup pass, shared by BGProcessingTask and the "Back up now" button.
@MainActor
final class BackupController: ObservableObject {
    static let shared = BackupController()
    static let taskId = "app.pikpakphotos.backup"

    @Published private(set) var progress = BackupProgress()
    private var runningTask: Task<Void, Never>?
    private let pathMonitor = NWPathMonitor()
    private var path: NWPath?

    private init() {
        pathMonitor.pathUpdateHandler = { [weak self] p in Task { @MainActor in self?.path = p } }
        pathMonitor.start(queue: .global(qos: .utility))
        UIDevice.current.isBatteryMonitoringEnabled = true
    }

    func conditions() -> DeviceConditions {
        let p = path ?? pathMonitor.currentPath
        let battery = UIDevice.current.batteryLevel
        let state = UIDevice.current.batteryState
        return DeviceConditions(
            onWifi: p.status == .satisfied && !p.isExpensive,
            charging: state == .charging || state == .full,
            batteryPercent: battery < 0 ? 100 : UInt8(max(0, min(100, battery * 100))),
            lowPowerMode: ProcessInfo.processInfo.isLowPowerModeEnabled
        )
    }

    // MARK: scheduling

    static func register() {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: taskId, using: nil) { task in
            guard let task = task as? BGProcessingTask else { return }
            Task { @MainActor in BackupController.shared.handle(task) }
        }
    }

    func schedule() {
        let engine = Core.engine
        guard engine.isConfigured(), let s = try? engine.settings(), s.scheduleEnabled else {
            BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: Self.taskId)
            return
        }
        let req = BGProcessingTaskRequest(identifier: Self.taskId)
        req.requiresNetworkConnectivity = true
        req.requiresExternalPower = s.chargingOnly
        req.earliestBeginDate = Self.nextRun(minutes: Int(s.scheduleTimeMinutes))
        try? BGTaskScheduler.shared.submit(req)
    }

    /// Next local occurrence of `minutes` after midnight.
    static func nextRun(minutes: Int, from now: Date = Date()) -> Date {
        let cal = Calendar.current
        let c = DateComponents(hour: minutes / 60, minute: minutes % 60, second: 0)
        return cal.nextDate(after: now, matching: c, matchingPolicy: .nextTime) ?? now.addingTimeInterval(86_400)
    }

    private func handle(_ task: BGProcessingTask) {
        schedule()
        let work = Task { await self.run(manual: false) }
        task.expirationHandler = { work.cancel() }
        Task {
            await work.value
            task.setTaskCompleted(success: true)
        }
    }

    // MARK: backup pass

    func start(manual: Bool) {
        guard runningTask == nil else { return }
        runningTask = Task {
            await run(manual: manual)
            runningTask = nil
        }
    }

    func run(manual: Bool) async {
        let engine = Core.engine
        guard (try? engine.shouldRunBackup(conditions: conditions(), manual: manual)) == true else {
            progress.message = "Waiting for Wi-Fi / battery conditions"
            return
        }
        progress = BackupProgress(running: true, message: "Checking photos")
        defer { progress.running = false }
        do {
            if await BackgroundUploader.shared.inFlightCount() == 0 { _ = try engine.resetStaleUploads() }
            try await Task.detached { try PhotoLibrary.syncAll(engine: engine) }.value

            let last = UserDefaults.standard.double(forKey: "last_remote_scan")
            if manual || Date().timeIntervalSince1970 - last > 6 * 3600 {
                progress.message = "Checking PikPak"
                _ = try? await engine.pullIndex()
                _ = try await engine.scanRemote()
                UserDefaults.standard.set(Date().timeIntervalSince1970, forKey: "last_remote_scan")
            }

            // Once per run, not per batch: a file that fails again must not loop.
            if manual { _ = try engine.retryFailed() }
            let concurrency = Int(uploadConcurrency())
            while !Task.isCancelled {
                if !manual, (try? engine.shouldRunBackup(conditions: conditions(), manual: false)) != true { break }
                let tickets = try await engine.nextUploadBatch(limit: UInt32(concurrency * 3))
                if tickets.isEmpty { break }
                await withTaskGroup(of: UploadOutcome.self) { group in
                    var queue = tickets[...]
                    func next() {
                        guard let t = queue.popFirst() else { return }
                        group.addTask { await Self.upload(t) }
                    }
                    for _ in 0..<concurrency { next() }
                    for await outcome in group {
                        if outcome == .failed { progress.failed += 1 } else { progress.uploaded += 1 }
                        next()
                    }
                }
            }
            progress.message = "Reading dates"
            while !Task.isCancelled, (try await engine.enrichDates(limit: 300)) > 0 {}
            _ = try? await engine.pushIndex()
            progress.message = "Done"
        } catch {
            progress.message = error.localizedDescription
        }
        progress.current = nil
    }

    private nonisolated static func upload(_ t: UploadTicket) async -> UploadOutcome {
        await MainActor.run { BackupController.shared.progress.current = t.fileName }
        do {
            let file = try await PhotoLibrary.export(t.localId, to: BackgroundUploader.spoolDir)
            // Background session keeps going if iOS suspends us mid-transfer.
            return await BackgroundUploader.shared.upload(t, file: file)
        } catch {
            try? Core.engine.markUploadFailed(localId: t.localId, message: error.localizedDescription)
            return .failed
        }
    }
}
