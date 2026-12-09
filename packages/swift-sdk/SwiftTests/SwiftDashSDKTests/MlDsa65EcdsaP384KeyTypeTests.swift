import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 11, ML-DSA-65 ECDSA P-384 (the RFC 10073 composite of
/// ML-DSA-65 and ECDSA P-384): a 2,001-byte public key (the 1,952-byte
/// ML-DSA-65 key, then the 49-byte compressed P-384 point) whose private key
/// is 80 bytes (the 32-byte ML-DSA-65 seed, then the 48-byte P-384 scalar).
/// The wallet derives such a key (in the hardened tree, under type 11), and
/// stores and shows it, but does not sign with it: Rust does not sign it
/// from a stored or a derived private key
/// (`dash_sdk_identity_private_key_signs_key_type` and
/// `dash_sdk_resolver_signs_identity_key_type`, from dpp's
/// `KeyType::signs_with_private_key`), so `KeychainSigner` refuses it.
@MainActor
final class MlDsa65EcdsaP384KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xB1, count: 32)
    private let identityId = Data(repeating: 0xB2, count: 32)
    /// The 1,952-byte ML-DSA-65 public key, then a compressed P-384 point (a
    /// 0x02 or 0x03 prefix and the 48-byte x).
    private let compositePublicKey = Data(
        [UInt8](repeating: 0x5A, count: 1952) + [0x03] + [UInt8](repeating: 0x84, count: 48)
    )
    /// A stored private key of the composite's size: the 32-byte seed, then
    /// the 48-byte scalar.
    private let compositePrivateKey = Data(
        [UInt8](repeating: 0x41, count: 32) + [UInt8](repeating: 0x42, count: 48)
    )

    private func snapshot(
        keyId: UInt32,
        keyType: UInt8,
        publicKeyData: Data
    ) -> PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot {
        .init(
            identityId: identityId,
            keyId: keyId,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.master.rawValue,
            keyType: keyType,
            readOnly: false,
            disabledAt: nil,
            totalBudget: nil,
            expiresAt: nil,
            publicKeyData: publicKeyData,
            publicKeyHash: Data(repeating: 0x03, count: 20),
            walletId: nil,
            derivationIndices: nil,
            contractBounds: nil
        )
    }

    private func persist(
        _ handler: PlatformWalletPersistenceHandler,
        _ entries: [PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot]
    ) {
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistIdentityKeys(walletId: walletId, upserts: entries, removed: []))
        _ = handler.endChangeset(walletId: walletId, success: true)
    }

    // MARK: - Enum

    func testRawValueElevenIsMlDsa65EcdsaP384() {
        XCTAssertEqual(KeyType(rawValue: 11), .mlDsa65EcdsaP384)
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.rawValue, 11)
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.ffiValue, 11)
        XCTAssertEqual(KeyType(rawValue: KeyType.mlDsa65EcdsaP384.rawValue), .mlDsa65EcdsaP384)
    }

    func testMlDsa65EcdsaP384Name() {
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.name, "ML-DSA-65 ECDSA P-384")
    }

    func testMlDsa65EcdsaP384CodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.mlDsa65EcdsaP384])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[11]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.mlDsa65EcdsaP384])
    }

    // MARK: - Persistence

    /// An identity holding an ML-DSA-65 ECDSA P-384 key stores it as one,
    /// with its 2,001-byte public key, and it reads back through the
    /// `IdentityPublicKey` projection as the same type.
    func testPersistStoresAnMlDsa65EcdsaP384KeyAsMlDsa65EcdsaP384() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 0, keyType: 11, publicKeyData: compositePublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65EcdsaP384)
        XCTAssertEqual(row.securityLevelEnum, .master)
        XCTAssertEqual(row.publicKeyData, compositePublicKey)
        XCTAssertEqual(row.publicKeyData.count, 2001)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65EcdsaP384)
    }

    /// Seeds the row a build from before ML-DSA-65 ECDSA P-384 support could
    /// have written for key 0: the key type substituted with ECDSA secp256k1
    /// over the 2,001-byte public key, unlinked and found by its
    /// `(keyId, identityId)` pair, as the upsert's existing-row lookup finds
    /// it.
    private func seedLegacyMislabelledRow(
        in container: ModelContainer,
        privateKeyKeychainIdentifier: String? = nil
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 0,
            purpose: .transfer,
            securityLevel: .critical,
            keyType: .ecdsaSecp256k1,
            publicKeyData: compositePublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = privateKeyKeychainIdentifier
        context.insert(row)
        try context.save()
    }

    /// An ML-DSA-65 ECDSA P-384 key an older build stored as ECDSA secp256k1
    /// is relabelled on the next sync, and the signer then refuses it even
    /// though the older build left a private key reference on the row.
    func testSignerRefusesAnMlDsa65EcdsaP384KeyRelabelledFromALegacyEcdsaRow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_ml_dsa_65_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(compositePrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(in: container, privateKeyKeychainIdentifier: identifier)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 0, keyType: KeyType.mlDsa65EcdsaP384.rawValue, publicKeyData: compositePublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65EcdsaP384)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .master)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertFalse(signer.canSign(publicKey: compositePublicKey, keyType: ecdsa))
        let result = signer.signOnDemand(
            publicKey: compositePublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65EcdsaP384.rawValue)
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (ML-DSA-65 ECDSA P-384 unless
    /// a test asks for another) whose 80-byte private key is in the Keychain.
    /// `breadcrumb` also gives the row a wallet id and derivation path, the
    /// inputs the derive-sign resolver would use.
    private func signerWithStoredCompositeKey(
        keyType: KeyType = .mlDsa65EcdsaP384,
        breadcrumb: Bool = false
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.ml_dsa_65_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(compositePrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 0,
            purpose: .authentication,
            securityLevel: .master,
            keyType: keyType,
            publicKeyData: compositePublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        if breadcrumb {
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/0'"
        }
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Rust does not sign an ML-DSA-65 ECDSA P-384 key from a stored private
    /// key, so the key is neither reported signable nor signed, even when its
    /// private key is stored.
    func testSignerRefusesAnMlDsa65EcdsaP384KeyEvenWithAStoredPrivateKey() throws {
        XCTAssertFalse(
            IdentityPrivateKeySigner.signsKeyType(KeyType.mlDsa65EcdsaP384.rawValue),
            "Rust's predicate decides, and it does not sign ML-DSA-65 ECDSA P-384"
        )
        let signer = try signerWithStoredCompositeKey()

        XCTAssertFalse(
            signer.canSign(publicKey: compositePublicKey, keyType: KeyType.mlDsa65EcdsaP384.rawValue),
            "an ML-DSA-65 ECDSA P-384 key must not preflight as signable"
        )

        let result = signer.signOnDemand(
            publicKey: compositePublicKey,
            keyType: KeyType.mlDsa65EcdsaP384.rawValue,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65EcdsaP384.rawValue)
    }

    /// The refusal follows the stored row's type, not the key type byte the
    /// caller passes, and the error names the row's real type.
    func testSignerRefusesAStoredMlDsa65EcdsaP384KeyAskedForAsEcdsa() throws {
        let signer = try signerWithStoredCompositeKey()
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        XCTAssertFalse(
            signer.canSign(identityPublicKey: compositePublicKey),
            "the legacy preflight must agree with the sign path"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: compositePublicKey, keyType: ecdsa),
            "the stored row's type decides, not the byte passed"
        )

        let result = signer.signOnDemand(
            publicKey: compositePublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65EcdsaP384.rawValue, "the error names the key's real type")
    }

    /// A stored ML-DSA-65 ECDSA P-384 row gets no derive-sign breadcrumb even
    /// when it carries a wallet id and derivation path: Rust's resolver
    /// predicate does not derive-sign it, so the key falls through to the
    /// stored-key lookup, which refuses it on Rust's predicate.
    func testMlDsa65EcdsaP384RowYieldsNoDeriveSignBreadcrumb() throws {
        let signer = try signerWithStoredCompositeKey(breadcrumb: true)

        // No breadcrumb for a request of the row's own type, nor of another.
        for requested in [KeyType.mlDsa65EcdsaP384, .ecdsaSecp256k1] {
            XCTAssertNil(
                signer.resolveIdentityKeyContext(publicKey: compositePublicKey, keyType: requested.rawValue),
                requested.name
            )
        }

        // Control: the same row stored as ECDSA secp256k1 does get its
        // breadcrumb, so the nil above comes from the key type alone.
        let ecdsaSigner = try signerWithStoredCompositeKey(keyType: .ecdsaSecp256k1, breadcrumb: true)
        XCTAssertEqual(
            ecdsaSigner.resolveIdentityKeyContext(
                publicKey: compositePublicKey, keyType: KeyType.ecdsaSecp256k1.rawValue),
            .breadcrumb(walletId: walletId, derivationPath: "m/9'/1'/5'/0'/0'/0'/0'")
        )
    }

    /// Rust's resolver predicate decides; it never derive-signs ML-DSA-65
    /// ECDSA P-384.
    func testResolverCannotDeriveSignMlDsa65EcdsaP384() {
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlDsa65EcdsaP384.rawValue))
    }
}
