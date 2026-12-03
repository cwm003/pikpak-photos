import Foundation

/// Large uploads go through a background URLSession so iOS keeps them running after the app
/// is suspended. The Rust core builds the request; this class only moves bytes and reports back.
final class BackgroundUploader: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    static let shared = BackgroundUploader()
    static let identifier = "app.pikpakphotos.upload"

    private let lock = NSLock()
    private var completionHandler: (() -> Void)?
    private var waiters: [String: CheckedContinuation<UploadOutcome, Never>] = [:]

    lazy var session: URLSession = {
        let cfg = URLSessionConfiguration.background(withIdentifier: Self.identifier)
        cfg.sessionSendsLaunchEvents = true
        cfg.isDiscretionary = false
        cfg.allowsCellularAccess = true // gated by our own Wi-Fi-only check before enqueueing
        cfg.timeoutIntervalForResource = 24 * 3600
        return URLSession(configuration: cfg, delegate: self, delegateQueue: nil)
    }()

    static let spoolDir: URL = {
        let d = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("upload-spool")
        try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        return d
    }()

    func setCompletionHandler(_ h: @escaping () -> Void) {
        lock.withLock { completionHandler = h }
    }

    func inFlightCount() async -> Int {
        await session.allTasks.filter { $0.state == .running || $0.state == .suspended }.count
    }

    /// Enqueue and wait for the result (returns early with `.failed` only on enqueue errors).
    func upload(_ ticket: UploadTicket, file: URL) async -> UploadOutcome {
        guard let url = URL(string: ticket.request.url) else { return .failed }
        var req = URLRequest(url: url)
        req.httpMethod = ticket.request.method
        for (k, v) in ticket.request.headers { req.setValue(v, forHTTPHeaderField: k) }
        let task = session.uploadTask(with: req, fromFile: file)
        let size = (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?.uint64Value ?? 0
        task.taskDescription = "\(ticket.localId)\n\(file.path)\n\(size)"
        return await withCheckedContinuation { cont in
            lock.withLock { waiters[ticket.localId] = cont }
            task.resume()
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let parts = (task.taskDescription ?? "").components(separatedBy: "\n")
        guard parts.count == 3 else { return }
        let (localId, path, size) = (parts[0], parts[1], UInt64(parts[2]) ?? 0)
        let status = UInt16((task.response as? HTTPURLResponse)?.statusCode ?? 0)
        Task {
            let outcome: UploadOutcome
            if error != nil || status == 0 {
                try? Core.engine.markUploadFailed(localId: localId, message: error?.localizedDescription ?? "no response")
                outcome = .failed
            } else {
                outcome = (try? await Core.engine.completeExternalUpload(localId: localId, httpStatus: status, uploadedSize: size)) ?? .failed
            }
            try? FileManager.default.removeItem(atPath: path)
            let waiter = self.lock.withLock { self.waiters.removeValue(forKey: localId) }
            waiter?.resume(returning: outcome)
        }
    }

    func urlSessionDidFinishEvents(forBackgroundURLSession session: URLSession) {
        let h = lock.withLock { () -> (() -> Void)? in
            defer { completionHandler = nil }
            return completionHandler
        }
        DispatchQueue.main.async { h?() }
    }
}
