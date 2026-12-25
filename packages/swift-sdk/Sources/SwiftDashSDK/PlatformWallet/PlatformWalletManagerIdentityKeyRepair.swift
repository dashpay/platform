import Foundation
import SwiftData

// MARK: - Repairing an identity key, and probing its stored private key

/// One identity key a repair derives again, as its stored rows hold it: the
/// wallet the identity is linked to, the identity's index in that wallet, and
/// the key's id, type, data, purpose and security level. Read on the main
/// actor (`PlatformWalletManager.identityKeyRow`), then handed to the
/// derivation off it.
struct IdentityKeyRepairTarget: Sendable, Equatable {
    let walletId: Data
    let identityId: Data
    let identityIndex: UInt32
    let keyId: UInt32
    let keyType: KeyType
    let publicKeyData: Data
    let purpose: UInt8
    let securityLevel: UInt8

    var identityIdBase58: String { identityId.toBase58String() }
}

/// What a repair stored: the Keychain account the private key is now under
/// and the derivation path Rust derived it at.
struct RepairedIdentityKey: Sendable, Equatable {
    let account: String
    let derivationPath: String
}

extension PlatformWalletManager {
    /// Derives the private key of one identity key again from the wallet's
    /// recovery phrase, stores it in the Keychain and records it on the key's
    /// row: the repair for a key whose stored private key is missing or is not
    /// the key's. Kotlin parity: `PlatformWalletManager.repairIdentityKey`.
    ///
    /// The key is named by its identity and key id, never by its public key
    /// data: keys of different types, or on different identities, can hold
    /// the same data. The identity must be stored for this manager's network
    /// and linked to `walletId`, a wallet this manager has loaded.
    ///
    /// Nothing about the key comes from the caller: the identity index is the
    /// identity row's, and the key type, data, purpose and security level are
    /// the key row's. Rust derives the key of that type at
    /// `(identityIndex, keyId)` from the wallet's recovery phrase and hands it
    /// back only when it is the key the row holds
    /// (`ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot` with the row's
    /// data as `expectedPublicKeyData`); otherwise nothing is stored.
    ///
    /// The private key is stored under the wallet's own account for the
    /// key's derivation path (`KeychainManager.storeIdentityPrivateKey`, with
    /// metadata naming the identity, key, wallet and slot), replacing what
    /// that account held. The stored copy is then read back and Rust checks it
    /// is the key's private key. Only then is the row's
    /// `privateKeyKeychainIdentifier` set to that account and saved, after the
    /// rows are read again and found to still hold the key that was repaired.
    /// Last, the legacy account for the same path (no wallet id in its name)
    /// is deleted when its metadata names this wallet. The private key bytes
    /// this call holds are reset before it returns.
    ///
    /// The derivation, the Keychain write and the check run off the main
    /// actor; the rows are read and written on it. The call holds the
    /// manager's native operation admission throughout, so `shutdown()` waits
    /// for it and `deleteWallet` refuses meanwhile.
    ///
    /// - Parameters:
    ///   - walletId: The 32-byte id of the wallet whose recovery phrase
    ///     derives the key.
    ///   - identityId: The 32-byte id of the identity holding the key.
    ///   - keyId: The key's id on that identity.
    /// - Returns: The Keychain account now recorded on the key's row.
    /// - Throws: `PlatformWalletError.invalidIdentifier` for an id that is not
    ///   32 bytes; `.invalidHandle` when the manager is not configured, was
    ///   configured without a SwiftData container, or is shutting down;
    ///   `.invalidNetwork` when it was configured without a network;
    ///   `.notFound` when the wallet is not loaded, or the identity has no
    ///   such key; `.identityNotFound` when the identity is not stored for
    ///   this network; `.invalidParameter` when the identity is not linked to
    ///   `walletId`, more than one row is the key, or the key's stored type,
    ///   purpose or security level does not read back. Nothing is stored on
    ///   any of these. From the derivation, the `PlatformWalletError` Rust
    ///   reports: `.notFound` when the key derived at the slot is not the
    ///   row's key, `.invalidParameter` for a key type the wallet does not
    ///   derive, `.walletOperation` when the recovery phrase cannot be read.
    ///   Nothing is stored then either. `.signingKeyUnavailable` when the
    ///   Keychain did not store the private key or the copy read back is not
    ///   the key's; `KeychainError` when the copy could not be read back (a
    ///   locked device); `.notFound` (or `.identityNotFound`) when the key's
    ///   rows changed or went away while it was repaired; SwiftData's error
    ///   when the row could not be saved. On these the row is unchanged, and
    ///   the account may already hold the derived private key.
    public func repairIdentityKey(walletId: Data, identityId: Data, keyId: UInt32) async throws -> String {
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidIdentifier("walletId must be 32 bytes, got \(walletId.count)")
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidIdentifier("identityId must be 32 bytes, got \(identityId.count)")
        }
        let storage = try identityKeyStorage()
        try admitNativeOp("repairIdentityKey")
        defer { finishNativeOp() }
        guard let wallet = wallets[walletId] else {
            throw PlatformWalletError.notFound("walletId names no wallet this manager has loaded")
        }
        let network = storage.network
        let target = try Self.identityKeyRow(
            walletId: walletId,
            identityId: identityId,
            keyId: keyId,
            network: network,
            in: ModelContext(storage.container)
        ).target

        let keychain = KeychainManager.shared
        let repaired = try await Task.detached(priority: .userInitiated) {
            try PlatformWalletManager.storeRepairedIdentityKey(target, keychain: keychain, network: network) {
                identityIndex, keyId, keyType, expectedPublicKeyData in
                try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: identityIndex,
                    keyId: keyId,
                    keyType: keyType,
                    expectedPublicKeyData: expectedPublicKeyData,
                    network: network
                )
            }
        }.value

        // A fresh context reads the rows as they are stored now, not as the
        // first read left them before the derivation.
        try Self.recordRepairedIdentityKey(
            target,
            account: repaired.account,
            network: network,
            in: ModelContext(storage.container)
        )
        // Best effort, as the key health sheet did it: the row now names the
        // wallet's own account, so a legacy copy of this wallet's at the same
        // path is only migration debt.
        _ = keychain.deleteLegacyKeychainEntryIfOwnedByWallet(
            walletIdHex: walletId.toHexString(),
            derivationPath: repaired.derivationPath
        )
        return repaired.account
    }

    /// Whether the private key stored on this device for the identity key
    /// with data `publicKeyData` is usable now: it is stored, the Keychain
    /// reads it, and Rust finds it is that key's private key
    /// (`dash_sdk_identity_private_key_match`). Kotlin parity:
    /// `WalletStorage.probeIdentityKeyRecoverability`.
    ///
    /// The stored copy is the one `KeychainSigner` reads when it signs with a
    /// stored private key for those bytes: the item named by the
    /// `privateKeyKeychainIdentifier` of the first row of this manager's
    /// store holding the data, else the item labelled with the data's hex.
    /// Unlike signing, every key type Rust's check covers is answered,
    /// including types the signer does not sign with (EdDSA, BLS, ML-KEM,
    /// ML-KEM-768 ECDH P-384). The private key is read once and reset before returning.
    /// Reads neither the recovery phrase nor a derivation breadcrumb, so a key
    /// that signs only by derivation and has no stored copy is `false`.
    ///
    /// Synchronous on the main actor: one SwiftData fetch, at most two
    /// Keychain reads and one Rust check (slower for an SLH-DSA key).
    ///
    /// - Parameters:
    ///   - publicKeyData: The key's data as the identity holds it.
    ///   - keyType: The key's type, which Rust checks the private key
    ///     against. `nil` takes the type the stored item's metadata records
    ///     (an identity private key item records one; an imported key's item
    ///     does not, so it is `false` without a type).
    /// - Returns: `true` when the stored private key is the key's. `false`
    ///   when nothing is stored for it, no type is known, Rust finds it is not
    ///   the key's, or Rust cannot check it for the type.
    /// - Throws: `KeychainError` when the Keychain could not be read (for
    ///   example `errSecInteractionNotAllowed` while the device is locked):
    ///   whether a private key is stored is unknown then.
    ///   SwiftData's error when the key rows could not be read.
    ///   `PlatformWalletError.invalidParameter` for empty `publicKeyData`;
    ///   `.invalidHandle` when the manager is not configured or has no
    ///   SwiftData container; `.invalidNetwork` when it has no network.
    public func probeIdentityKeyRecoverability(publicKeyData: Data, keyType: KeyType? = nil) throws -> Bool {
        guard !publicKeyData.isEmpty else {
            throw PlatformWalletError.invalidParameter("publicKeyData must not be empty")
        }
        let storage = try identityKeyStorage()
        return try Self.probeStoredIdentityPrivateKey(
            publicKeyData: publicKeyData,
            keyType: keyType,
            modelContainer: storage.container,
            keychain: .shared,
            network: storage.network
        )
    }

    // MARK: - Internals

    /// The SwiftData container and network this manager was configured with,
    /// where its identity keys are stored and derived.
    func identityKeyStorage() throws -> (container: ModelContainer, network: Network) {
        try ensureConfigured()
        guard let modelContainer else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager was configured without a SwiftData container, so it stores no identity keys"
            )
        }
        guard let signerNetwork else {
            throw PlatformWalletError.invalidNetwork("PlatformWalletManager was configured without a network")
        }
        return (modelContainer, signerNetwork)
    }

    /// The row of key `keyId` of identity `identityId`, and what a repair
    /// reads of it and of the identity's row. The identity must be stored for
    /// `network` and linked to wallet `walletId`; a key row names its identity
    /// by its relationship or its Base58 id, and must be the only one that is
    /// key `keyId`. Main actor: the rows belong to `context`.
    static func identityKeyRow(
        walletId: Data,
        identityId: Data,
        keyId: UInt32,
        network: Network,
        in context: ModelContext
    ) throws -> (target: IdentityKeyRepairTarget, row: PersistentPublicKey) {
        let identityIdBase58 = identityId.toBase58String()
        let networkRaw = network.rawValue
        let identity = try context.fetch(FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate<PersistentIdentity> { candidate in
                candidate.identityId == identityId && candidate.networkRaw == networkRaw
            }
        )).first
        guard let identity else {
            throw PlatformWalletError.identityNotFound(
                "identity \(identityIdBase58) is not stored for this manager's network"
            )
        }
        guard identity.wallet?.walletId == walletId else {
            throw PlatformWalletError.invalidParameter(
                "identity \(identityIdBase58) is not linked to wallet \(walletId.toHexString())"
            )
        }
        // The row column carries the key id's bit pattern.
        let storedKeyId = Int32(bitPattern: keyId)
        let rows = try context.fetch(FetchDescriptor<PersistentPublicKey>(
            predicate: #Predicate<PersistentPublicKey> { row in
                row.keyId == storedKeyId
            }
        )).filter { row in
            row.identityId == identityIdBase58 || row.identity?.identityId == identityId
        }
        guard let row = rows.first else {
            throw PlatformWalletError.notFound(
                "identity \(identityIdBase58) has no key \(keyId) stored on this device"
            )
        }
        guard rows.count == 1 else {
            throw PlatformWalletError.invalidParameter(
                "more than one stored row is key \(keyId) of identity \(identityIdBase58), so none was repaired"
            )
        }
        guard let keyType = row.keyTypeEnum else {
            throw PlatformWalletError.invalidParameter(
                "key \(keyId) of identity \(identityIdBase58) is stored with type \(row.keyType), "
                    + "which this SDK does not name"
            )
        }
        guard let purpose = UInt8(row.purpose), let securityLevel = UInt8(row.securityLevel) else {
            throw PlatformWalletError.invalidParameter(
                "key \(keyId) of identity \(identityIdBase58) is stored with purpose \(row.purpose) "
                    + "and security level \(row.securityLevel), which do not read back"
            )
        }
        let target = IdentityKeyRepairTarget(
            walletId: walletId,
            identityId: identityId,
            identityIndex: identity.identityIndex,
            keyId: keyId,
            keyType: keyType,
            publicKeyData: row.publicKeyData,
            purpose: purpose,
            securityLevel: securityLevel
        )
        return (target, row)
    }

    /// Derives `target`'s private key with `derive` (the wallet's checked
    /// derivation at `(identityIndex, keyId)` for the key's type, with the
    /// row's data as the expected data), stores it under the wallet's account
    /// for its derivation path, replacing what that account held, and checks
    /// the stored copy with Rust. Off the main actor; touches no row.
    ///
    /// Throws what `derive` throws (nothing is stored then), and
    /// `PlatformWalletError.signingKeyUnavailable` when the Keychain did not
    /// store the key or the copy read back is not the key's, and
    /// `KeychainError` when it could not be read back.
    nonisolated static func storeRepairedIdentityKey(
        _ target: IdentityKeyRepairTarget,
        keychain: KeychainManager,
        network: Network,
        derive: (
            _ identityIndex: UInt32,
            _ keyId: UInt32,
            _ keyType: KeyType,
            _ expectedPublicKeyData: Data
        ) throws -> ManagedPlatformWallet.DerivedIdentityKey
    ) throws -> RepairedIdentityKey {
        let derived = try derive(target.identityIndex, target.keyId, target.keyType, target.publicKeyData)
        let derivationPath = derived.derivationPath
        let metadata = IdentityPrivateKeyMetadata(
            identityId: target.identityIdBase58,
            keyId: target.keyId,
            walletId: target.walletId.toHexString(),
            identityIndex: target.identityIndex,
            keyIndex: target.keyId,
            derivationPath: derivationPath,
            publicKey: derived.publicKeyHex,
            // Rust's hash of the key (dpp's `public_key_hash`): the derived
            // data is already the HASH160 for a hash key type.
            publicKeyHash: derived.publicKeyHashHex,
            keyType: target.keyType.rawValue,
            purpose: target.purpose,
            securityLevel: target.securityLevel
        )
        // Consuming the derived key leaves this copy the only reference to
        // its bytes, so the reset below clears them in place.
        var privateKey = (consume derived).privateKeyData
        defer { privateKey.resetBytes(in: 0..<privateKey.count) }

        guard
            let account = keychain.storeIdentityPrivateKey(
                privateKey,
                derivationPath: derivationPath,
                metadata: metadata
            )
        else {
            throw PlatformWalletError.signingKeyUnavailable(
                "the Keychain did not store the repaired private key of key \(target.keyId) "
                    + "of identity \(target.identityIdBase58)"
            )
        }
        guard
            try storedPrivateKeyIsTheKey(
                account: account,
                publicKeyData: target.publicKeyData,
                keyType: target.keyType.rawValue,
                keychain: keychain,
                network: network
            )
        else {
            throw PlatformWalletError.signingKeyUnavailable(
                "the private key read back from the Keychain for key \(target.keyId) of identity "
                    + "\(target.identityIdBase58) is not the key's; nothing was recorded on its row"
            )
        }
        return RepairedIdentityKey(account: account, derivationPath: derivationPath)
    }

    /// Records `account` as the private key of `target`'s key row, after
    /// reading the rows again in `context` and finding they still hold the
    /// key that was repaired (same wallet link, identity index, key type,
    /// data, purpose and security level). Main actor: the rows belong to
    /// `context`. Throws `PlatformWalletError.notFound` when the key changed,
    /// what `identityKeyRow` throws when it is gone, and SwiftData's error
    /// when the save failed; the row is unchanged then.
    static func recordRepairedIdentityKey(
        _ target: IdentityKeyRepairTarget,
        account: String,
        network: Network,
        in context: ModelContext
    ) throws {
        let current = try identityKeyRow(
            walletId: target.walletId,
            identityId: target.identityId,
            keyId: target.keyId,
            network: network,
            in: context
        )
        guard current.target == target else {
            throw PlatformWalletError.notFound(
                "key \(target.keyId) of identity \(target.identityIdBase58) changed while it was repaired; "
                    + "nothing was recorded on its row"
            )
        }
        current.row.privateKeyKeychainIdentifier = account
        do {
            try context.save()
        } catch {
            context.rollback()
            throw error
        }
    }

    /// Whether the item under `account` holds the private key of the key of
    /// DPP type `keyType` whose data is `publicKeyData`, as Rust finds it.
    /// `false` when nothing is stored there, Rust finds it is not the key's,
    /// or Rust cannot check it. Throws `KeychainError` when the Keychain could
    /// not be read. The bytes read are reset before returning.
    nonisolated static func storedPrivateKeyIsTheKey(
        account: String,
        publicKeyData: Data,
        keyType: UInt8,
        keychain: KeychainManager,
        network: Network
    ) throws -> Bool {
        guard var stored = try keychain.readStoredSecret(account: account).get() else {
            return false
        }
        defer { stored.data.resetBytes(in: 0..<stored.data.count) }
        return IdentityPrivateKeySigner.match(
            keyType: keyType,
            publicKey: publicKeyData,
            privateKey: stored.data,
            network: network
        ) == .matches
    }

    /// The body of ``probeIdentityKeyRecoverability(publicKeyData:keyType:)``
    /// over `modelContainer`'s rows and `keychain`, safe off the main actor.
    ///
    /// Finds the stored copy as `KeychainSigner`'s stored-key lookup does
    /// (the first row holding `publicKeyData` and the item its
    /// `privateKeyKeychainIdentifier` names; when it names none, or nothing is
    /// stored there, the item labelled with the data's hex), with reads that
    /// keep the Keychain's status, so a refused read throws instead of being
    /// taken for a missing copy.
    nonisolated static func probeStoredIdentityPrivateKey(
        publicKeyData: Data,
        keyType: KeyType?,
        modelContainer: ModelContainer,
        keychain: KeychainManager,
        network: Network
    ) throws -> Bool {
        let context = ModelContext(modelContainer)
        let rows = try context.fetch(FetchDescriptor<PersistentPublicKey>(
            predicate: #Predicate<PersistentPublicKey> { row in
                row.publicKeyData == publicKeyData
            }
        ))
        var found: KeychainManager.StoredSecret?
        if let account = rows.first?.privateKeyKeychainIdentifier {
            found = try keychain.readStoredSecret(account: account).get()
        }
        if found == nil {
            found = try keychain.readStoredSecret(labelledWith: publicKeyData.toHexString()).get()
        }
        guard var stored = found else { return false }
        // Drop the other reference, so the reset below clears the bytes in
        // place.
        found = nil
        defer { stored.data.resetBytes(in: 0..<stored.data.count) }
        guard let checkedType = keyType?.rawValue ?? recordedKeyType(stored.metadata) else {
            return false
        }
        return IdentityPrivateKeySigner.match(
            keyType: checkedType,
            publicKey: publicKeyData,
            privateKey: stored.data,
            network: network
        ) == .matches
    }

    /// The key type an item's metadata records: the `keyType` of identity
    /// private key metadata (`KeychainManager.IdentityPrivateKeyMetadata`,
    /// which reads an item written before the field existed as
    /// `ECDSA_SECP256K1`). `nil` for an item without metadata, or with
    /// metadata of another shape (an imported key's names no type).
    nonisolated static func recordedKeyType(_ metadata: Data?) -> UInt8? {
        guard let metadata,
            let decoded = try? JSONDecoder().decode(IdentityPrivateKeyMetadata.self, from: metadata)
        else {
            return nil
        }
        return decoded.keyType
    }
}
