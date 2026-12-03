import Foundation

/// Process-wide handle to the Rust engine.
enum Core {
    static let engine: Engine = {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("core", isDirectory: true)
        try? FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        var excluded = URLResourceValues()
        excluded.isExcludedFromBackup = true
        var dir = support
        try? dir.setResourceValues(excluded)

        let defaults = UserDefaults.standard
        let deviceId: String
        if let id = defaults.string(forKey: "device_id") {
            deviceId = id
        } else {
            deviceId = "ios-" + UUID().uuidString.prefix(8).lowercased()
            defaults.set(deviceId, forKey: "device_id")
        }
        do {
            let e = try Engine(dataDir: support.path, deviceId: deviceId,
                               tzOffsetSecs: Int32(TimeZone.current.secondsFromGMT()), platform: IOSPlatform())
            if let account = Keychain.loadAccount() {
                try? e.configureAccount(account: account)
            }
            return e
        } catch {
            fatalError("Cannot open local database: \(error)")
        }
    }()

    static func signIn(_ account: AccountConfig) throws {
        try engine.configureAccount(account: account)
        try Keychain.saveAccount(account)
    }

    static func signOut() {
        engine.signOut()
        Keychain.clear()
    }
}
