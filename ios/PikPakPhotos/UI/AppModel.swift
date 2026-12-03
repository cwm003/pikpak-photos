import Combine
import Foundation
import SwiftUI

struct AlbumRow: Identifiable, Hashable {
    let album: DeviceAlbum
    let backup: BackupFolder?
    var id: String { album.id }
}

@MainActor
final class AppModel: ObservableObject {
    @Published var configured = Core.engine.isConfigured()
    @Published var authorized = PhotoLibrary.authorized
    @Published var items: [TimelineItem] = []
    @Published var endReached = false
    @Published var status: BackupStatus?
    @Published var albums: [AlbumRow] = []
    @Published var scanRoots: [ScanRoot] = []
    @Published var settings: Settings?
    @Published var busy: String?
    @Published var message: String?

    private let engine = Core.engine
    private var cursor: TimelineCursor?
    private var loadingMore = false
    private var enrichTask: Task<Void, Never>?
    private var bag = Set<AnyCancellable>()
    static let page: UInt32 = 600

    init() {
        BackupController.shared.$progress
            .removeDuplicates { $0.uploaded == $1.uploaded && $0.running == $1.running }
            .sink { [weak self] _ in self?.reloadTimeline(); self?.refreshStatus() }
            .store(in: &bag)
        refreshAll()
    }

    func refreshAll() {
        configured = engine.isConfigured()
        authorized = PhotoLibrary.authorized
        settings = try? engine.settings()
        guard configured else { return }
        Task {
            if authorized { try? await Task.detached { [engine] in try PhotoLibrary.syncAll(engine: engine) }.value }
            refreshAlbums()
            refreshStatus()
            reloadTimeline()
            startEnrichment()
        }
    }

    func requestPhotos() async {
        authorized = await PhotoLibrary.requestAccess()
        refreshAll()
    }

    func refreshStatus() {
        status = try? engine.status()
        scanRoots = (try? engine.scanRoots()) ?? []
    }

    func refreshAlbums() {
        let backups = Dictionary(uniqueKeysWithValues: ((try? engine.backupFolders()) ?? []).map { ($0.localFolderId, $0) })
        albums = PhotoLibrary.albums().map { AlbumRow(album: $0, backup: backups[$0.id]) }
    }

    // MARK: timeline

    func reloadTimeline() {
        let want = max(UInt32(items.count), Self.page)
        guard let p = try? engine.timeline(cursor: nil, limit: want) else { return }
        cursor = p.next
        items = p.items
        endReached = p.next == nil
    }

    func loadMore() {
        guard let c = cursor, !loadingMore else { return }
        loadingMore = true
        defer { loadingMore = false }
        guard let p = try? engine.timeline(cursor: c, limit: Self.page) else { return }
        cursor = p.next
        items += p.items
        endReached = p.next == nil
    }

    private func startEnrichment() {
        guard enrichTask == nil else { return }
        enrichTask = Task {
            while !Task.isCancelled {
                let n = (try? await engine.enrichDates(limit: 200)) ?? 0
                if n == 0 { break }
                reloadTimeline()
            }
            enrichTask = nil
        }
    }

    // MARK: account & settings

    func signIn(url: String, user: String, pass: String) async -> String? {
        let account = AccountConfig(serverUrl: url.trimmingCharacters(in: .whitespaces),
                                    username: user.trimmingCharacters(in: .whitespaces), password: pass)
        do {
            try engine.configureAccount(account: account)
            try await engine.testConnection()
            try Core.signIn(account)
        } catch {
            engine.signOut()
            return error.localizedDescription
        }
        refreshAll()
        BackupController.shared.schedule()
        await rescanPikPak()
        return nil
    }

    func signOut() {
        Core.signOut()
        BackupController.shared.schedule()
        items = []
        refreshAll()
    }

    func save(_ s: Settings) {
        do { try engine.updateSettings(settings: s) } catch { message = error.localizedDescription }
        let videosChanged = settings?.backupVideos != s.backupVideos
        settings = try? engine.settings()
        BackupController.shared.schedule()
        if videosChanged { reloadTimeline() }
    }

    func setAlbum(_ row: AlbumRow, enabled: Bool, remoteName: String) {
        do {
            try engine.setBackupFolder(folder: BackupFolder(localFolderId: row.album.id, localName: row.album.name,
                                                            remoteName: remoteName, enabled: enabled))
        } catch { message = error.localizedDescription }
        refreshAlbums()
        Task {
            try? await Task.detached { [engine] in try PhotoLibrary.syncAll(engine: engine) }.value
            refreshStatus()
            reloadTimeline()
        }
    }

    // MARK: cleanup & delete

    func freeUpSpace() async {
        let plan: CleanupPlan
        do { plan = try await engine.cleanupPlan() } catch {
            message = "Could not check PikPak: \(error.localizedDescription)"
            return
        }
        guard !plan.localIds.isEmpty else { refreshAll(); return }
        do {
            for chunk in stride(from: 0, to: plan.localIds.count, by: 500).map({ Array(plan.localIds[$0..<min($0 + 500, plan.localIds.count)]) }) {
                let deleted = try await PhotoLibrary.delete(chunk)
                _ = try engine.confirmDeletedLocally(localIds: deleted)
            }
        } catch {
            message = "Not deleted: \(error.localizedDescription)"
        }
        refreshAll()
    }

    func removeFromDevice(_ item: TimelineItem) async {
        guard let id = item.localId else { return }
        do {
            // Confirm the PikPak copy still exists right before deleting the only other copy.
            guard try await engine.verifyForDelete(localIds: [id]).contains(id) else {
                message = "Not in PikPak anymore — will back up again"
                refreshAll()
                return
            }
            let d = try await PhotoLibrary.delete([id])
            _ = try engine.confirmDeletedLocally(localIds: d)
        } catch { message = error.localizedDescription }
        refreshAll()
    }

    func deleteFromPikPak(_ paths: [String]) async {
        do {
            try await engine.deleteRemote(paths: paths)
            message = "Deleted from PikPak"
        } catch { message = error.localizedDescription }
        refreshStatus()
        reloadTimeline()
    }

    // MARK: PikPak library

    func listRemote(_ path: String) async -> [RemoteEntry] {
        (try? await engine.listRemoteDir(path: path)) ?? []
    }

    func addScanRoot(_ path: String) async {
        do { try engine.addScanRoot(path: path) } catch { message = error.localizedDescription; return }
        await rescanPikPak()
    }

    func removeScanRoot(_ path: String) {
        try? engine.removeScanRoot(path: path)
        refreshStatus()
        reloadTimeline()
    }

    func rescanPikPak() async {
        busy = "Reading PikPak library…"
        defer { busy = nil }
        do {
            _ = try? await engine.pullIndex()
            let r = try await engine.scanRemote()
            message = "Found \(r.mediaFiles) items in PikPak"
        } catch {
            message = error.localizedDescription
        }
        refreshStatus()
        reloadTimeline()
        startEnrichment()
    }
}
