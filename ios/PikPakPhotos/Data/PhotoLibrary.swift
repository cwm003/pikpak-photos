import Foundation
import Photos

struct DeviceAlbum: Identifiable, Hashable {
    let id: String
    let name: String
    let count: Int
}

/// Device media via PhotoKit. Asset ids are PHAsset.localIdentifier.
/// iOS has albums, not folders: a photo goes to the first enabled backup album containing it,
/// otherwise to "All Photos" (`DeviceAlbum.libraryId`).
enum PhotoLibrary {
    static let libraryId = "library"

    static var authorized: Bool {
        let s = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        return s == .authorized || s == .limited
    }

    static func requestAccess() async -> Bool {
        let s = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        return s == .authorized || s == .limited
    }

    static func albums() -> [DeviceAlbum] {
        var out = [DeviceAlbum(id: libraryId, name: "All Photos", count: PHAsset.fetchAssets(with: nil).count)]
        let opts = PHFetchOptions()
        opts.sortDescriptors = [NSSortDescriptor(key: "localizedTitle", ascending: true)]
        for type in [PHAssetCollectionType.album] {
            PHAssetCollection.fetchAssetCollections(with: type, subtype: .any, options: opts).enumerateObjects { c, _, _ in
                let n = PHAsset.fetchAssets(in: c, options: nil).count
                if n > 0 { out.append(DeviceAlbum(id: c.localIdentifier, name: c.localizedTitle ?? "Album", count: n)) }
            }
        }
        return out
    }

    /// Suffix marking the video half of a Live Photo: "<asset id>#live".
    static let liveSuffix = "#live"

    /// The original video of a Live Photo (not an edited version).
    static func pairedVideoResource(_ asset: PHAsset) -> PHAssetResource? {
        guard asset.mediaSubtypes.contains(.photoLive) else { return nil }
        let res = PHAssetResource.assetResources(for: asset)
        return res.first { $0.type == .pairedVideo } ?? res.first { $0.type == .fullSizePairedVideo }
    }

    static func primaryResource(_ asset: PHAsset) -> PHAssetResource? {
        let res = PHAssetResource.assetResources(for: asset)
        let wanted: [PHAssetResourceType] = asset.mediaType == .video ? [.video, .fullSizeVideo] : [.photo, .fullSizePhoto]
        return res.first { $0.type == wanted[0] } ?? res.first { wanted.contains($0.type) } ?? res.first
    }

    /// Report every photo/video to the engine (all of them, so the timeline is complete).
    static func syncAll(engine: Engine) throws {
        guard authorized else { return }
        let enabled = try engine.backupFolders().filter { $0.enabled && $0.localFolderId != libraryId }
            .sorted { $0.localName < $1.localName }
        var albumOf: [String: String] = [:]
        for f in enabled {
            guard let c = PHAssetCollection.fetchAssetCollections(withLocalIdentifiers: [f.localFolderId], options: nil).firstObject
            else { continue }
            PHAsset.fetchAssets(in: c, options: nil).enumerateObjects { a, _, _ in
                if albumOf[a.localIdentifier] == nil { albumOf[a.localIdentifier] = f.localFolderId }
            }
        }

        let gen = try engine.beginLocalSync()
        var batches: [String: [LocalAssetInput]] = [:]
        func flush(_ folder: String) throws {
            guard let b = batches[folder], !b.isEmpty else { return }
            try engine.addLocalAssets(folderId: folder, generation: gen, assets: b)
            batches[folder] = []
        }
        let all = PHAsset.fetchAssets(with: nil)
        var failure: Error?
        all.enumerateObjects { asset, _, stop in
            guard asset.mediaType == .image || asset.mediaType == .video,
                  let res = primaryResource(asset) else { return }
            let size = (res.value(forKey: "fileSize") as? NSNumber)?.uint64Value ?? 0
            let taken = Int64((asset.creationDate ?? asset.modificationDate ?? Date()).timeIntervalSince1970)
            let folder = albumOf[asset.localIdentifier] ?? libraryId
            let modified = Int64((asset.modificationDate ?? Date()).timeIntervalSince1970)
            batches[folder, default: []].append(LocalAssetInput(
                localId: asset.localIdentifier,
                fileName: res.originalFilename,
                size: size,
                kind: asset.mediaType == .video ? .video : .photo,
                takenAt: taken,
                modifiedAt: modified,
                companionOf: nil
            ))
            // Live Photo: the motion is a separate .MOV. Back it up beside the photo; the engine
            // won't free the photo until both are in PikPak.
            if let video = pairedVideoResource(asset) {
                batches[folder, default: []].append(LocalAssetInput(
                    localId: asset.localIdentifier + liveSuffix,
                    fileName: video.originalFilename,
                    size: (video.value(forKey: "fileSize") as? NSNumber)?.uint64Value ?? 0,
                    kind: .video,
                    takenAt: taken,
                    modifiedAt: modified,
                    companionOf: asset.localIdentifier
                ))
            }
            if batches[folder]!.count >= 500 {
                do { try flush(folder) } catch { failure = error; stop.pointee = true }
            }
        }
        if let failure { throw failure }
        for k in batches.keys { try flush(k) }
        let known = Set(UserDefaults.standard.stringArray(forKey: "known_folders") ?? [])
            .union([libraryId]).union(enabled.map(\.localFolderId))
        for f in known { _ = try engine.finishLocalSync(folderId: f, generation: gen) }
        UserDefaults.standard.set(Array(known), forKey: "known_folders")
    }

    static func asset(_ id: String) -> PHAsset? {
        PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject
    }

    /// Write the original file (downloading from iCloud if needed) into `dir`.
    static func export(_ localId: String, to dir: URL) async throws -> URL {
        let isLive = localId.hasSuffix(liveSuffix)
        let assetId = isLive ? String(localId.dropLast(liveSuffix.count)) : localId
        guard let a = asset(assetId), let res = isLive ? pairedVideoResource(a) : primaryResource(a) else {
            throw NSError(domain: "PikPakPhotos", code: 404, userInfo: [NSLocalizedDescriptionKey: "Photo no longer on device"])
        }
        let ext = (res.originalFilename as NSString).pathExtension
        let dest = dir.appendingPathComponent(UUID().uuidString).appendingPathExtension(ext)
        let opts = PHAssetResourceRequestOptions()
        opts.isNetworkAccessAllowed = true
        try await PHAssetResourceManager.default().writeData(for: res, toFile: dest, options: opts)
        return dest
    }

    /// Shows the system confirmation. Returns the ids actually deleted.
    static func delete(_ ids: [String]) async throws -> [String] {
        let assets = PHAsset.fetchAssets(withLocalIdentifiers: ids, options: nil)
        guard assets.count > 0 else { return [] }
        var found: [String] = []
        assets.enumerateObjects { a, _, _ in found.append(a.localIdentifier) }
        try await PHPhotoLibrary.shared().performChanges {
            PHAssetChangeRequest.deleteAssets(assets)
        }
        return found
    }
}
