import AVKit
import CryptoKit
import Photos
import SwiftUI

struct ViewerView: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let items: [TimelineItem]
    @State var selection: String
    @State private var confirmRemote = false

    /// Called on close with the key of the item last shown (the user may have swiped away from the start).
    var onClose: (String) -> Void = { _ in }

    init(items: [TimelineItem], start: TimelineItem, onClose: @escaping (String) -> Void = { _ in }) {
        self.items = items
        self.onClose = onClose
        _selection = State(initialValue: start.key)
    }

    private var current: TimelineItem? { items.first { $0.key == selection } }

    var body: some View {
        NavigationStack {
            TabView(selection: $selection) {
                ForEach(items, id: \.key) { item in
                    MediaPage(item: item, active: item.key == selection).tag(item.key)
                }
            }
            .tabViewStyle(.page(indexDisplayMode: .never))
            .onDisappear { onClose(selection) }
            .background(.black)
            .ignoresSafeArea(edges: .bottom)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { Button("Close") { dismiss() } }
                ToolbarItem(placement: .principal) {
                    if let c = current {
                        VStack(spacing: 0) {
                            Text(c.fileName).font(.subheadline).lineLimit(1)
                            Text(Date(timeIntervalSince1970: TimeInterval(c.takenAt)).formatted(date: .abbreviated, time: .shortened)
                                 + " · " + BadgeView.label(c.badge))
                                .font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
                ToolbarItemGroup(placement: .bottomBar) {
                    if let c = current, c.localId != nil, c.badge == .backedUp {
                        Button { Task { await model.removeFromDevice(c); dismiss() } } label: {
                            Label("Remove from device", systemImage: "iphone.slash")
                        }
                    }
                    Spacer()
                    if let c = current, c.remotePath != nil, c.badge == .backedUp || c.badge == .cloudOnly {
                        Button(role: .destructive) { confirmRemote = true } label: {
                            Label("Delete from PikPak", systemImage: "trash")
                        }
                    }
                }
            }
            .toolbarBackground(.visible, for: .navigationBar, .bottomBar)
            .confirmationDialog("Delete from PikPak?", isPresented: $confirmRemote, titleVisibility: .visible) {
                Button("Delete", role: .destructive) {
                    if let p = current?.remotePath { Task { await model.deleteFromPikPak([p]); dismiss() } }
                }
            } message: {
                Text(current?.localId != nil
                     ? "The copy on this phone stays and will not be uploaded again."
                     : "This is the only copy.")
            }
        }
    }
}

private struct MediaPage: View {
    let item: TimelineItem
    let active: Bool
    @State private var image: UIImage?
    @State private var player: AVPlayer?

    var body: some View {
        ZStack {
            Color.black
            if item.kind == .video, active, let player {
                VideoPlayer(player: player).onAppear { player.play() }.onDisappear { player.pause() }
            } else if let image {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                ThumbnailView(item: item, size: 512).scaledToFit()
                ProgressView().tint(.white)
            }
        }
        .task(id: "\(item.key)-\(active)") {
            guard active else { return }
            if item.kind == .video { player = await makePlayer() } else { image = await loadFull() }
        }
    }

    private func makePlayer() async -> AVPlayer? {
        if let id = item.localId, let asset = PhotoLibrary.asset(id) {
            return await withCheckedContinuation { cont in
                let opts = PHVideoRequestOptions()
                opts.isNetworkAccessAllowed = true
                PHImageManager.default().requestPlayerItem(forVideo: asset, options: opts) { pi, _ in
                    cont.resume(returning: pi.map(AVPlayer.init(playerItem:)))
                }
            }
        }
        guard let path = item.remotePath, let req = try? Core.engine.remoteRequest(path: path),
              let url = URL(string: req.url) else { return nil }
        let asset = AVURLAsset(url: url, options: ["AVURLAssetHTTPHeaderFieldsKey": req.headers])
        return AVPlayer(playerItem: AVPlayerItem(asset: asset))
    }

    private func loadFull() async -> UIImage? {
        if let id = item.localId, let asset = PhotoLibrary.asset(id) {
            return await withCheckedContinuation { cont in
                let opts = PHImageRequestOptions()
                opts.deliveryMode = .highQualityFormat
                opts.isNetworkAccessAllowed = true
                PHImageManager.default().requestImage(for: asset, targetSize: CGSize(width: 2400, height: 2400),
                                                      contentMode: .aspectFit, options: opts) { img, _ in
                    cont.resume(returning: img)
                }
            }
        }
        guard let path = item.remotePath else { return nil }
        let dir = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("view")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let hash = Insecure.SHA1.hash(data: Data(path.utf8)).map { String(format: "%02x", $0) }.joined()
        let file = dir.appendingPathComponent(hash).appendingPathExtension((path as NSString).pathExtension)
        if !FileManager.default.fileExists(atPath: file.path) {
            _ = try? await Core.engine.downloadRemote(path: path, destPath: file.path)
        }
        guard let cg = IOSPlatform.imageThumbnail(url: file, max: 2400) else { return nil }
        return UIImage(cgImage: cg)
    }
}
