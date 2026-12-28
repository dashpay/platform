import Foundation
import Security

// MARK: - A stored private key with its metadata, keeping the read's status

extension KeychainManager {
    /// A secret one read returned, with the metadata blob stamped on its item
    /// (`kSecAttrGeneric`), `nil` when the item has none.
    struct StoredSecret: Sendable {
        var data: Data
        let metadata: Data?
    }

    /// The item `retrieveKeyData(identifier:)` reads, the one under `account`,
    /// with its metadata. Keeps the status as `readKeyData(identifier:)` does:
    /// no item is `.success(nil)`, and any other failure (a locked device's
    /// `errSecInteractionNotAllowed` among them) is
    /// `.failure(.retrieveFailed(status))`, never a missing item.
    nonisolated func readStoredSecret(account: String) -> Result<StoredSecret?, KeychainError> {
        readStoredSecret(matching: [kSecAttrAccount as String: account])
    }

    /// The item `retrieveIdentityPrivateKey(publicKeyHex:)` reads, the first
    /// one labelled with `publicKeyHex` in lowercase, with its metadata.
    /// Keeps the status as `readStoredSecret(account:)` does.
    nonisolated func readStoredSecret(labelledWith publicKeyHex: String) -> Result<StoredSecret?, KeychainError> {
        readStoredSecret(matching: [kSecAttrLabel as String: publicKeyHex.lowercased()])
    }

    /// The same query as the two reads it stands for, also asking for the
    /// item's attributes. Goes through `copyMatching`, so a test can make the
    /// Keychain refuse it.
    private nonisolated func readStoredSecret(
        matching attributes: [String: Any]
    ) -> Result<StoredSecret?, KeychainError> {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecReturnData as String: true,
            kSecReturnAttributes as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        query.merge(attributes) { _, given in given }
        if let accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: CFTypeRef?
        let status = copyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let found = result as? [String: Any],
                let data = found[kSecValueData as String] as? Data
            else {
                return .failure(.invalidData)
            }
            return .success(StoredSecret(data: data, metadata: found[kSecAttrGeneric as String] as? Data))
        case errSecItemNotFound:
            return .success(nil)
        default:
            return .failure(.retrieveFailed(status))
        }
    }
}
