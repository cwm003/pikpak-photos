import SwiftUI
import UIKit

final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        BackupController.register()
        _ = BackgroundUploader.shared.session // reattach to transfers from a previous launch
        return true
    }

    func application(_ application: UIApplication, handleEventsForBackgroundURLSession identifier: String,
                     completionHandler: @escaping () -> Void) {
        BackgroundUploader.shared.setCompletionHandler(completionHandler)
        _ = BackgroundUploader.shared.session
    }
}

@main
struct PikPakPhotosApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @StateObject private var model = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(model)
                .environmentObject(BackupController.shared)
        }
        .onChange(of: phase) { _, p in
            switch p {
            case .active:
                Core.engine.setTimezoneOffset(tzOffsetSecs: Int32(TimeZone.current.secondsFromGMT()))
                model.refreshAll()
            case .background:
                BackupController.shared.schedule()
            default: break
            }
        }
    }
}
