import Foundation
import Security

/// The pairing and its checkpoint, saved together: one write replaces both, so they can
/// never disagree. Both stay opaque JSON.
struct HandoffRecord: Codable, Equatable {
    var pairing: Data
    var checkpoint: Data
}

/// What the vault holds.
enum HandoffStored: Equatable {
    case nothing
    case record(HandoffRecord)
    /// Something that isn't a whole record (an old shape, or a pairing without its
    /// checkpoint): never fill in the rest; clear it and pair again.
    case unusable
}

/// Called one call at a time: `load` at launch, the rest on a background queue.
protocol HandoffVault: AnyObject, Sendable {
    /// Throws when the store can't be read right now (before the first unlock).
    func load() throws -> HandoffStored
    func save(_ record: HandoffRecord) throws
    /// Deleting nothing succeeds; failing to delete throws.
    func clear() throws
}

/// One Keychain item, this device only, readable in the background while audio plays.
final class HandoffKeychain: HandoffVault, @unchecked Sendable {
    private let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "com.henrypetch.ytmrs.handoff",
        kSecAttrAccount as String: "pairing",
    ]

    struct Failure: Error {
        let status: OSStatus
    }

    func load() throws -> HandoffStored {
        var lookup = query
        lookup[kSecReturnData as String] = true
        lookup[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &out)
        if status == errSecItemNotFound { return .nothing }
        guard status == errSecSuccess else { throw Failure(status: status) }
        guard let data = out as? Data, let record = try? PropertyListDecoder().decode(HandoffRecord.self, from: data) else {
            return .unusable
        }
        return .record(record)
    }

    func save(_ record: HandoffRecord) throws {
        let data = try PropertyListEncoder().encode(record)
        let update: [String: Any] = [kSecValueData as String: data]
        var status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
        if status == errSecItemNotFound {
            var add = query
            add[kSecValueData as String] = data
            add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            status = SecItemAdd(add as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw Failure(status: status) }
    }

    func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure(status: status) }
    }

    /// This install's device ID, kept beside the pairing so the two survive (or go) together.
    static func deviceID() -> String {
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.henrypetch.ytmrs.handoff",
            kSecAttrAccount as String: "device",
        ]
        var lookup = item
        lookup[kSecReturnData as String] = true
        var out: CFTypeRef?
        if SecItemCopyMatching(lookup as CFDictionary, &out) == errSecSuccess, let data = out as? Data,
           let id = String(data: data, encoding: .utf8), !id.isEmpty {
            return id
        }
        let id = UUID().uuidString
        var add = item
        add[kSecValueData as String] = Data(id.utf8)
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(add as CFDictionary, nil)
        return id
    }
}
