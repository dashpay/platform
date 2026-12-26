import CryptoKit
import Foundation
import Security
import os.log

// MARK: - Supporting Types

/// Types of special keys (voting, owner, payout) for masternode operations
public enum SpecialKeyType: String, Sendable {
    case voting = "voting"
    case owner = "owner"
    case payout = "payout"
}

/// Errors that can occur during keychain operations
public enum KeychainError: LocalizedError, Sendable {
    case storeFailed(OSStatus)
    case retrieveFailed(OSStatus)
    case deleteFailed(OSStatus)
    case invalidData

    public var errorDescription: String? {
        switch self {
        case .storeFailed(let status):
            return "Failed to store key in keychain: \(status)"
        case .retrieveFailed(let status):
            return "Failed to retrieve key from keychain: \(status)"
        case .deleteFailed(let status):
            return "Failed to delete key from keychain: \(status)"
        case .invalidData:
            return "Invalid key data"
        }
    }
}

// MARK: - KeychainManager

/// Manages secure storage of private keys in the iOS Keychain.
///
/// This class provides a secure way to store, retrieve, and delete private keys
/// associated with Dash identities. Keys are stored with strong security settings:
/// - Only accessible when device is unlocked
/// - Never synchronized to iCloud
/// - Optionally shared via app groups
///
/// Example usage:
/// ```swift
/// let manager = KeychainManager.shared
///
/// // Store a private key
/// let keyId = manager.storePrivateKey(privateKeyData, identityId: identityData, keyIndex: 0)
///
/// // Retrieve a private key
/// if let privateKey = manager.retrievePrivateKey(identityId: identityData, keyIndex: 0) {
///     // Use the private key
/// }
/// ```
@MainActor
public final class KeychainManager: Sendable {

    /// Shared singleton instance with default service name.
    ///
    /// `nonisolated` so the singleton can be reached from off-actor
    /// contexts — e.g. the Rust persister callback path that writes
    /// via `storePrivateKeyNonisolated`. Safe because
    /// `KeychainManager` is `Sendable` (all state is `let` +
    /// thread-safe Security-framework calls).
    public nonisolated static let shared = KeychainManager()

    /// The service name used for keychain entries
    public let serviceName: String

    /// Optional access group for sharing keys between apps
    public let accessGroup: String?

    /// The `SecItemCopyMatching` the stored-key reads that keep their status
    /// go through (`storedKeyItems(account:)`,
    /// `storedIdentityKeyItems(identityId:keyIndex:)`, `readStoredKeyItem(_:)`). Always
    /// `SecItemCopyMatching` outside tests; a test injects a failing one to
    /// show a read the Keychain refused is never taken for a missing item.
    let copyMatching: @Sendable (CFDictionary, UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus

    /// Initialize with the unified keychain service name shared
    /// with `WalletStorage` (`org.dashfoundation.wallet`). All app
    /// key material — identity private keys, special masternode
    /// keys, per-wallet mnemonics — ends up under this single
    /// service so the keychain explorer and any cross-item queries
    /// see one namespace.
    ///
    /// `nonisolated` so the `shared` singleton — also `nonisolated` —
    /// can be constructed lazily from any isolation domain. The
    /// initializer only writes the `let` fields; no actor-isolated
    /// state is touched.
    public nonisolated init() {
        self.serviceName = WalletStorage.keychainService
        self.accessGroup = nil
        self.copyMatching = { SecItemCopyMatching($0, $1) }
    }

    /// Initialize with custom service name and optional access group
    /// - Parameters:
    ///   - serviceName: The service name for keychain entries (e.g., "com.myapp.keys")
    ///   - accessGroup: Optional access group for sharing keys between apps
    public nonisolated init(serviceName: String, accessGroup: String? = nil) {
        self.serviceName = serviceName
        self.accessGroup = accessGroup
        self.copyMatching = { SecItemCopyMatching($0, $1) }
    }

    /// `init(serviceName:accessGroup:)` with the `SecItemCopyMatching` the
    /// stored-key reads go through replaced, for tests.
    nonisolated init(
        serviceName: String,
        accessGroup: String? = nil,
        copyMatching: @escaping @Sendable (CFDictionary, UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus
    ) {
        self.serviceName = serviceName
        self.accessGroup = accessGroup
        self.copyMatching = copyMatching
    }

    // MARK: - Private Key Storage

    /// Store a private key in the keychain
    /// - Parameters:
    ///   - keyData: The private key data
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyIndex: The key index within the identity
    /// - Returns: A unique identifier for the stored key, or nil if storage failed
    @discardableResult
    public func storePrivateKey(_ keyData: Data, identityId: Data, keyIndex: Int32) -> String? {
        // Delegate to the nonisolated implementation so both the
        // main-actor path and off-actor callers (e.g. Rust-side
        // persister callbacks) share identical Keychain semantics.
        return storePrivateKeyNonisolated(keyData, identityId: identityId, keyIndex: keyIndex)
    }

    /// Off-actor variant of [`storePrivateKey`].
    ///
    /// The underlying Security-framework APIs (`SecItemAdd`,
    /// `SecItemDelete`) are thread-safe, and this class's state
    /// (`serviceName` + `accessGroup`) is immutable (`let`), so the
    /// write can run from any isolation domain. This is the entry
    /// point the FFI persister callback (`persistIdentityKeys`
    /// in `PlatformWalletPersistenceHandler`) calls when Rust
    /// forwards a `Clear` private key — the callback runs on the
    /// Rust persister thread, not on the main actor, so the
    /// `@MainActor`-pinned `storePrivateKey` isn't reachable.
    ///
    /// Prefer the `@MainActor` wrapper when you're already in a
    /// main-actor context; call this directly from nonisolated
    /// contexts (background queues, detached tasks, C callbacks).
    @discardableResult
    public nonisolated func storePrivateKeyNonisolated(
        _ keyData: Data,
        identityId: Data,
        keyIndex: Int32
    ) -> String? {
        let keyIdentifier = generateKeyIdentifier(identityId: identityId, keyIndex: keyIndex)

        // Create the query
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier,
            kSecValueData as String: keyData,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            kSecAttrSynchronizable as String: false // Never sync private keys to iCloud
        ]

        // Add metadata
        let metadata: [String: Any] = [
            "identityId": identityId.toHexString(),
            "keyIndex": keyIndex,
            "createdAt": Date().timeIntervalSince1970
        ]

        if let metadataData = try? JSONSerialization.data(withJSONObject: metadata) {
            query[kSecAttrGeneric as String] = metadataData
        }

        // Add access group if specified
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        // Delete any existing item first, matched by its identity only
        // (class, service, account and access group). The add query also
        // carries the key bytes and a metadata blob with a fresh
        // `createdAt`, so deleting with it matched no stored item and the
        // add below then failed as a duplicate: storing a key into an
        // occupied slot, even the same key again on a retried load, always
        // returned nil.
        var existingItem: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier,
        ]
        if let accessGroup = accessGroup {
            existingItem[kSecAttrAccessGroup as String] = accessGroup
        }
        // Replace under the stored-key write lock, so the replacement never
        // lands between `deleteStoredKeyItem`'s last read and its delete.
        let status = storedKeyItemWriteLock.withLock {
            SecItemDelete(existingItem as CFDictionary)
            return SecItemAdd(query as CFDictionary, nil)
        }

        if status == errSecSuccess {
            return keyIdentifier
        } else {
            print("KeychainManager: Failed to store private key: \(status)")
            return nil
        }
    }

    /// Retrieve a private key from the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyIndex: The key index within the identity
    /// - Returns: The private key data, or nil if not found
    public func retrievePrivateKey(identityId: Data, keyIndex: Int32) -> Data? {
        let keyIdentifier = generateKeyIdentifier(identityId: identityId, keyIndex: keyIndex)

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)

        if status == errSecSuccess {
            return result as? Data
        } else {
            return nil
        }
    }

    /// Delete a private key from the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyIndex: The key index within the identity
    /// - Returns: true if deletion succeeded or key didn't exist
    @discardableResult
    public func deletePrivateKey(identityId: Data, keyIndex: Int32) -> Bool {
        let keyIdentifier = generateKeyIdentifier(identityId: identityId, keyIndex: keyIndex)

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        let status = SecItemDelete(query as CFDictionary)
        return status == errSecSuccess || status == errSecItemNotFound
    }

    /// Delete every `privkey_<identityHex>_*` keychain row for `identityId`.
    public nonisolated func deleteAllPrivateKeys(for identityId: Data) throws {
        try deleteItems(accountPrefixes: ["privkey_\(identityId.toHexString())_"])
    }

    /// Delete every per-identity keychain row — both `privkey_*` and
    /// `specialkey_*` schemes — for `identityId`.
    public nonisolated func deleteAllKeychainItems(forIdentityId identityId: Data) throws {
        let identityHex = identityId.toHexString()
        try deleteItems(accountPrefixes: [
            "privkey_\(identityHex)_",
            "specialkey_\(identityHex)_"
        ])
    }

    private nonisolated func deleteItems(accountPrefixes: [String]) throws {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let searchStatus = SecItemCopyMatching(query as CFDictionary, &result)
        if searchStatus == errSecItemNotFound {
            return
        }
        guard searchStatus == errSecSuccess, let items = result as? [[String: Any]] else {
            throw KeychainError.retrieveFailed(searchStatus)
        }

        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                  accountPrefixes.contains(where: { account.hasPrefix($0) })
            else {
                continue
            }
            try deleteGenericPassword(account: account)
        }
    }

    // MARK: - Special Keys (Voting, Owner, Payout)

    /// Store a special key (voting, owner, or payout) in the keychain
    /// - Parameters:
    ///   - keyData: The key data
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    /// - Returns: A unique identifier for the stored key, or nil if storage failed
    @discardableResult
    public func storeSpecialKey(_ keyData: Data, identityId: Data, keyType: SpecialKeyType) -> String? {
        let keyIdentifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)
        return storeKeyData(keyData, identifier: keyIdentifier)
    }

    /// What `storeSpecialKeyIfAbsent(_:identityId:keyType:)` did.
    public enum SpecialKeyStoreOutcome: Sendable, Equatable {
        /// The slot was empty and now holds the key.
        case stored(identifier: String)
        /// The slot already held these exact bytes; nothing was written.
        case alreadyStored(identifier: String)
        /// The slot holds a different key, which was kept; nothing was written.
        /// `storedKeyDigest` is the SHA-256 digest of that kept key, so a
        /// caller can name the key a user agrees to replace without keeping
        /// the key itself.
        case conflicting(storedKeyDigest: Data)
        /// The slot could not be read or written.
        case failed
        /// `replaceSpecialKey(_:identityId:keyType:replacing:)` only: the
        /// slot no longer holds the key the user confirmed replacing (it
        /// holds a different key, or none), so nothing was changed.
        case changedSinceConfirmation
    }

    /// Store a special key only into an empty slot. An existing key is never
    /// replaced or deleted, so an import cannot lose a stored credential:
    /// the same bytes are reported as already stored, different bytes as
    /// conflicting, and an unreadable slot as failed.
    /// - Parameters:
    ///   - keyData: The key data
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    public func storeSpecialKeyIfAbsent(
        _ keyData: Data,
        identityId: Data,
        keyType: SpecialKeyType
    ) -> SpecialKeyStoreOutcome {
        storeSpecialKeyIfAbsent(keyData, identityId: identityId, keyType: keyType, afterEmptyRead: {})
    }

    /// `storeSpecialKeyIfAbsent(_:identityId:keyType:)` with a hook that
    /// runs after the slot was read as empty and before the add, so a test
    /// can fill the slot in between.
    func storeSpecialKeyIfAbsent(
        _ keyData: Data,
        identityId: Data,
        keyType: SpecialKeyType,
        afterEmptyRead: () -> Void
    ) -> SpecialKeyStoreOutcome {
        let identifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)
        switch readKeyData(identifier: identifier) {
        case .success(nil):
            afterEmptyRead()
            // Add only, with no delete first: if another writer filled the
            // slot since the read, the add reports a duplicate and the slot
            // is compared again instead of being overwritten.
            var add: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: serviceName,
                kSecAttrAccount as String: identifier,
                kSecValueData as String: keyData,
                kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                kSecAttrSynchronizable as String: false,
            ]
            if let accessGroup = accessGroup {
                add[kSecAttrAccessGroup as String] = accessGroup
            }
            switch SecItemAdd(add as CFDictionary, nil) {
            case errSecSuccess:
                return .stored(identifier: identifier)
            case errSecDuplicateItem:
                return compareStoredKey(keyData, identifier: identifier)
            default:
                return .failed
            }
        case .success(let existing?):
            return existing == keyData
                ? .alreadyStored(identifier: identifier)
                : .conflicting(storedKeyDigest: Data(SHA256.hash(data: existing)))
        case .failure:
            return .failed
        }
    }

    /// Replace the key in one special-key slot. Used only after the user
    /// confirmed replacing a conflicting key, which is why the slot is
    /// deleted before the add: the user chose to give up the old key.
    ///
    /// The replacement is bound to the key the user saw: when the slot no
    /// longer holds the key whose digest is `expectedDigest` (another
    /// window replaced or removed it since), nothing is changed and the
    /// result is `.changedSinceConfirmation`. Returns `.failed` with the
    /// old key untouched when the slot cannot be read or the Keychain
    /// refuses the delete. Once the delete succeeded the result is that of
    /// `storeSpecialKeyIfAbsent(_:identityId:keyType:)`, so `.failed` there
    /// leaves the slot empty and `.conflicting` means another writer filled
    /// it in between.
    ///
    /// Limits: the check and the delete are two Keychain calls, so a writer
    /// outside the main actor (another process sharing an access group, or
    /// a `nonisolated` sweep such as `deleteAllKeychainItems(forIdentityId:)`
    /// running on another thread) can change the slot between them. With `accessGroup == nil` on a host
    /// entitled to several access groups, the read names one item but the
    /// delete removes every match; construct the manager with an explicit
    /// access group on such a host. If the process ends between the delete
    /// and the add, the slot is left empty and the next store fills it.
    /// - Parameters:
    ///   - keyData: The key data
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    ///   - expectedDigest: the `storedKeyDigest` of the `.conflicting`
    ///     outcome the user was asked about
    public func replaceSpecialKey(
        _ keyData: Data,
        identityId: Data,
        keyType: SpecialKeyType,
        replacing expectedDigest: Data
    ) -> SpecialKeyStoreOutcome {
        replaceSpecialKey(
            keyData,
            identityId: identityId,
            keyType: keyType,
            replacing: expectedDigest,
            afterDelete: {}
        )
    }

    /// `replaceSpecialKey(_:identityId:keyType:replacing:)` with a hook that
    /// runs after the delete and before the add, so a test can fill the
    /// emptied slot in between.
    func replaceSpecialKey(
        _ keyData: Data,
        identityId: Data,
        keyType: SpecialKeyType,
        replacing expectedDigest: Data,
        afterDelete: () -> Void
    ) -> SpecialKeyStoreOutcome {
        let identifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)
        switch readKeyData(identifier: identifier) {
        case .success(let stored?):
            guard Data(SHA256.hash(data: stored)) == expectedDigest else {
                return .changedSinceConfirmation
            }
        case .success(nil):
            return .changedSinceConfirmation
        case .failure:
            return .failed
        }
        guard deleteSpecialKey(identityId: identityId, keyType: keyType) else {
            return .failed
        }
        return storeSpecialKeyIfAbsent(
            keyData,
            identityId: identityId,
            keyType: keyType,
            afterEmptyRead: afterDelete
        )
    }

    /// The outcome for `keyData` against what the slot holds now.
    private func compareStoredKey(_ keyData: Data, identifier: String) -> SpecialKeyStoreOutcome {
        switch readKeyData(identifier: identifier) {
        case .success(let existing?):
            return existing == keyData
                ? .alreadyStored(identifier: identifier)
                : .conflicting(storedKeyDigest: Data(SHA256.hash(data: existing)))
        case .success(nil), .failure:
            return .failed
        }
    }

    /// Retrieve a special key from the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    /// - Returns: The key data, or nil if not found
    public func retrieveSpecialKey(identityId: Data, keyType: SpecialKeyType) -> Data? {
        let keyIdentifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)
        return retrieveKeyData(identifier: keyIdentifier)
    }

    /// Read a special key from the keychain, telling a missing key apart
    /// from a Keychain that could not be read.
    ///
    /// `retrieveSpecialKey` returns `nil` for every failed lookup, so a
    /// locked device looks like a key that was never stored. This read
    /// keeps the status: `errSecItemNotFound` is `.success(nil)`, any
    /// other failure is `.failure(.retrieveFailed(status))`, and an item
    /// that holds no data is `.failure(.invalidData)`.
    ///
    /// `nonisolated` for the same reason as `retrieveKeyData(identifier:)`.
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    public nonisolated func readSpecialKey(
        identityId: Data,
        keyType: SpecialKeyType
    ) -> Result<Data?, KeychainError> {
        readKeyData(identifier: generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType))
    }

    /// Delete a special key from the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    /// - Returns: true if deletion succeeded or key didn't exist
    @discardableResult
    public func deleteSpecialKey(identityId: Data, keyType: SpecialKeyType) -> Bool {
        let keyIdentifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)
        return deleteKeyData(identifier: keyIdentifier)
    }

    // MARK: - Key Existence Check

    /// Check if a private key exists in the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyIndex: The key index within the identity
    /// - Returns: true if the key exists
    public func hasPrivateKey(identityId: Data, keyIndex: Int32) -> Bool {
        let keyIdentifier = generateKeyIdentifier(identityId: identityId, keyIndex: keyIndex)

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        let status = SecItemCopyMatching(query as CFDictionary, nil)
        return status == errSecSuccess
    }

    /// Check if a special key exists in the keychain
    /// - Parameters:
    ///   - identityId: The identity ID (32 bytes)
    ///   - keyType: The type of special key
    /// - Returns: true if the key exists
    public func hasSpecialKey(identityId: Data, keyType: SpecialKeyType) -> Bool {
        let keyIdentifier = generateSpecialKeyIdentifier(identityId: identityId, keyType: keyType)

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: keyIdentifier,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        let status = SecItemCopyMatching(query as CFDictionary, nil)
        return status == errSecSuccess
    }

    // MARK: - Generic Key Storage

    /// Store arbitrary data in the keychain with a custom identifier
    /// - Parameters:
    ///   - keyData: The data to store
    ///   - identifier: A unique identifier for the stored data
    /// - Returns: The identifier if storage succeeded, or nil if it failed
    @discardableResult
    public func storeKeyData(_ keyData: Data, identifier: String) -> String? {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: identifier,
            kSecValueData as String: keyData,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            kSecAttrSynchronizable as String: false
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        // Under the stored-key write lock, as `storePrivateKeyNonisolated`.
        let status = storedKeyItemWriteLock.withLock {
            SecItemDelete(query as CFDictionary)
            return SecItemAdd(query as CFDictionary, nil)
        }
        return status == errSecSuccess ? identifier : nil
    }

    /// Retrieve data from the keychain by identifier.
    ///
    /// `nonisolated` so the FFI signer trampoline (which runs from
    /// any Tokio worker, off the main actor) can call it directly.
    /// `SecItemCopyMatching` is thread-safe and this type's state is
    /// `let` — same rationale as `storePrivateKeyNonisolated`.
    /// - Parameter identifier: The identifier for the stored data
    /// - Returns: The stored data, or nil if not found
    public nonisolated func retrieveKeyData(identifier: String) -> Data? {
        (try? readKeyData(identifier: identifier).get()) ?? nil
    }

    /// Whether an item is stored under `identifier`, without reading its
    /// bytes: the query asks for no data, so the secret is never copied
    /// out. `nonisolated` for the same reason as
    /// `retrieveKeyData(identifier:)`. Any status other than success,
    /// including a Keychain that cannot be read right now, answers false.
    public nonisolated func hasKeyData(identifier: String) -> Bool {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: identifier,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        return SecItemCopyMatching(query as CFDictionary, nil) == errSecSuccess
    }

    /// The one lookup behind `retrieveKeyData(identifier:)` and
    /// `readSpecialKey(identityId:keyType:)`, keeping the status:
    /// `errSecItemNotFound` is `.success(nil)`, any other failure is
    /// `.failure(.retrieveFailed(status))`, and an item that holds no data
    /// is `.failure(.invalidData)`.
    ///
    /// Public as the variant of `retrieveKeyData(identifier:)` that does not
    /// take a Keychain it could not read (a locked device's
    /// `errSecInteractionNotAllowed`) for a missing item.
    public nonisolated func readKeyData(identifier: String) -> Result<Data?, KeychainError> {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: identifier,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let data = result as? Data else { return .failure(.invalidData) }
            return .success(data)
        case errSecItemNotFound:
            return .success(nil)
        default:
            return .failure(.retrieveFailed(status))
        }
    }

    /// Delete data from the keychain by identifier
    ///
    /// Deletes every item stored under `identifier` that the query reaches:
    /// with `accessGroup == nil` on a host entitled to several access groups,
    /// that is each group's item with this account. Never use it to delete
    /// the one item a check read; `deleteStoredKeyItem` deletes exactly that
    /// item. `nonisolated`: `SecItemDelete` is thread-safe and this type's
    /// state is `let`.
    /// - Parameter identifier: The identifier for the stored data
    /// - Returns: true if deletion succeeded or data didn't exist
    @discardableResult
    public nonisolated func deleteKeyData(identifier: String) -> Bool {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: identifier
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        let status = SecItemDelete(query as CFDictionary)
        return status == errSecSuccess || status == errSecItemNotFound
    }

    // MARK: - Private Helpers

    private nonisolated func deleteGenericPassword(account: String) throws {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: account
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw KeychainError.deleteFailed(status)
        }
    }

    /// Nonisolated because the result only depends on the arguments
    /// — no access to actor-isolated state — and the function is
    /// shared between the `@MainActor` wrapper methods and the
    /// off-actor `storePrivateKeyNonisolated` path.
    private nonisolated func generateKeyIdentifier(identityId: Data, keyIndex: Int32) -> String {
        return Self.privateKeyAccount(identityId: identityId, keyIndex: keyIndex)
    }

    /// The account `storePrivateKey(_:identityId:keyIndex:)` writes key
    /// `keyIndex` of identity `identityId` under,
    /// `privkey_<identity hex>_<key index>`: where a private key imported on
    /// Key Detail or stored by Load Identity is.
    nonisolated static func privateKeyAccount(identityId: Data, keyIndex: Int32) -> String {
        "privkey_\(identityId.toHexString())_\(keyIndex)"
    }

    /// Nonisolated for the same reason as `generateKeyIdentifier`: it is
    /// shared with the off-actor `readSpecialKey`.
    private nonisolated func generateSpecialKeyIdentifier(identityId: Data, keyType: SpecialKeyType) -> String {
        return "specialkey_\(identityId.toHexString())_\(keyType.rawValue)"
    }
}

// MARK: - Identity-key storage (derivation-path keyed)

extension KeychainManager {
    /// Compute the 20-byte RIPEMD160(SHA256(pubkey)) hash160 of the
    /// public-key bytes, returned as a lowercase hex string. Used to
    /// stamp `IdentityPrivateKeyMetadata.publicKeyHash` on identity
    /// private-key Keychain rows so the diagnostic explorer can show
    /// it without re-deriving.
    ///
    /// Backed by the Rust `platform_wallet_hash160` FFI helper (the
    /// only RIPEMD-160 implementation available without adding a new
    /// dependency on the iOS side — neither CryptoKit nor
    /// CommonCrypto exposes one).
    ///
    /// Returns `""` on empty input or FFI failure (matches the
    /// pre-change "no hash" sentinel — callers don't have to special-
    /// case the empty data path).
    public nonisolated static func computePublicKeyHashHex(_ publicKey: Data) -> String {
        guard !publicKey.isEmpty else { return "" }
        var out = [UInt8](repeating: 0, count: 20)
        let rc: Int32 = publicKey.withUnsafeBytes { raw -> Int32 in
            guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return -1 }
            return out.withUnsafeMutableBufferPointer { buf -> Int32 in
                guard let outBase = buf.baseAddress else { return -1 }
                return platform_wallet_hash160(base, UInt(publicKey.count), outBase)
            }
        }
        guard rc == 0 else { return "" }
        return Data(out).toHexString()
    }
}

/// Module-level alias so cross-module callers can reference the
/// metadata type without the (apparently brittle in some Xcode
/// toolchains) `KeychainManager.IdentityPrivateKeyMetadata` nested
/// path. Both names point at the same struct; pick whichever reads
/// better at the call site.
public typealias IdentityPrivateKeyMetadata = KeychainManager.IdentityPrivateKeyMetadata

extension KeychainManager {
    /// Metadata stamped into each identity-private-key keychain item
    /// as a JSON blob on `kSecAttrGeneric`. Everything here is
    /// non-secret — pub-key bytes + hash + DPP key descriptor +
    /// derivation breadcrumbs — so the diagnostic keychain explorer
    /// can pretty-print it.
    ///
    /// `keyType` / `purpose` / `securityLevel` use the same DPP
    /// `repr(u8)` discriminants every other FFI surface speaks
    /// (`IdentityPubkeyFFI`, `IdentityKeyEntryFFI`,
    /// `IdentityKeyRestoreFFI`):
    /// - `keyType`: 0 = ECDSA_SECP256K1, etc.
    /// - `purpose`: 0 = AUTHENTICATION, etc.
    /// - `securityLevel`: 0 = MASTER, 1 = CRITICAL, 2 = HIGH,
    ///   3 = MEDIUM.
    ///
    /// **Codable migration**: the three new descriptor fields plus
    /// `publicKeyHash` are all optional-decoded (default 0 / empty
    /// string) so existing rows written before this struct grew don't
    /// fail to decode — the explorer just shows the older shape.
    /// New writes always populate everything.
    public struct IdentityPrivateKeyMetadata: Codable, Sendable {
        public let identityId: String     // base58
        public let keyId: UInt32
        public let walletId: String       // hex
        public let identityIndex: UInt32
        public let keyIndex: UInt32
        public let derivationPath: String
        public let publicKey: String      // hex (compressed, 33 bytes typically)
        public let publicKeyHash: String  // hex (20 bytes, RIPEMD160(SHA256))
        public let keyType: UInt8         // DPP KeyType discriminant
        public let purpose: UInt8         // DPP Purpose discriminant
        public let securityLevel: UInt8   // DPP SecurityLevel discriminant

        public init(
            identityId: String,
            keyId: UInt32,
            walletId: String,
            identityIndex: UInt32,
            keyIndex: UInt32,
            derivationPath: String,
            publicKey: String,
            publicKeyHash: String,
            keyType: UInt8,
            purpose: UInt8,
            securityLevel: UInt8
        ) {
            self.identityId = identityId
            self.keyId = keyId
            self.walletId = walletId
            self.identityIndex = identityIndex
            self.keyIndex = keyIndex
            self.derivationPath = derivationPath
            self.publicKey = publicKey
            self.publicKeyHash = publicKeyHash
            self.keyType = keyType
            self.purpose = purpose
            self.securityLevel = securityLevel
        }

        // Backward-compatible decoding: rows written before the
        // descriptor + hash fields existed should still load (the
        // explorer just won't have those breadcrumbs to render).
        // Default `publicKeyHash` to "" and the three discriminants
        // to 0 (the canonical "first" enum value in each DPP enum,
        // which happens to be MASTER / AUTHENTICATION /
        // ECDSA_SECP256K1 — same as the convention used by the
        // registration path for the master key, so it's a sane "I
        // don't actually know" fallback).
        enum CodingKeys: String, CodingKey {
            case identityId, keyId, walletId, identityIndex, keyIndex,
                 derivationPath, publicKey, publicKeyHash,
                 keyType, purpose, securityLevel
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            self.identityId = try c.decode(String.self, forKey: .identityId)
            self.keyId = try c.decode(UInt32.self, forKey: .keyId)
            self.walletId = try c.decode(String.self, forKey: .walletId)
            self.identityIndex = try c.decode(UInt32.self, forKey: .identityIndex)
            self.keyIndex = try c.decode(UInt32.self, forKey: .keyIndex)
            self.derivationPath = try c.decode(String.self, forKey: .derivationPath)
            self.publicKey = try c.decode(String.self, forKey: .publicKey)
            self.publicKeyHash = try c.decodeIfPresent(String.self, forKey: .publicKeyHash) ?? ""
            self.keyType = try c.decodeIfPresent(UInt8.self, forKey: .keyType) ?? 0
            self.purpose = try c.decodeIfPresent(UInt8.self, forKey: .purpose) ?? 0
            self.securityLevel = try c.decodeIfPresent(UInt8.self, forKey: .securityLevel) ?? 0
        }
    }

    /// Store an identity key's private key derived from a wallet
    /// mnemonic at `derivationPath`, of whatever size Rust handed back for
    /// the key's type (32, 48, 64 or 80 bytes). The keychain item's account is
    /// namespaced as `identity_privkey.<derivationPath>` so the
    /// explorer can categorise it under "Identity Private Keys"
    /// without scanning metadata, and the `metadata` encodes into
    /// `kSecAttrGeneric` as JSON so every ancillary field — identity
    /// id, key id, owning wallet id, pubkey + hash, indices — is
    /// discoverable from a single keychain read.
    ///
    /// Returns the stored account string (or `nil` on Security-
    /// framework failure). Idempotent per derivation path: an
    /// existing row is deleted + replaced.
    ///
    /// `nonisolated` because this is called from the Rust persister
    /// callback which runs off the main actor; the underlying
    /// SecItem APIs are thread-safe and this type's state is `let`.
    @discardableResult
    public nonisolated func storeIdentityPrivateKey(
        _ privateKey: Data,
        derivationPath: String,
        metadata: IdentityPrivateKeyMetadata
    ) -> String? {
        // Account name MUST be unique per (wallet, derivationPath).
        // The earlier scheme `"identity_privkey.\(derivationPath)"`
        // collided whenever two wallets had an identity at the same
        // `identity_index` — both wallets derive identity keys under
        // `m/9'/<coin>'/5'/0'/<idIdx>'/<purpose>'/<keyId>'`, so the
        // path alone isn't unique across wallets. The collision
        // caused later writes to overwrite earlier ones in Keychain,
        // leaving prior `PersistentPublicKey` rows pointing at an
        // account that now holds another wallet's private bytes —
        // the signing trampoline would happily return them and
        // produce signatures that wouldn't verify.
        //
        // Including the wallet id (hex) in the account name keeps
        // every wallet's identity-key set independent. Reads via
        // `retrieveIdentityPrivateKey(publicKeyHex:)` still work
        // unmodified — that path scans every `identity_privkey.*`
        // item and matches on the metadata's `publicKey` hex, so the
        // account-name shape doesn't matter for lookup. The direct
        // `retrieveKeyData(identifier:)` path uses whatever string
        // we return here, which the persister stores on the
        // `PersistentPublicKey.privateKeyKeychainIdentifier` column;
        // on the next persister upsert the row gets the new account
        // string, while sessions in between fall back to the
        // metadata-scan path automatically.
        let account = "identity_privkey.\(metadata.walletId).\(derivationPath)"

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: account,
            kSecValueData as String: privateKey,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            kSecAttrSynchronizable as String: false,
            kSecAttrLabel as String: metadata.publicKey.lowercased(),
        ]

        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        // Encode metadata as JSON. `kSecAttrGeneric` accepts
        // arbitrary bytes; the keychain explorer already pretty-
        // prints JSON payloads on the detail view.
        if let metadataData = try? JSONEncoder().encode(metadata) {
            query[kSecAttrGeneric as String] = metadataData
        }

        // Delete-then-add pattern lets the row settle into the new
        // `kSecValueData` + `kSecAttrGeneric` without fighting
        // SecItemUpdate's attribute-preservation quirks.
        //
        // The DELETE query must be ATTRIBUTE-ONLY: Apple Keychain
        // treats `kSecValueData` and `kSecAttrGeneric` (the value
        // payloads) as *value filters* on delete queries — including
        // them would only delete rows whose data ALREADY equals the
        // new bytes, which by definition is never true on an update.
        // Without this fix, every prior failed attempt left a stale
        // row that we could neither delete (data mismatch) nor add
        // (uniqueness conflict on service+account → errSecDuplicateItem).
        var deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: account,
        ]
        if let accessGroup = accessGroup {
            deleteQuery[kSecAttrAccessGroup as String] = accessGroup
        }
        // Under the stored-key write lock, as `storePrivateKeyNonisolated`.
        let status = storedKeyItemWriteLock.withLock {
            SecItemDelete(deleteQuery as CFDictionary)
            return SecItemAdd(query as CFDictionary, nil)
        }
        return status == errSecSuccess ? account : nil
    }

    /// Look up a stored identity private-key row by its public-key
    /// bytes (hex-encoded — matches the `publicKey` field of
    /// [`IdentityPrivateKeyMetadata`]).
    ///
    /// This is the lookup the FFI signer trampoline
    /// (`KeychainSigner`) uses when no `PersistentPublicKey` row is
    /// available yet — for example mid-identity-registration, where
    /// the keys have been pre-derived + persisted to the Keychain by
    /// Swift but the SwiftData row is only inserted by the Rust
    /// persister callback once registration completes.
    ///
    /// Scans every `identity_privkey.*` keychain item, parses the
    /// metadata blob on `kSecAttrGeneric`, and returns the row whose
    /// `publicKey` matches `publicKeyHex`. `nil` if nothing matches.
    ///
    /// `nonisolated` because Security-framework calls are thread-safe
    /// and this type's state is `let` — safe to call from the FFI
    /// trampoline on any Tokio worker thread.
    public nonisolated func retrieveIdentityPrivateKey(publicKeyHex: String) -> Data? {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrLabel as String: publicKeyHex.lowercased(),
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnData as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess else { return nil }
        return result as? Data
    }

    /// Existence check for the wallet-derived identity-private-key
    /// scheme (`identity_privkey.<derivationPath>` items keyed by
    /// public-key hex in metadata). Mirrors
    /// `retrieveIdentityPrivateKey(publicKeyHex:)` but skips
    /// `kSecReturnData` so the secret bytes never enter Swift
    /// memory — only the metadata blob is loaded and matched.
    /// Useful for UI diagnostics ("do we hold the private bytes
    /// for this public key?") that should not surface the key
    /// material itself.
    public nonisolated func hasIdentityPrivateKey(publicKeyHex: String) -> Bool {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let items = result as? [[String: Any]] else {
            return false
        }

        let decoder = JSONDecoder()
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                account.hasPrefix("identity_privkey.")
            else {
                continue
            }
            guard let metadataData = item[kSecAttrGeneric as String] as? Data,
                let metadata = try? decoder.decode(IdentityPrivateKeyMetadata.self, from: metadataData)
            else {
                continue
            }
            if metadata.publicKey.caseInsensitiveCompare(publicKeyHex) == .orderedSame {
                return true
            }
        }
        return false
    }

    /// Return the keychain account string of the identity-private-key
    /// item whose metadata `publicKey` matches `publicKeyHex`, or `nil`
    /// if none is stored. Like `hasIdentityPrivateKey(publicKeyHex:)`
    /// this skips `kSecReturnData`, so the secret bytes never enter Swift
    /// memory — only attributes are read. The returned account is the
    /// identifier `retrieveKeyData(identifier:)` consumes, so a caller
    /// can adopt it onto `PersistentPublicKey.privateKeyKeychainIdentifier`
    /// when a key was materialized by another path (e.g. registration's
    /// own keychain write) without re-deriving anything.
    public nonisolated func identityPrivateKeyAccount(publicKeyHex: String) -> String? {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let items = result as? [[String: Any]] else {
            return nil
        }

        let decoder = JSONDecoder()
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                account.hasPrefix("identity_privkey.")
            else {
                continue
            }
            guard let metadataData = item[kSecAttrGeneric as String] as? Data,
                let metadata = try? decoder.decode(IdentityPrivateKeyMetadata.self, from: metadataData)
            else {
                continue
            }
            if metadata.publicKey.caseInsensitiveCompare(publicKeyHex) == .orderedSame {
                return account
            }
        }
        return nil
    }

    /// Decode the metadata blob (`kSecAttrGeneric`) of every
    /// `identity_privkey.*` keychain item — no secret bytes loaded. The
    /// breadcrumb backfill uses this to populate
    /// `PersistentPublicKey.{walletId, identityDerivationPath}` for keys
    /// materialized before those columns existed; sourcing it from the
    /// Keychain (not SwiftData) means it heals even if the SwiftData store
    /// was rebuilt.
    public nonisolated func allIdentityPrivateKeyMetadata() -> [IdentityPrivateKeyMetadata] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let items = result as? [[String: Any]] else {
            return []
        }

        let decoder = JSONDecoder()
        var out: [IdentityPrivateKeyMetadata] = []
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                account.hasPrefix("identity_privkey.")
            else {
                continue
            }
            guard let metadataData = item[kSecAttrGeneric as String] as? Data,
                let metadata = try? decoder.decode(
                    IdentityPrivateKeyMetadata.self, from: metadataData)
            else {
                continue
            }
            out.append(metadata)
        }
        return out
    }

    /// Delete the identity private-key row for the
    /// `(walletId, derivationPath)` pair — symmetric with
    /// `storeIdentityPrivateKey` (which writes under the
    /// `identity_privkey.<walletId>.<path>` account scheme).
    ///
    /// Idempotent; returns true on success or "not found". A
    /// guarded sweep of the legacy (`identity_privkey.<path>` —
    /// no walletId) account is also included so callers don't end
    /// up with a half-migrated state where the new-format row is
    /// gone but a legacy row at the same path lingers.
    ///
    /// SAFETY: the legacy account format collided across wallets
    /// (the very bug we are fixing by namespacing the new path),
    /// so deleting a `identity_privkey.<path>` row unconditionally
    /// could wipe a DIFFERENT wallet's secret if the two wallets
    /// happened to derive an identity at the same DIP-9 path. The
    /// sweep therefore looks up the legacy row, decodes its
    /// metadata blob, and only deletes when
    /// `metadata.walletId == walletIdHex`. Pathological in
    /// practice but cheap to defend against.
    @discardableResult
    public nonisolated func deleteIdentityPrivateKey(
        walletId: Data,
        derivationPath: String
    ) -> Bool {
        let walletIdHex = walletId.toHexString()
        let newAccount = "identity_privkey.\(walletIdHex).\(derivationPath)"
        var newQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: newAccount,
        ]
        if let accessGroup = accessGroup {
            newQuery[kSecAttrAccessGroup as String] = accessGroup
        }
        let newStatus = SecItemDelete(newQuery as CFDictionary)
        var ok = newStatus == errSecSuccess || newStatus == errSecItemNotFound

        if !deleteLegacyKeychainEntryIfOwnedByWallet(
            walletIdHex: walletIdHex,
            derivationPath: derivationPath
        ) {
            // Legacy sweep had a non-recoverable error (something
            // other than "not found" / "different wallet's row").
            // The new-format delete already happened, so the
            // caller's primary intent landed — surface the legacy
            // failure via the return value so anyone treating it
            // as a strict success can react.
            ok = false
        }
        return ok
    }

    /// Best-effort delete of the legacy (no-walletId) keychain
    /// entry for `derivationPath`, gated on its decoded
    /// `IdentityPrivateKeyMetadata.walletId` matching `walletIdHex`.
    /// No-op when the row doesn't exist or belongs to a different
    /// wallet. Returns `false` only on a genuine Keychain error
    /// (NOT for "not found" or "different wallet's data") so the
    /// caller can distinguish "nothing to do" from "tried + failed".
    ///
    /// Shared by both `deleteIdentityPrivateKey` (per-key delete)
    /// and `PlatformWalletManager.repairIdentityKey`
    /// (post-repair cleanup) so both call sites apply the same
    /// safety guard.
    public nonisolated func deleteLegacyKeychainEntryIfOwnedByWallet(
        walletIdHex: String,
        derivationPath: String
    ) -> Bool {
        let legacyAccount = "identity_privkey.\(derivationPath)"
        var lookupQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: legacyAccount,
            kSecReturnAttributes as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        if let accessGroup = accessGroup {
            lookupQuery[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let lookupStatus = SecItemCopyMatching(lookupQuery as CFDictionary, &result)
        if lookupStatus == errSecItemNotFound {
            return true
        }
        guard lookupStatus == errSecSuccess, let attrs = result as? [String: Any] else {
            return false
        }
        // Row exists but metadata is malformed / missing. Be
        // conservative: refuse to delete data we can't prove we
        // own. Surface via `os_log` so the per-key legacy path
        // is symmetric with the wholesale sweeps
        // (`deleteAllIdentityPrivateKeys(forIdentityIdBase58:)`
        // and `forWalletId:`) — all three "skip, can't verify
        // ownership" branches land in Console.app uniformly.
        // Treat as success: we successfully decided not to delete.
        guard let metadataData = attrs[kSecAttrGeneric as String] as? Data else {
            Self.log.error(
                "Skipping legacy identity_privkey row at account \(legacyAccount, privacy: .public) — missing kSecAttrGeneric metadata blob; private bytes remain"
            )
            return true
        }
        let metadata: IdentityPrivateKeyMetadata
        do {
            metadata = try JSONDecoder().decode(
                IdentityPrivateKeyMetadata.self,
                from: metadataData
            )
        } catch {
            Self.log.error(
                "Skipping legacy identity_privkey row at account \(legacyAccount, privacy: .public) — metadata JSON decode failed (\(String(describing: error), privacy: .public)); private bytes remain"
            )
            return true
        }
        guard metadata.walletId.caseInsensitiveCompare(walletIdHex) == .orderedSame else {
            return true
        }

        var deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecAttrAccount as String: legacyAccount,
        ]
        if let accessGroup = accessGroup {
            deleteQuery[kSecAttrAccessGroup as String] = accessGroup
        }
        let deleteStatus = SecItemDelete(deleteQuery as CFDictionary)
        return deleteStatus == errSecSuccess || deleteStatus == errSecItemNotFound
    }

    /// Delete every `identity_privkey.*` keychain row whose
    /// `IdentityPrivateKeyMetadata.identityId` matches
    /// `identityIdBase58` — the base58 identity id Swift uses
    /// throughout the persistence layer. Used by the key-health
    /// sheet's "Delete orphan identity" action so cascading the
    /// SwiftData row doesn't leave its keys' private bytes behind
    /// in Keychain.
    ///
    /// Scans the metadata blob (`kSecAttrGeneric`) on every
    /// matching keychain item — handles both new-format
    /// (`identity_privkey.<walletId>.<path>`) and legacy-format
    /// (`identity_privkey.<path>`) accounts uniformly. Idempotent;
    /// no-op when nothing matches.
    public nonisolated func deleteAllIdentityPrivateKeys(forIdentityIdBase58 identityIdBase58: String) throws {
        try deleteIdentityPrivateKeys(owners: [identityIdBase58], pendingPublicKeys: [])
    }

    /// Owner tags written into the metadata before the identity id is
    /// known: `pending` (`MnemonicResolverAndPersister`) and the empty
    /// string (the DashPay key pair written by Create Identity and by an
    /// invitation claim). Confirmation links such a key to its public-key
    /// row without rewriting the owner.
    private nonisolated static let unattributedIdentityOwners: Set<String> = ["pending", ""]

    /// Deletes the `identity_privkey.*` items whose metadata owner is one
    /// of `owners`, and the unattributed items (owner `pending` or empty)
    /// whose full metadata public key is one of `pendingPublicKeys`. An
    /// item that names another owner is never matched by its public key:
    /// Platform lets identities share some keys (for example a HASH160
    /// payout key), so an explicit owner decides. Empty entries in
    /// `owners` and `pendingPublicKeys` never match.
    private nonisolated func deleteIdentityPrivateKeys(
        owners: Set<String>,
        pendingPublicKeys: [Data]
    ) throws {
        let owners = owners.filter { !$0.isEmpty }
        let pendingPublicKeyHexes = Set(
            pendingPublicKeys.filter { !$0.isEmpty }.map { $0.toHexString().lowercased() }
        )
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return
        }
        guard status == errSecSuccess, let items = result as? [[String: Any]] else {
            throw KeychainError.retrieveFailed(status)
        }

        let decoder = JSONDecoder()
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                  account.hasPrefix("identity_privkey.")
            else {
                continue
            }
            // Surface undecodable-metadata rows via os_log rather
            // than silently skipping them. The caller has asked
            // for a wholesale identity-scoped wipe, so the safest
            // action is still to NOT delete a row we can't prove
            // we own — but the developer needs to know that an
            // `identity_privkey.*` row exists whose metadata we
            // can't read (likely a partial / aborted write, a
            // legacy pre-metadata row, or a future schema rename),
            // because the user is being told the orphan was
            // cleaned up. Visible in Console.app under the
            // `dashpay.SwiftDashSDK` subsystem.
            guard let metadataData = item[kSecAttrGeneric as String] as? Data else {
                Self.log.error(
                    "Skipping identity_privkey row at account \(account, privacy: .public) — missing kSecAttrGeneric metadata blob; private bytes remain"
                )
                continue
            }
            let metadata: IdentityPrivateKeyMetadata
            do {
                metadata = try decoder.decode(IdentityPrivateKeyMetadata.self, from: metadataData)
            } catch {
                Self.log.error(
                    "Skipping identity_privkey row at account \(account, privacy: .public) — metadata JSON decode failed (\(String(describing: error), privacy: .public)); private bytes remain"
                )
                continue
            }
            let ownedHere = owners.contains(metadata.identityId)
            let pendingHere = Self.unattributedIdentityOwners.contains(metadata.identityId)
                && !metadata.publicKey.isEmpty
                && pendingPublicKeyHexes.contains(metadata.publicKey.lowercased())
            guard ownedHere || pendingHere else {
                continue
            }
            try deleteGenericPassword(account: account)
        }
    }

    /// Delete every Keychain item that holds a private key of one
    /// identity, whatever format it was written in:
    ///  * `privkey_<identityHex>_*` and `specialkey_<identityHex>_*`
    ///    (keys imported or loaded directly, and the voting / owner /
    ///    payout slots), via `deleteAllKeychainItems(forIdentityId:)`;
    ///  * `identity_privkey.*` items whose metadata names the identity,
    ///    by its Base58 id or its hex id (Add Key writes the hex id);
    ///  * unattributed `identity_privkey.*` items (owner `pending` or
    ///    empty, as registration and the DashPay key pair write them) whose
    ///    full metadata public key is one of `publicKeys`; confirmation
    ///    links such a key without rewriting the owner.
    ///    An item naming another identity is left alone even when its
    ///    public key matches, since identities can share some keys.
    ///
    /// Used when an identity is removed from the device. Idempotent;
    /// no-op when nothing matches.
    public nonisolated func deleteAllPrivateKeys(
        ofIdentityId identityId: Data,
        publicKeys: [Data]
    ) throws {
        try deleteAllKeychainItems(forIdentityId: identityId)
        // Both owner encodings come from the one binary id, so a caller
        // cannot mix in another identity's id.
        try deleteIdentityPrivateKeys(
            owners: [identityId.toBase58String(), identityId.toHexString().lowercased()],
            pendingPublicKeys: publicKeys
        )
    }

    /// Subsystem-tagged logger for Keychain operations. Surfaces
    /// silently-skipped rows from the wholesale sweeps so the
    /// developer/user is aware that some `identity_privkey.*`
    /// rows were not touched despite the cleanup running. Filter
    /// in Console.app with `subsystem:dashpay.SwiftDashSDK
    /// category:Keychain`.
    ///
    /// `nonisolated` so the keychain helpers (which are
    /// `nonisolated` themselves — they run on the FFI signer
    /// trampoline's worker thread) can reach the logger without
    /// hopping to the main actor. `Logger` is already `Sendable`,
    /// so plain `nonisolated` (not `nonisolated(unsafe)`) is the
    /// right escape hatch.
    fileprivate nonisolated static let log = Logger(subsystem: "dashpay.SwiftDashSDK", category: "Keychain")

    /// Delete every `identity_privkey.<derivationPath>` keychain row whose
    /// `IdentityPrivateKeyMetadata.walletId` matches `walletId`.
    public nonisolated func deleteAllIdentityPrivateKeys(forWalletId walletId: Data) throws {
        let walletIdHex = walletId.toHexString()
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
        ]
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return
        }
        guard status == errSecSuccess, let items = result as? [[String: Any]] else {
            throw KeychainError.retrieveFailed(status)
        }

        let decoder = JSONDecoder()
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                  account.hasPrefix("identity_privkey.")
            else {
                continue
            }
            // Same logging-on-skip rationale as
            // `deleteAllIdentityPrivateKeys(forIdentityIdBase58:)`
            // above — see that helper's doc comment for why we
            // refuse to delete rows we can't prove we own.
            guard let metadataData = item[kSecAttrGeneric as String] as? Data else {
                Self.log.error(
                    "Skipping identity_privkey row at account \(account, privacy: .public) — missing kSecAttrGeneric metadata blob; private bytes remain"
                )
                continue
            }
            let metadata: IdentityPrivateKeyMetadata
            do {
                metadata = try decoder.decode(IdentityPrivateKeyMetadata.self, from: metadataData)
            } catch {
                Self.log.error(
                    "Skipping identity_privkey row at account \(account, privacy: .public) — metadata JSON decode failed (\(String(describing: error), privacy: .public)); private bytes remain"
                )
                continue
            }
            guard metadata.walletId.caseInsensitiveCompare(walletIdHex) == .orderedSame else {
                continue
            }

            try deleteGenericPassword(account: account)
        }
    }
}

// MARK: - A stored private key, addressed as the exact item a check read

/// Serializes this process's replacements of a stored private key
/// (`storeKeyData`, `storePrivateKeyNonisolated`, `storeIdentityPrivateKey`,
/// each a delete then an add) with
/// `deleteStoredKeyItem(_:ifItStillHolds:andStillBelongs:)`. One lock for
/// every manager: two managers on the same service write the same items.
private let storedKeyItemWriteLock = NSLock()

extension KeychainManager {
    /// One Keychain item that may hold an identity key's private key, as a
    /// lookup found it, without its secret: its account, the access group the
    /// Keychain reports it in, its persistent reference (the item's own
    /// identity, which `readStoredKeyItem(_:)` and
    /// `deleteStoredKeyItem(_:ifItStillHolds:andStillBelongs:)` address it
    /// by, so neither reaches another access group's item with the same
    /// account), and the metadata blob stamped on it (`kSecAttrGeneric`).
    struct StoredKeyItem: Sendable, Equatable {
        let account: String
        let accessGroup: String?
        let persistentRef: Data
        let metadata: Data?
    }

    /// The items stored under `account`, in every access group this manager
    /// reaches (only `accessGroup` when it is set). Attributes only: no secret
    /// is read. Keeps the status: no item is `.success([])`, and any other
    /// failure (a locked device's `errSecInteractionNotAllowed` among them) is
    /// `.failure(.retrieveFailed(status))`, never an empty answer.
    nonisolated func storedKeyItems(account: String) -> Result<[StoredKeyItem], KeychainError> {
        storedKeyItems(matching: [kSecAttrAccount as String: account])
    }

    /// The items that may hold the private key of key `keyIndex` of identity
    /// `identityId`, in both account schemes an identity key's private key is
    /// stored under: every `identity_privkey.*` item of this service, and the
    /// item(s) under that key's `privateKeyAccount(identityId:keyIndex:)`
    /// (an import from Key Detail or Load Identity). Attributes only, in one
    /// read that keeps the status as `storedKeyItems(account:)` does. Which of
    /// them, if any, is the key's own is the caller's decision, from each
    /// item's metadata.
    nonisolated func storedIdentityKeyItems(
        identityId: Data,
        keyIndex: Int32
    ) -> Result<[StoredKeyItem], KeychainError> {
        let importAccount = Self.privateKeyAccount(identityId: identityId, keyIndex: keyIndex)
        return storedKeyItems(matching: [:]).map { items in
            items.filter { $0.account.hasPrefix("identity_privkey.") || $0.account == importAccount }
        }
    }

    /// Which of `publicKeys` (public key data by key id) of identity
    /// `identityId` have a private key stored, in either account scheme: the
    /// key's import account, or an `identity_privkey.*` item whose metadata
    /// names the public key. One attributes-only listing for all of them, so
    /// no secret is read. A Keychain that cannot be read answers with none.
    public nonisolated func storedIdentityKeyIds(
        identityId: Data,
        publicKeys: [UInt32: Data]
    ) -> Set<UInt32> {
        guard !publicKeys.isEmpty, case .success(let items) = storedKeyItems(matching: [:]) else {
            return []
        }
        let accounts = Set(items.map(\.account))
        let decoder = JSONDecoder()
        let named = Set(items.compactMap { item -> String? in
            guard item.account.hasPrefix("identity_privkey."), let metadata = item.metadata else { return nil }
            return try? decoder.decode(IdentityPrivateKeyMetadata.self, from: metadata).publicKey.lowercased()
        })
        return Set(publicKeys.filter { id, data in
            named.contains(data.toHexString().lowercased())
                || accounts.contains(
                    Self.privateKeyAccount(identityId: identityId, keyIndex: Int32(bitPattern: id)))
        }.keys)
    }

    private nonisolated func storedKeyItems(
        matching attributes: [String: Any]
    ) -> Result<[StoredKeyItem], KeychainError> {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceName,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
            kSecReturnPersistentRef as String: true,
        ]
        query.merge(attributes) { _, given in given }
        if let accessGroup = accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }

        var result: CFTypeRef?
        let status = copyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let found = result as? [[String: Any]] else { return .failure(.invalidData) }
            var items: [StoredKeyItem] = []
            for attributes in found {
                guard let account = attributes[kSecAttrAccount as String] as? String,
                    let persistentRef = attributes[kSecValuePersistentRef as String] as? Data
                else {
                    return .failure(.invalidData)
                }
                items.append(StoredKeyItem(
                    account: account,
                    accessGroup: attributes[kSecAttrAccessGroup as String] as? String,
                    persistentRef: persistentRef,
                    metadata: attributes[kSecAttrGeneric as String] as? Data
                ))
            }
            return .success(items)
        case errSecItemNotFound:
            return .success([])
        default:
            return .failure(.retrieveFailed(status))
        }
    }

    /// The secret `item` holds now, read by its persistent reference, which
    /// names that one item, and only while the item there still has the
    /// listed service, account and access group. `.success(nil)` when it is
    /// gone; any other failure keeps its status.
    nonisolated func readStoredKeyItem(_ item: StoredKeyItem) -> Result<Data?, KeychainError> {
        readStoredKeyItemAndAttributes(item).map { $0?.data }
    }

    private nonisolated func readStoredKeyItemAndAttributes(
        _ item: StoredKeyItem
    ) -> Result<(data: Data, item: StoredKeyItem)?, KeychainError> {
        var result: CFTypeRef?
        let status = copyMatching(
            storedKeyItemQuery(item, [
                kSecReturnData as String: true,
                kSecReturnAttributes as String: true,
                kSecMatchLimit as String: kSecMatchLimitOne,
            ]) as CFDictionary,
            &result
        )
        switch status {
        case errSecSuccess:
            guard let attributes = result as? [String: Any],
                let data = attributes[kSecValueData as String] as? Data
            else {
                return .failure(.invalidData)
            }
            // The reference must still name the item that was listed: this
            // service, the same account, the same access group. Anything
            // else is another item now, and the listed one is gone.
            let account = attributes[kSecAttrAccount as String] as? String
            let accessGroup = attributes[kSecAttrAccessGroup as String] as? String
            guard attributes[kSecAttrService as String] as? String == serviceName,
                account == item.account,
                item.accessGroup == nil || accessGroup == item.accessGroup
            else {
                return .success(nil)
            }
            let current = StoredKeyItem(
                account: item.account,
                accessGroup: accessGroup ?? item.accessGroup,
                persistentRef: item.persistentRef,
                metadata: attributes[kSecAttrGeneric as String] as? Data
            )
            return .success((data, current))
        case errSecItemNotFound:
            return .success(nil)
        default:
            return .failure(.retrieveFailed(status))
        }
    }

    /// Deletes `item`, the exact item a check read, and nothing else: only
    /// while it still holds `checked`, the bytes the check judged, and
    /// `stillBelongs` still accepts it as read now (its metadata may have
    /// changed). Returns `true` only when that one item was deleted.
    ///
    /// The guarantee: the last read and the delete run under the lock every
    /// replacement this process makes through `KeychainManager` takes
    /// (`storeKeyData`, `storePrivateKeyNonisolated`,
    /// `storeIdentityPrivateKey`), so no such replacement lands between them,
    /// and a replacement that landed earlier holds other bytes or other
    /// metadata, so it is kept. The delete names the item by its persistent
    /// reference alone (the Keychain refuses a persistent reference combined
    /// with attributes, `errSecParam`), which names exactly one item, in one
    /// access group, never by its account, so another access group's item
    /// with the same account is never touched; the read under the lock checks
    /// that reference still names an item with the listed service, account
    /// and access group. Limit: a writer outside this process (another app or
    /// extension sharing the access group) does not take this lock; its
    /// replacement can land only in the instant between that read and the
    /// delete, and only as an item the Keychain gives the same persistent
    /// reference.
    nonisolated func deleteStoredKeyItem(
        _ item: StoredKeyItem,
        ifItStillHolds checked: Data,
        andStillBelongs stillBelongs: (StoredKeyItem) -> Bool
    ) -> Bool {
        storedKeyItemWriteLock.withLock {
            guard case .success(var current?) = readStoredKeyItemAndAttributes(item) else {
                return false
            }
            defer { current.data.resetBytes(in: 0..<current.data.count) }
            guard current.data == checked, stillBelongs(current.item) else {
                return false
            }
            return SecItemDelete(storedKeyItemQuery(item, [:]) as CFDictionary) == errSecSuccess
        }
    }

    /// The query that names `item` alone: its class and persistent
    /// reference. No attribute goes with the reference: the iOS Keychain
    /// answers `errSecParam` to a persistent reference combined with an
    /// account, a service or an access group, so the read checks those
    /// against the listed item instead.
    private nonisolated func storedKeyItemQuery(
        _ item: StoredKeyItem,
        _ extra: [String: Any]
    ) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecValuePersistentRef as String: item.persistentRef,
        ]
        query.merge(extra) { _, given in given }
        return query
    }
}

// MARK: - Platform-address private-key storage — REMOVED
//
// Platform-address private keys are NOT persisted. They are pure
// derivation outputs of `(mnemonic, derivation-path)` and exist only
// for the duration of a single signing call. The FFI signer
// trampoline (see `KeychainSigner.swift`'s `key_type == 0xFF` branch)
// pulls the mnemonic from Keychain via `WalletStorage.retrieveMnemonic`
// and the derivation path from `PersistentPlatformAddress`, then
// hands both to `dash_sdk_sign_with_mnemonic_and_path` which derives,
// signs, and zeroes the buffers before returning.
//
// No `platform_address_privkey.*` Keychain account convention exists
// any more.
