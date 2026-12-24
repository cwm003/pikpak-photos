import SwiftUI

struct BackupView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var backup: BackupController
    @State private var editing: AlbumRow?
    @State private var remoteName = ""
    @State private var confirmFree = false
    @State private var browsing = false

    private func bytes(_ b: UInt64) -> String { ByteCountFormatter.string(fromByteCount: Int64(b), countStyle: .file) }

    var body: some View {
        List {
            Section("Backup") {
                if let s = model.status {
                    Text("\(s.backedUp) backed up · \(s.pending) waiting (\(bytes(s.pendingBytes)))")
                    if s.failed > 0 {
                        Text("\(s.failed) failed. Tap Back up now to try again.").foregroundStyle(.red)
                        ForEach(Array(s.failures.enumerated()), id: \.offset) { _, f in
                            Text("\(f.fileName): \(f.error)").font(.footnote)
                        }
                    }
                }
                let p = backup.progress
                if p.running {
                    ProgressView()
                    Text([p.message, p.current].compactMap { $0 }.joined(separator: ": ")).font(.footnote)
                    Text("\(p.uploaded) uploaded this run").font(.footnote)
                } else if let m = p.message {
                    Text(m).font(.footnote).foregroundStyle(.secondary)
                }
                Button("Back up now") { backup.start(manual: true) }.disabled(p.running)
            }

            Section {
                let b = model.status?.freeableBytes ?? 0
                Text(b > 0 ? "Remove \(model.status?.freeableCount ?? 0) items already safe in PikPak from this iPhone. Frees \(bytes(b))."
                     : "Nothing to free yet.")
                Button("Free up space") { confirmFree = true }.disabled(b == 0)
            } header: { Text("Free up space") } footer: {
                Text("iOS asks you to confirm. Deleted items stay in Recently Deleted for 30 days.")
            }

            Section {
                ForEach(model.albums) { row in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(row.album.name)
                            Text("\(row.album.count) items" + (row.backup.map { " → \($0.remoteName)" } ?? ""))
                                .font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Toggle("", isOn: Binding(
                            get: { row.backup?.enabled == true },
                            set: { model.setAlbum(row, enabled: $0, remoteName: row.backup?.remoteName ?? row.album.name) }
                        )).labelsHidden()
                    }
                    .contentShape(Rectangle())
                    .onTapGesture { editing = row; remoteName = row.backup?.remoteName ?? row.album.name }
                }
            } header: { Text("Albums") } footer: {
                Text("Each enabled album goes to PikPak / \(model.settings?.rootName ?? "…") / <name>. Tap to rename.")
            }

            Section {
                ForEach(model.scanRoots, id: \.path) { r in
                    Label(r.path, systemImage: "folder")
                        .swipeActions { Button("Remove", role: .destructive) { model.removeScanRoot(r.path) } }
                }
                Button("Add PikPak folder") { browsing = true }
                Button("Rescan") { Task { await model.rescanPikPak() } }.disabled(model.busy != nil)
            } header: { Text("PikPak library") } footer: {
                Text("Folders already in PikPak (e.g. your Google Takeout) shown in Photos. Your backup folder is always included.")
            }
        }
        .navigationTitle("Backup")
        .alert("Folder name in PikPak", isPresented: Binding(get: { editing != nil }, set: { if !$0 { editing = nil } })) {
            TextField("Name", text: $remoteName)
            Button("Back up") { if let e = editing { model.setAlbum(e, enabled: true, remoteName: remoteName) } }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog("Free up \(bytes(model.status?.freeableBytes ?? 0))?", isPresented: $confirmFree, titleVisibility: .visible) {
            Button("Remove from iPhone", role: .destructive) { Task { await model.freeUpSpace() } }
        } message: {
            Text("Only items verified in PikPak are removed. They stay in PikPak and in Photos.")
        }
        .sheet(isPresented: $browsing) {
            RemoteFolderPicker { path in
                browsing = false
                Task { await model.addScanRoot(path) }
            }
        }
    }
}

struct RemoteFolderPicker: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let onPick: (String) -> Void
    @State private var path = "/"
    @State private var entries: [RemoteEntry]?

    var body: some View {
        NavigationStack {
            List {
                if path != "/" {
                    Button("..") {
                        let parent = (path as NSString).deletingLastPathComponent
                        path = parent.isEmpty ? "/" : parent
                    }
                }
                if let entries {
                    ForEach(entries.filter(\.isDir), id: \.path) { e in
                        Button { path = e.path } label: { Label(e.name, systemImage: "folder") }
                    }
                } else {
                    ProgressView()
                }
            }
            .navigationTitle(path)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Use") { onPick(path) }.disabled(path == "/") }
            }
            .task(id: path) {
                entries = nil
                entries = await model.listRemote(path)
            }
        }
    }
}
