import Foundation
import SwiftData
import SwiftDashSDK

/// Shared "add a key to an existing identity" plumbing for
/// `AddIdentityKeyView` and the generic transition builder
/// (`TransitionDetailView.executeIdentityUpdate`): derive, check, store the
/// private key, build the `IdentityPubkey`, and take the stored private key
/// back out when the update sent nothing.
///
/// Per `swift-sdk/CLAUDE.md`, all derivation policy lives in
/// `rs-platform-wallet`; this helper only marshals choices into the
/// `wallet.deriveIdentityAuthKeyAtSlot(...)` /
/// `wallet.updateIdentity(...)` FFI calls and owns the iOS-Keychain
/// persist step (the one operation Rust can't perform from its side).
/// Which key an identity may add is Rust's to say: the wallet refuses
/// before signing (`PlatformWalletError.identityKeysUpdateRefused`).
enum IdentityKeyAddition {
    /// The key types the add-key form offers while it could not read the ones
    /// the network takes (`ManagedPlatformWallet.addableIdentityKeyTypes`):
    /// the signing types `deriveIdentityAuthKeyAtSlot` documents the wallet as
    /// deriving and `KeychainSigner` as signing with, and the hash of the
    /// secp256k1 key. Not a list of what the network accepts, and none of them
    /// is preselected.
    static let offeredKeyTypes: [KeyType] = [
        .mlDsa65, .mlDsa44, .mlDsa65Hash256, .slhDsaSha2128s, .mlDsa65EcdsaP384,
        .ecdsaP384, .ecdsaSecp256k1, .ecdsaHash160,
    ]

    /// A single key the caller wants to add, described by its DPP
    /// attributes. The keypair itself is derived Rust-side from the
    /// owning wallet's mnemonic — the caller never supplies private
    /// material, because a key the app can't sign with later would be
    /// useless on the identity.
    struct KeySpec {
        let keyType: KeyType
        let purpose: KeyPurpose
        let securityLevel: SecurityLevel
        let contractBounds: ManagedPlatformWallet.ContractBounds?
        /// Credits the key may spend over its lifetime; `nil` for no budget.
        let totalBudget: UInt64?
        /// Block time in milliseconds the key expires at; `nil` for no expiry.
        let expiresAt: UInt64?

        init(
            keyType: KeyType,
            purpose: KeyPurpose,
            securityLevel: SecurityLevel,
            contractBounds: ManagedPlatformWallet.ContractBounds? = nil,
            totalBudget: UInt64? = nil,
            expiresAt: UInt64? = nil
        ) {
            self.keyType = keyType
            self.purpose = purpose
            self.securityLevel = securityLevel
            self.contractBounds = contractBounds
            self.totalBudget = totalBudget
            self.expiresAt = expiresAt
        }
    }

    /// A private key `prepareKeys` wrote to the Keychain, named as
    /// `KeychainManager.deleteIdentityPrivateKey(walletId:derivationPath:)`
    /// takes it.
    struct StoredKey: Equatable {
        let walletId: Data
        let derivationPath: String
    }

    /// What `prepareKeys` hands back: the rows for `updateIdentity`, and the
    /// private keys this call added to the Keychain (never one that was
    /// already there).
    struct Prepared {
        let rows: [ManagedPlatformWallet.IdentityPubkey]
        let stored: [StoredKey]
    }

    enum KeyAdditionError: LocalizedError {
        case derivationMismatch
        case keychainWriteFailed

        var errorDescription: String? {
            switch self {
            case .derivationMismatch:
                return "Derived key didn't match its public key — refusing to broadcast."
            case .keychainWriteFailed:
                return "Could not persist new key to the iOS Keychain — aborted before broadcast."
            }
        }
    }

    /// A failed update with the text to show for it
    /// (`PlatformRefusalText.describe`), for a caller that only shows an
    /// error's description.
    struct UpdateFailure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    /// Whether the Keychain already held an identity private key of this
    /// wallet at `derivationPath`, going by the stored items' metadata.
    static func heldBefore(
        walletIdHex: String,
        derivationPath: String,
        in existing: [IdentityPrivateKeyMetadata]
    ) -> Bool {
        existing.contains {
            $0.derivationPath == derivationPath
                && $0.walletId.caseInsensitiveCompare(walletIdHex) == .orderedSame
        }
    }

    /// Derive each requested key against the wallet, pre-persist its
    /// private key to the iOS Keychain, and build the matching
    /// `IdentityPubkey` row — without broadcasting. Returns the rows in
    /// the same order as `specs`, with `keyId` slots auto-assigned as
    /// `max(existingKeyIds) + 1`, `+2`, ... so they never collide with
    /// an existing slot. A key type the wallet does not derive fails with
    /// the SDK's own error. When a spec fails, what this call stored for the
    /// earlier ones is removed before the error is thrown.
    ///
    /// Runs on the main actor because it reads the SwiftData `identity`.
    @MainActor
    static func prepareKeys(
        specs: [KeySpec],
        identity: PersistentIdentity,
        wallet: ManagedPlatformWallet,
        walletId: Data,
        network: Network
    ) throws -> Prepared {
        var firstFreeKeyId = (identity.identityPublicKeys.map { $0.id }.max() ?? 0) + 1
        var rows: [ManagedPlatformWallet.IdentityPubkey] = []
        var stored: [StoredKey] = []
        rows.reserveCapacity(specs.count)

        do {
            for spec in specs {
                let chosenKeyId = firstFreeKeyId
                firstFreeKeyId += 1
                let prepared = try prepareKey(
                    spec: spec,
                    keyId: chosenKeyId,
                    identity: identity,
                    wallet: wallet,
                    walletId: walletId,
                    network: network
                )
                rows.append(prepared.row)
                if let key = prepared.stored { stored.append(key) }
            }
        } catch {
            discard(stored)
            throw error
        }
        return Prepared(rows: rows, stored: stored)
    }

    /// Removes from the Keychain exactly the private keys `stored` names:
    /// those a `prepareKeys` call added. For an update that sent nothing
    /// (`PlatformRefusalText.sentNothing`); after any other failure the key
    /// may be on the identity, so its private key stays.
    @MainActor
    static func discard(_ stored: [StoredKey]) {
        for key in stored {
            KeychainManager.shared.deleteIdentityPrivateKey(
                walletId: key.walletId,
                derivationPath: key.derivationPath
            )
        }
    }

    @MainActor
    private static func prepareKey(
        spec: KeySpec,
        keyId: UInt32,
        identity: PersistentIdentity,
        wallet: ManagedPlatformWallet,
        walletId: Data,
        network: Network
    ) throws -> (row: ManagedPlatformWallet.IdentityPubkey, stored: StoredKey?) {
        // 1. Derive the key of the chosen type. Rust builds the path for
        //    the type and returns the key's data as an identity holds it
        //    (the 20-byte hash for a hash type) and the private key.
        let derived = try wallet.deriveIdentityAuthKeyAtSlot(
            identityIndex: identity.identityIndex,
            keyId: keyId,
            keyType: spec.keyType,
            network: network
        )

        // 2. Rust's ownership check of the private key against the key's
        //    data — cheap defence against marshalling drift.
        guard
            KeyValidation.validatePrivateKeyForPublicKey(
                privateKeyHex: derived.privateKeyData.toHexString(),
                publicKeyHex: derived.publicKeyHex,
                keyType: spec.keyType,
                network: network
            )
        else {
            throw KeyAdditionError.derivationMismatch
        }

        // 3. Pre-persist the private key so the KeychainSigner trampoline
        //    can sign the update with it. The trampoline finds it by
        //    `metadata.publicKey`, the key's data as Rust asks for it.
        let walletIdHex = walletId.toHexString()
        let wasHeld = Self.heldBefore(
            walletIdHex: walletIdHex,
            derivationPath: derived.derivationPath,
            in: KeychainManager.shared.allIdentityPrivateKeyMetadata()
        )
        let metadata = IdentityPrivateKeyMetadata(
            identityId: identity.identityIdString,
            keyId: keyId,
            walletId: walletIdHex,
            identityIndex: identity.identityIndex,
            keyIndex: keyId,
            derivationPath: derived.derivationPath,
            publicKey: derived.publicKeyHex,
            publicKeyHash: derived.publicKeyHashHex,
            keyType: spec.keyType.rawValue,
            purpose: spec.purpose.rawValue,
            securityLevel: spec.securityLevel.rawValue
        )
        guard
            KeychainManager.shared.storeIdentityPrivateKey(
                derived.privateKeyData,
                derivationPath: derived.derivationPath,
                metadata: metadata
            ) != nil
        else {
            throw KeyAdditionError.keychainWriteFailed
        }

        let row = ManagedPlatformWallet.IdentityPubkey(
            keyId: keyId,
            keyType: spec.keyType,
            purpose: spec.purpose,
            securityLevel: spec.securityLevel,
            pubkeyBytes: derived.publicKeyData,
            contractBounds: spec.contractBounds,
            totalBudget: spec.totalBudget,
            expiresAt: spec.expiresAt
        )
        // An item that was there before this attempt is not this attempt's
        // to remove.
        let storedKey = wasHeld
            ? nil
            : StoredKey(walletId: walletId, derivationPath: derived.derivationPath)
        return (row, storedKey)
    }
}

// MARK: - DPP string parsing

/// Parse the canonical DPP enum token strings the generic transition
/// builder's `addPublicKeys` JSON uses (e.g. `"ECDSA_HASH160"`,
/// `"AUTHENTICATION"`, `"MEDIUM"`). Case-insensitive; tolerant of
/// hyphen/space separators so `"ecdsa-secp256k1"` also resolves.

/// Upper-case and strip `_`, `-`, and space so the switch arms below
/// can match a single canonical form regardless of input punctuation.
private func normalizeDPPToken(_ raw: String) -> String {
    raw.uppercased()
        .replacingOccurrences(of: "_", with: "")
        .replacingOccurrences(of: "-", with: "")
        .replacingOccurrences(of: " ", with: "")
}

extension KeyType {
    init?(dppToken raw: String) {
        switch normalizeDPPToken(raw) {
        case "ECDSASECP256K1", "ECDSA", "SECP256K1": self = .ecdsaSecp256k1
        case "BLS12381", "BLS": self = .bls12_381
        case "ECDSAHASH160", "HASH160": self = .ecdsaHash160
        case "BIP13SCRIPTHASH", "BIP13": self = .bip13ScriptHash
        case "EDDSA25519HASH160", "EDDSA": self = .eddsa25519Hash160
        case "MLDSA65": self = .mlDsa65
        case "MLKEM768": self = .mlKem768
        case "MLKEM1024": self = .mlKem1024
        case "SLHDSASHA2128S": self = .slhDsaSha2128s
        case "MLDSA65HASH256": self = .mlDsa65Hash256
        case "ECDSAP384": self = .ecdsaP384
        case "MLDSA65ECDSAP384": self = .mlDsa65EcdsaP384
        case "MLDSA44": self = .mlDsa44
        case "MLKEM768ECDHP384": self = .mlKem768EcdhP384
        case "MLDSA65ECDSAP384HASH256": self = .mlDsa65EcdsaP384Hash256
        default: return nil
        }
    }
}

extension KeyPurpose {
    init?(dppToken raw: String) {
        switch normalizeDPPToken(raw) {
        case "AUTHENTICATION", "AUTH": self = .authentication
        case "ENCRYPTION": self = .encryption
        case "DECRYPTION": self = .decryption
        case "TRANSFER": self = .transfer
        case "SYSTEM": self = .system
        case "VOTING": self = .voting
        case "OWNER": self = .owner
        default: return nil
        }
    }
}

extension SecurityLevel {
    init?(dppToken raw: String) {
        switch normalizeDPPToken(raw) {
        case "MASTER": self = .master
        case "CRITICAL": self = .critical
        case "HIGH": self = .high
        case "MEDIUM": self = .medium
        default: return nil
        }
    }
}
