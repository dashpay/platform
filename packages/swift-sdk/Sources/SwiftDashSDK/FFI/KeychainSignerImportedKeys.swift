import Foundation
import SwiftData

// MARK: - A private key typed in for one identity key, and forgetting it

extension KeychainSigner {
    /// Why ``importIdentityPrivateKey(_:identityId:keyId:)`` or
    /// ``forgetIdentityPrivateKey(identityId:keyId:)`` stored or removed
    /// nothing, or not everything. No case carries a private key or the text
    /// it was typed as.
    public enum IdentityPrivateKeyStorageError: Swift.Error, LocalizedError, Equatable {
        /// This signer's store holds no key `keyId` of identity
        /// `identityIdHex` on the signer's network: the identity is not stored,
        /// is stored for another network, or has no such key.
        case keyNotFound(identityIdHex: String, keyId: UInt32)
        /// More than one stored row is key `keyId` of identity
        /// `identityIdHex`, so none is chosen and nothing was changed.
        case keyNotUnique(identityIdHex: String, keyId: UInt32)
        /// Rust finds the private key is not key `keyId`'s: another key's, or
        /// not of the size the key's type takes. Nothing was stored.
        case privateKeyNotTheKeys(keyId: UInt32)
        /// Rust cannot decide whether the private key is key `keyId`'s (a
        /// script hash key, or a stored type that names no key type), so it
        /// was not stored.
        case privateKeyNotCheckable(keyId: UInt32)
        /// The Keychain refused to store the private key of key `keyId`.
        case keychainWriteFailed(keyId: UInt32)
        /// The Keychain could not be read (for example
        /// `errSecInteractionNotAllowed` while the device is locked), so what
        /// is stored for the key is unknown. `status` is the Keychain's status,
        /// or `nil` when it answered without the item's data or attributes.
        case keychainUnreadable(status: Int32?)
        /// The Keychain refused to delete a stored private key of key `keyId`,
        /// which is still stored.
        case keychainDeleteFailed(keyId: UInt32)
        /// The store of key rows could not be read or saved: `message` is
        /// SwiftData's reason.
        case storeFailed(message: String)

        public var errorDescription: String? {
            switch self {
            case .keyNotFound(let identityIdHex, let keyId):
                return "Key #\(keyId) of identity \(identityIdHex) is not stored for this network."
            case .keyNotUnique(let identityIdHex, let keyId):
                return "More than one stored key is key #\(keyId) of identity \(identityIdHex), "
                    + "so none was changed."
            case .privateKeyNotTheKeys(let keyId):
                return "This private key does not belong to key #\(keyId)."
            case .privateKeyNotCheckable(let keyId):
                return "Whether this private key belongs to key #\(keyId) cannot be checked "
                    + "for the key's type, so it was not stored."
            case .keychainWriteFailed(let keyId):
                return "The Keychain did not store the private key of key #\(keyId)."
            case .keychainUnreadable(let status):
                let detail = status.map { " (status \($0))" } ?? ""
                return "The Keychain could not be read\(detail), for example because the device is locked. "
                    + "Unlock the device and try again."
            case .keychainDeleteFailed(let keyId):
                return "The Keychain did not delete the stored private key of key #\(keyId); it is still stored."
            case .storeFailed(let message):
                return "The stored keys could not be read or saved: \(message)"
            }
        }
    }

    /// Stores a private key typed in by a person for one identity key and links
    /// it to the key's row, so this signer signs with it, and
    /// ``storedPrivateKeyMatch(identityId:keyId:publicKey:keyType:walletId:)``
    /// and ``canSign(identityPublicKey:)`` find it as the key's own copy.
    ///
    /// The key is key `keyId` of identity `identityId` (its 32 bytes), stored
    /// for this signer's network. Rust reads the text
    /// (`dash_sdk_private_key_bytes_from_text`: 64 hex characters or a
    /// compressed WIF of a secp256k1 secret) and then checks the private key
    /// against the type and data the key's row holds
    /// (`dash_sdk_identity_private_key_match`), before anything is written.
    ///
    /// The private key is stored under the key's import account
    /// (`privkey_<identity hex>_<key id>`, with metadata naming the identity
    /// and the key), replacing whatever that account held, under the lock this
    /// process's other Keychain writers take. The row's
    /// `privateKeyKeychainIdentifier` is then set to that account and saved.
    /// The secret bytes this call holds are reset before it returns.
    ///
    /// Synchronous: it blocks for one Keychain write and one SwiftData save,
    /// so call it off the main actor.
    ///
    /// - Parameters:
    ///   - text: The private key as typed. Never echoed in an error.
    ///   - identityId: The identity's id, the bytes it is stored under
    ///     (`PersistentIdentity.identityId`).
    ///   - keyId: The key's id within the identity.
    /// - Returns: The Keychain account now recorded on the key's row.
    /// - Throws: `SDKError.invalidParameter` with Rust's reason when the text
    ///   is not such a private key, before anything is read or written.
    ///   ``IdentityPrivateKeyStorageError/keyNotFound(identityIdHex:keyId:)``
    ///   or ``IdentityPrivateKeyStorageError/keyNotUnique(identityIdHex:keyId:)``
    ///   when the key's row cannot be chosen,
    ///   ``IdentityPrivateKeyStorageError/privateKeyNotTheKeys(keyId:)`` or
    ///   ``IdentityPrivateKeyStorageError/privateKeyNotCheckable(keyId:)``
    ///   when Rust does not find it is the key's; nothing is written then.
    ///   ``IdentityPrivateKeyStorageError/keychainWriteFailed(keyId:)`` when
    ///   the Keychain refused the write: the row is unchanged, and the item
    ///   the import account held before may be gone, as the replacement
    ///   deletes it first.
    ///   ``IdentityPrivateKeyStorageError/storeFailed(message:)`` when the
    ///   rows could not be read, or the row could not be saved after the
    ///   write: the row is then unchanged, and the private key stays stored
    ///   under the import account, where the stored-key check finds it by its
    ///   owner.
    @discardableResult
    public func importIdentityPrivateKey(
        _ text: String,
        identityId: Data,
        keyId: UInt32
    ) throws -> String {
        var secret = try KeyValidation.privateKeyBytes(fromText: text)
        defer { secret.resetBytes(in: 0..<secret.count) }
        return try queue.sync {
            let context = ModelContext(modelContainer)
            let row = try identityKeyRowOnQueue(identityId: identityId, keyId: keyId, in: context)
            // A stored type that is no byte is one Rust cannot check against.
            guard let keyType = UInt8(row.keyType) else {
                throw IdentityPrivateKeyStorageError.privateKeyNotCheckable(keyId: keyId)
            }
            switch IdentityPrivateKeySigner.match(
                keyType: keyType,
                publicKey: row.publicKeyData,
                privateKey: secret,
                network: network
            ) {
            case .matches:
                break
            case .doesNotMatch:
                throw IdentityPrivateKeyStorageError.privateKeyNotTheKeys(keyId: keyId)
            case .cannotCheck:
                throw IdentityPrivateKeyStorageError.privateKeyNotCheckable(keyId: keyId)
            }
            // The row's own key id names the account, as the stored-key check
            // reads it (`storedKeyItem(_:belongsTo:identityId:among:walletId:)`).
            guard
                let account = keychain.storePrivateKeyNonisolated(
                    secret, identityId: identityId, keyIndex: row.keyId)
            else {
                throw IdentityPrivateKeyStorageError.keychainWriteFailed(keyId: keyId)
            }
            row.privateKeyKeychainIdentifier = account
            do {
                try context.save()
            } catch {
                context.rollback()
                throw IdentityPrivateKeyStorageError.storeFailed(message: error.localizedDescription)
            }
            return account
        }
    }

    /// Removes the private key stored on this device for one identity key,
    /// under both schemes a private key is stored under, and clears the key
    /// row's `privateKeyKeychainIdentifier`.
    ///
    /// The key is key `keyId` of identity `identityId` (its 32 bytes), stored
    /// for this signer's network. Deleted: the key's import account
    /// (`privkey_<identity hex>_<key id>`) and every identity private key item
    /// (`identity_privkey.*`, legacy accounts included) that is the key's own
    /// by its metadata, as
    /// ``storedPrivateKeyMatch(identityId:keyId:publicKey:keyType:walletId:)``
    /// decides it (`storedKeyItem(_:belongsTo:identityId:among:walletId:)`),
    /// never by the bytes it holds. Kept: an item whose metadata names another
    /// identity or key, a pending item another identity's row could also be,
    /// and an item another row's `privateKeyKeychainIdentifier` names (an
    /// identity holding the same key data is a separate row that still reads
    /// it). Each item is deleted by its own persistent reference, under the
    /// lock this process's Keychain writers take, and only while it still
    /// holds the bytes read for it, so a copy written in the meantime stays.
    /// The row's reference is cleared and saved once every delete succeeded,
    /// whether or not anything was stored.
    ///
    /// A key with a derivation breadcrumb (`walletId` and
    /// `identityDerivationPath` on its row) still signs afterwards, derived
    /// from the wallet's recovery phrase: that is no stored private key.
    ///
    /// Synchronous: it blocks for the Keychain reads and deletes and one
    /// SwiftData save, so call it off the main actor.
    ///
    /// - Parameters:
    ///   - identityId: The identity's id, the bytes it is stored under
    ///     (`PersistentIdentity.identityId`).
    ///   - keyId: The key's id within the identity.
    /// - Returns: `true` when a stored private key of the key was deleted;
    ///   `false` when none was stored (or each was kept for another row).
    /// - Throws:
    ///   ``IdentityPrivateKeyStorageError/keyNotFound(identityIdHex:keyId:)``
    ///   or ``IdentityPrivateKeyStorageError/keyNotUnique(identityIdHex:keyId:)``
    ///   when the key's row cannot be chosen; nothing is deleted then.
    ///   ``IdentityPrivateKeyStorageError/keychainUnreadable(status:)`` when
    ///   the Keychain could not be read (a locked device), never reported as
    ///   nothing stored.
    ///   ``IdentityPrivateKeyStorageError/keychainDeleteFailed(keyId:)`` when
    ///   the Keychain refused a delete.
    ///   ``IdentityPrivateKeyStorageError/storeFailed(message:)`` when the
    ///   rows could not be read or the row could not be saved. On any of the
    ///   last three, items deleted before it stay deleted and the row's
    ///   reference is unchanged.
    @discardableResult
    public func forgetIdentityPrivateKey(identityId: Data, keyId: UInt32) throws -> Bool {
        try queue.sync {
            let context = ModelContext(modelContainer)
            let row = try identityKeyRowOnQueue(identityId: identityId, keyId: keyId, in: context)
            let publicKeyData = row.publicKeyData
            // Every row holding the key's data: the ownership rule picks the
            // row an identity private key item belongs to among them.
            let rows: [PersistentPublicKey]
            do {
                rows = try context.fetch(FetchDescriptor<PersistentPublicKey>(
                    predicate: #Predicate<PersistentPublicKey> { candidate in
                        candidate.publicKeyData == publicKeyData
                    }
                ))
            } catch {
                throw IdentityPrivateKeyStorageError.storeFailed(message: error.localizedDescription)
            }
            let items: [KeychainManager.StoredKeyItem]
            switch keychain.storedIdentityKeyItems(identityId: identityId, keyIndex: row.keyId) {
            case .failure(let error):
                throw Self.keychainUnreadable(error)
            case .success(let found):
                items = found
            }
            let belongsToTheKey: (KeychainManager.StoredKeyItem) -> Bool = { item in
                Self.storedKeyItem(item, belongsTo: row, identityId: identityId, among: rows, walletId: nil)
            }

            var removed = false
            for item in items where belongsToTheKey(item) {
                if try anotherRowReferencesOnQueue(item.account, besides: row, in: context) {
                    continue
                }
                if try deleteStoredCopyOnQueue(item, keyId: keyId, stillBelongs: belongsToTheKey) {
                    removed = true
                }
            }

            if row.privateKeyKeychainIdentifier != nil {
                row.privateKeyKeychainIdentifier = nil
                do {
                    try context.save()
                } catch {
                    context.rollback()
                    throw IdentityPrivateKeyStorageError.storeFailed(message: error.localizedDescription)
                }
            }
            return removed
        }
    }

    /// The row of key `keyId` of identity `identityId`, when that identity is
    /// stored for this signer's network. A row names the identity by its
    /// Base58 id or by its relationship, as the stored-key check reads it.
    /// Must run on `queue`.
    private func identityKeyRowOnQueue(
        identityId: Data,
        keyId: UInt32,
        in context: ModelContext
    ) throws -> PersistentPublicKey {
        let identities: [PersistentIdentity]
        let keyRows: [PersistentPublicKey]
        // The row column carries the key id's bit pattern.
        let storedKeyId = Int32(bitPattern: keyId)
        do {
            identities = try context.fetch(FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate<PersistentIdentity> { identity in
                    identity.identityId == identityId
                }
            ))
            keyRows = try context.fetch(FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { row in
                    row.keyId == storedKeyId
                }
            ))
        } catch {
            throw IdentityPrivateKeyStorageError.storeFailed(message: error.localizedDescription)
        }
        let notFound = IdentityPrivateKeyStorageError.keyNotFound(
            identityIdHex: identityId.toHexString(), keyId: keyId)
        let networkRaw = network.rawValue
        guard identities.contains(where: { $0.networkRaw == networkRaw }) else {
            throw notFound
        }
        let identityIdBase58 = identityId.toBase58String()
        let rows = keyRows.filter { row in
            row.identityId == identityIdBase58 || row.identity?.identityId == identityId
        }
        guard let row = rows.first else { throw notFound }
        guard rows.count == 1 else {
            throw IdentityPrivateKeyStorageError.keyNotUnique(
                identityIdHex: identityId.toHexString(), keyId: keyId)
        }
        return row
    }

    /// Whether a row other than `row` names Keychain `account` as its private
    /// key. Must run on `queue`.
    private func anotherRowReferencesOnQueue(
        _ account: String,
        besides row: PersistentPublicKey,
        in context: ModelContext
    ) throws -> Bool {
        let reference: String? = account
        let referencing: [PersistentPublicKey]
        do {
            referencing = try context.fetch(FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { candidate in
                    candidate.privateKeyKeychainIdentifier == reference
                }
            ))
        } catch {
            throw IdentityPrivateKeyStorageError.storeFailed(message: error.localizedDescription)
        }
        let rowId = row.persistentModelID
        return referencing.contains { $0.persistentModelID != rowId }
    }

    /// Deletes `item`, one of key `keyId`'s own stored copies, through the
    /// compare-and-delete (`KeychainManager.deleteStoredKeyItem`): only while
    /// it still holds the bytes read here and `stillBelongs` accepts it.
    /// Returns `true` when it was deleted, `false` when it is gone or holds
    /// other bytes now (a copy written since, which stays). Must run on
    /// `queue`.
    private func deleteStoredCopyOnQueue(
        _ item: KeychainManager.StoredKeyItem,
        keyId: UInt32,
        stillBelongs: (KeychainManager.StoredKeyItem) -> Bool
    ) throws -> Bool {
        var held: Data
        switch keychain.readStoredKeyItem(item) {
        case .failure(let error):
            throw Self.keychainUnreadable(error)
        case .success(nil):
            return false
        case .success(let read?):
            held = read
        }
        defer { held.resetBytes(in: 0..<held.count) }
        if keychain.deleteStoredKeyItem(item, ifItStillHolds: held, andStillBelongs: stillBelongs) {
            return true
        }
        // Not deleted: replaced since the read, which keeps the newer copy, or
        // the Keychain refused the delete. A replacement is a delete and an
        // add, so the item read here holds other bytes or is gone.
        switch keychain.readStoredKeyItem(item) {
        case .failure(let error):
            throw Self.keychainUnreadable(error)
        case .success(nil):
            return false
        case .success(var current?):
            defer { current.resetBytes(in: 0..<current.count) }
            guard current == held else { return false }
            throw IdentityPrivateKeyStorageError.keychainDeleteFailed(keyId: keyId)
        }
    }

    /// The error for a Keychain read that failed, keeping its status.
    private static func keychainUnreadable(_ error: KeychainError) -> IdentityPrivateKeyStorageError {
        if case .retrieveFailed(let status) = error {
            return .keychainUnreadable(status: status)
        }
        return .keychainUnreadable(status: nil)
    }
}
