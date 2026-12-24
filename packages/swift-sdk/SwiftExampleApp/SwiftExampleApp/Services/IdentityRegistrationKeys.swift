import Foundation
import SwiftDashSDK

/// The classical DashPay pair the create-identity and invitation-claim flows
/// register after a new identity's own keys.
///
/// The pair (an Encryption and a Decryption secp256k1 key bound to DashPay's
/// `contactRequest` documents) is added only where Rust's
/// `NewIdentityKeySet.takesClassicalDashPayKeys` says the network takes it:
/// before the key exchange contract (protocol version 16). From there a new
/// identity registers the keys Rust gives it for key exchanges instead, and
/// every registration refuses the pair. `registersClassicalDashPayPair` is
/// the one place the app combines that answer with the user's choice.
enum IdentityRegistrationKeys {
    /// DashPay data-contract id — the enc/dec keys are contract-bounded to it.
    static let dashpayContractId = Data([
        162, 161, 180, 172, 111, 239, 34, 234,
        42, 26, 104, 232, 18, 54, 68, 179,
        87, 135, 95, 107, 65, 44, 24, 16,
        146, 129, 193, 70, 231, 178, 113, 188,
    ])

    /// DashPay document type these keys are bound to — the only one in the
    /// contract that declares `requiresIdentityEncryptionBoundedKey`.
    static let dashpayContactRequestDocumentType = "contactRequest"

    /// The number of keys `makeDashpayKeyPair` adds: one Encryption key, one
    /// Decryption key.
    static let dashpayKeyPairCount = 2

    /// Whether a registration adds the classical DashPay pair: only where the
    /// network takes it, by Rust's answer (`networkTakesIt`, the key set's
    /// `takesClassicalDashPayKeys`), and the user chose it. The one place the
    /// app combines Rust's answer with the user's choice; the app never
    /// infers the answer from the keys or the protocol version.
    static func registersClassicalDashPayPair(networkTakesIt: Bool, userChoseIt: Bool) -> Bool {
        networkTakesIt && userChoseIt
    }

    /// The key id the DashPay pair starts at, after `baseKeys`, the rows
    /// `prePersistIdentityKeysForRegistration(identityIndex:)` returned for
    /// the new identity. Rust numbers those keys from 0 in key id order, so
    /// the next free id is their count, whatever set the network's protocol
    /// version gave.
    static func dashpayFirstKeyId(after baseKeys: [ManagedPlatformWallet.IdentityPubkey]) -> UInt32 {
        UInt32(baseKeys.count)
    }

    /// Derive + persist the DashPay Encryption (kid=firstKeyId) + Decryption
    /// (kid=firstKeyId+1) key pair for a registering/claiming identity, bounded
    /// to DashPay's `contactRequest` document type, MEDIUM security level,
    /// ECDSA-secp256k1. Each key is cross-checked against its public key and
    /// written to the Keychain by pubkey hash so the signing trampoline can find
    /// it, then returned as `IdentityPubkey` rows to append to the registration /
    /// claim key set. Call it only when `registersClassicalDashPayPair` is true.
    @MainActor
    static func makeDashpayKeyPair(
        managedWallet: ManagedPlatformWallet,
        walletId: Data,
        identityIndex: UInt32,
        firstKeyId: UInt32,
        network: Network
    ) throws -> [ManagedPlatformWallet.IdentityPubkey] {
        let purposes: [(keyId: UInt32, purpose: KeyPurpose)] = [
            (firstKeyId, .encryption),
            (firstKeyId + 1, .decryption),
        ]
        let bounds: ManagedPlatformWallet.ContractBounds = .singleContractDocumentType(
            id: dashpayContractId,
            documentTypeName: dashpayContactRequestDocumentType
        )
        let walletIdHex = walletId.toHexString()
        // Overwritten by the persister callback when the identity actually lands
        // on-chain; the metadata written here only needs to satisfy the keychain
        // round-trip lookup by pubkey hex.
        let identityIdPlaceholder = ""

        var rows: [ManagedPlatformWallet.IdentityPubkey] = []
        rows.reserveCapacity(purposes.count)

        for (keyId, purpose) in purposes {
            let preview = try managedWallet.deriveIdentityAuthKeyAtSlot(
                identityIndex: identityIndex,
                keyId: keyId,
                network: network
            )

            // Defence against derivation drift / FFI marshalling bugs. A
            // mismatched DashPay key lands on Platform as a key the trampoline
            // can't sign with and surfaces as an opaque "encrypted xpub" failure
            // on the first contact-request flow — much harder to debug after the
            // fact than failing fast here.
            guard
                KeyValidation.validatePrivateKeyForPublicKey(
                    privateKeyHex: preview.privateKeyData.toHexString(),
                    publicKeyHex: preview.publicKeyHex,
                    keyType: .ecdsaSecp256k1,
                    network: network
                )
            else {
                throw PlatformWalletError.walletOperation(
                    "Derived DashPay key (kid \(keyId), purpose \(purpose.name)) didn't match its public key — refusing to persist"
                )
            }

            let pubKeyHashHex = SwiftDashSDK.KeychainManager.computePublicKeyHashHex(
                preview.publicKeyData
            )
            let metadata = IdentityPrivateKeyMetadata(
                identityId: identityIdPlaceholder,
                keyId: keyId,
                walletId: walletIdHex,
                identityIndex: identityIndex,
                keyIndex: keyId,
                derivationPath: preview.derivationPath,
                publicKey: preview.publicKeyHex,
                publicKeyHash: pubKeyHashHex,
                keyType: KeyType.ecdsaSecp256k1.rawValue,
                purpose: purpose.rawValue,
                securityLevel: SecurityLevel.medium.rawValue
            )
            guard KeychainManager.shared.storeIdentityPrivateKey(
                preview.privateKeyData,
                derivationPath: preview.derivationPath,
                metadata: metadata
            ) != nil else {
                throw PlatformWalletError.walletOperation(
                    "Could not persist DashPay key (kid \(keyId), purpose \(purpose.name)) to Keychain"
                )
            }
            rows.append(
                ManagedPlatformWallet.IdentityPubkey(
                    keyId: keyId,
                    keyType: .ecdsaSecp256k1,
                    purpose: purpose,
                    securityLevel: .medium,
                    pubkeyBytes: preview.publicKeyData,
                    contractBounds: bounds
                )
            )
        }
        return rows
    }
}
