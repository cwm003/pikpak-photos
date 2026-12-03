import Photos
import SwiftUI

struct DaySection: Identifiable {
    let day: Date
    let items: [TimelineItem]
    var id: Date { day }
}

func groupByDay(_ items: [TimelineItem]) -> [DaySection] {
    let cal = Calendar.current
    var out: [DaySection] = []
    var cur: (Date, [TimelineItem])?
    for i in items {
        let d = cal.startOfDay(for: Date(timeIntervalSince1970: TimeInterval(i.takenAt)))
        if cur?.0 == d { cur!.1.append(i) } else {
            if let c = cur { out.append(DaySection(day: c.0, items: c.1)) }
            cur = (d, [i])
        }
    }
    if let c = cur { out.append(DaySection(day: c.0, items: c.1)) }
    return out
}

struct TimelineView: View {
    @EnvironmentObject var model: AppModel
    @State private var viewing: TimelineItem?
    @State private var lastViewed: String?
    private let columns = [GridItem(.adaptive(minimum: 92), spacing: 2)]

    var body: some View {
        let sections = groupByDay(model.items)
        ScrollViewReader { proxy in
        ScrollView {
            if !model.authorized {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Allow access to your photos so they can be backed up.")
                    Button("Allow access") { Task { await model.requestPhotos() } }.buttonStyle(.borderedProminent)
                }.padding()
            }
            if let busy = model.busy {
                ProgressView(busy).padding()
            }
            LazyVGrid(columns: columns, spacing: 2, pinnedViews: [.sectionHeaders]) {
                ForEach(sections) { s in
                    Section {
                        ForEach(s.items, id: \.key) { item in
                            Button { viewing = item } label: { MediaCell(item: item) }
                                .buttonStyle(.plain)
                                .onAppear { if item.key == model.items.last?.key { model.loadMore() } }
                        }
                    } header: {
                        Text(s.day.formatted(date: .abbreviated, time: .omitted))
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 12).padding(.vertical, 6)
                            .background(.bar)
                    }
                }
            }
            if model.items.isEmpty && model.busy == nil {
                Text("No photos yet").foregroundStyle(.secondary).padding(.top, 80)
            }
        }
        .navigationTitle("Photos")
        .refreshable { await model.rescanPikPak() }
        .fullScreenCover(item: Binding(get: { viewing.map(IdentifiedItem.init) }, set: { viewing = $0?.item }),
                         onDismiss: {
                             // Bring the last viewed item into view; no-op if it is already on screen.
                             if let k = lastViewed { proxy.scrollTo(k) }
                             lastViewed = nil
                         }) { w in
            ViewerView(items: model.items, start: w.item) { lastViewed = $0 }
        }
        }
    }
}

struct IdentifiedItem: Identifiable {
    let item: TimelineItem
    var id: String { item.key }
}

struct MediaCell: View {
    let item: TimelineItem

    var body: some View {
        Color(.secondarySystemBackground)
            .aspectRatio(1, contentMode: .fit)
            .overlay { ThumbnailView(item: item, size: 256).clipped() }
            .overlay(alignment: .topTrailing) {
                if item.kind == .video {
                    Image(systemName: "play.circle.fill").foregroundStyle(.white).shadow(radius: 2).padding(4)
                }
            }
            .overlay(alignment: .bottomTrailing) { BadgeView(badge: item.badge).padding(4) }
            .clipped()
    }
}

struct BadgeView: View {
    let badge: Badge
    var body: some View {
        let (symbol, color) = Self.look(badge)
        Image(systemName: symbol)
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(color)
            .frame(width: 20, height: 20)
            .background(.white.opacity(0.9), in: Circle())
            .accessibilityLabel(Self.label(badge))
    }

    static func look(_ b: Badge) -> (String, Color) {
        switch b {
        case .backedUp: ("checkmark.icloud", .green)
        case .notBackedUp: ("icloud.slash", .gray)
        case .uploading: ("icloud.and.arrow.up", .blue)
        case .failed: ("exclamationmark.icloud", .red)
        case .cloudOnly: ("icloud", .blue)
        }
    }

    static func label(_ b: Badge) -> String {
        switch b {
        case .backedUp: "Backed up"
        case .notBackedUp: "Not backed up"
        case .uploading: "Uploading"
        case .failed: "Backup failed"
        case .cloudOnly: "In PikPak only"
        }
    }
}

struct ThumbnailView: View {
    let item: TimelineItem
    let size: CGFloat
    @State private var image: UIImage?

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else {
                Color.clear
            }
        }
        .task(id: item.key) { image = await load() }
    }

    private func load() async -> UIImage? {
        if let id = item.localId, let asset = PhotoLibrary.asset(id) {
            return await withCheckedContinuation { cont in
                let opts = PHImageRequestOptions()
                opts.deliveryMode = .opportunistic
                opts.isNetworkAccessAllowed = true
                opts.resizeMode = .fast
                var resumed = false
                PHImageManager.default().requestImage(for: asset, targetSize: CGSize(width: size, height: size),
                                                      contentMode: .aspectFill, options: opts) { img, info in
                    let degraded = (info?[PHImageResultIsDegradedKey] as? Bool) ?? false
                    if !degraded && !resumed { resumed = true; cont.resume(returning: img) }
                }
            }
        }
        guard let path = item.remotePath,
              let file = try? await Core.engine.remoteThumbnail(path: path) else { return nil }
        return UIImage(contentsOfFile: file)
    }
}
