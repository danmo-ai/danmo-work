import Foundation
import Security

enum KeychainStore {
    private static let service = "ai.danmo.hub"

    static func save(token: String, deviceId: String, hub: String) {
        write(account: "token", value: token)
        write(account: "deviceId", value: deviceId)
        UserDefaults.standard.set(hub, forKey: "danmo.hub.url")
    }

    static func load() -> (token: String, deviceId: String, hub: String)? {
        guard let token = read(account: "token"), !token.isEmpty else { return nil }
        let hub = UserDefaults.standard.string(forKey: "danmo.hub.url") ?? HubURL.defaultHub
        return (token, read(account: "deviceId") ?? "", hub)
    }

    static func clear() {
        delete(account: "token")
        delete(account: "deviceId")
    }

    private static func write(account: String, value: String) {
        delete(account: account)
        let data = Data(value.utf8)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        SecItemAdd(query as CFDictionary, nil)
    }

    private static func read(account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data
        else { return nil }
        return String(data: data, encoding: .utf8)
    }

    private static func delete(account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }
}
