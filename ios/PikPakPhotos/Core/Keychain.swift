import Foundation
import Security

/// PikPak WebDAV login. Password in the Keychain (this device only, after first unlock so
/// background backups can read it).
enum Keychain {
    private static let service = "app.pikpakphotos.webdav"

    static func saveAccount(_ a: AccountConfig) throws {
        UserDefaults.standard.set(a.serverUrl, forKey: "dav_url")
        UserDefaults.standard.set(a.username, forKey: "dav_user")
        let base: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: a.username,
        ]
        SecItemDelete(base as CFDictionary)
        var add = base
        add[kSecValueData as String] = Data(a.password.utf8)
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(status))
        }
    }

    static func loadAccount() -> AccountConfig? {
        guard let url = UserDefaults.standard.string(forKey: "dav_url"),
              let user = UserDefaults.standard.string(forKey: "dav_user") else { return nil }
        let q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: user,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var out: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess,
              let data = out as? Data, let pass = String(data: data, encoding: .utf8) else { return nil }
        return AccountConfig(serverUrl: url, username: user, password: pass)
    }

    static func clear() {
        SecItemDelete([kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service] as CFDictionary)
        UserDefaults.standard.removeObject(forKey: "dav_url")
        UserDefaults.standard.removeObject(forKey: "dav_user")
    }
}
